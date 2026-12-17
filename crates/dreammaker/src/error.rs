//! Error, warning, and other diagnostics handling.

use foldhash::HashMap;
use serde::Serialize;
use std::cell::{Cell, Ref, RefCell, RefMut};
use std::path::{Path, PathBuf};
use std::{error, fmt, io};

use get_size::GetSize;
use get_size_derive::GetSize;
use termcolor::{Color, ColorSpec};

use crate::config::Config;

/// An identifier referring to a loaded file.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize)]
pub struct FileId(u16);

impl FileId {
    pub const BUILTINS: FileId = FileId(0x0000);
    const MIN: FileId = FileId(0x0001);
    const MAX: FileId = FileId(0xfffe);
    pub const UNKNOWN: FileId = FileId(0xffff);
}

impl GetSize for FileId {}

/// A registry mapping between file names and file IDs.
#[derive(Debug, Default, Clone)]
pub struct FileList {
    /// The list of loaded files.
    files: RefCell<Vec<PathBuf>>,
    /// Reverse mapping from paths to file numbers.
    reverse_files: RefCell<HashMap<PathBuf, FileId>>,
}

/// A diagnostics context, tracking loaded files and any observed errors.
#[derive(Debug, Default, Clone)]
pub struct Context {
    /// Configuration.
    config: Config,
    print_severity: Option<Severity>,
    /// Mapping between [FileId] and [Path].
    files: FileList,
    /// A list of errors, warnings, and other diagnostics generated.
    errors: RefCell<Vec<DMError>>,
    /// Time spent reading from disk during preprocessing.
    io_time: Cell<std::time::Duration>,
    /// Original literal text, indexed by source location, for macro
    /// stringification.
    ///
    /// Preserves formatting such as `1e3` and `1.0`.
    written_texts: RefCell<std::collections::BTreeMap<Location, Box<str>>>,
    /// See [`Context::token_breaks`].
    token_breaks: RefCell<std::collections::BTreeMap<Location, u32>>,
    /// See [`Context::spacing`].
    spacings: RefCell<std::collections::BTreeMap<Location, crate::lexer::Spacing>>,
    /// See [`Context::debug_line`].
    macro_closes: RefCell<std::collections::BTreeMap<Location, Location>>,
    /// See [`Context::set_clamp_integer_literals`].
    clamp_integer_literals: Cell<bool>,
    /// See [`Context::set_expansions_at_closing_line`].
    expansions_at_closing_line: Cell<bool>,
    /// See [`Context::set_pre_516_builtins`].
    pre_516_builtins: Cell<bool>,
    without_icon_size: Cell<bool>,
    /// See [`Context::set_legacy_movable_image_builtins`].
    legacy_movable_image_builtins: Cell<bool>,
    /// See [`Context::set_image_derived_mutable_appearance`].
    image_derived_mutable_appearance: Cell<bool>,
    /// See [`Context::set_mutable_appearance_without_builtin_procs`].
    mutable_appearance_without_builtin_procs: Cell<bool>,
    /// See [`Context::set_pre_1685_type_defaults`].
    pre_1685_type_defaults: Cell<bool>,
    /// See [`Context::set_pre_1682_empty_parens`].
    pre_1682_empty_parens: Cell<bool>,
    /// See [`Context::set_pre_1646_ternary_waits`].
    pre_1646_ternary_waits: Cell<bool>,
    /// See [`Context::set_sticky_power_optimization_off`].
    sticky_power_optimization_off: Cell<bool>,
    /// See [`Context::first_macro_start`].
    macro_starts: RefCell<std::collections::BTreeSet<Location>>,
    /// See [`Context::is_expansion`].
    expansions: RefCell<std::collections::BTreeSet<Location>>,
    /// See [`Context::is_negative_literal`].
    negative_literals: RefCell<std::collections::BTreeSet<Location>>,
    /// Start locations of preprocessor directives.
    directives: RefCell<std::collections::BTreeSet<Location>>,
    /// End lines of multiline tokens, indexed by start location.
    ///
    /// For interpolated text, only the final segment is recorded.
    token_ends: RefCell<std::collections::BTreeMap<Location, u32>>,
    /// See [`Context::proc_bodies`].
    proc_bodies: Cell<ProcBodies>,
}

/// How many proc bodies the parser has read, and how many of them failed.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct ProcBodies {
    pub parsed: u64,
    /// Bodies with a syntax error, each also registered as an error.
    pub failed: u64,
}

impl fmt::Display for ProcBodies {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let total = self.parsed + self.failed;
        write!(f, "parsed {}/{} proc bodies", self.parsed, total)?;
        if total > 0 {
            write!(f, " ({}%)", self.parsed * 100 / total)?;
        }
        Ok(())
    }
}

impl FileList {
    /// Add a new file to the context and return its index.
    fn register(&self, path: &Path) -> FileId {
        if let Some(id) = self.reverse_files.borrow().get(path).cloned() {
            return id;
        }
        let mut files = self.files.borrow_mut();
        if files.len() > FileId::MAX.0 as usize {
            panic!("file limit of {} exceeded", FileId::MAX.0);
        }
        let len = files.len() as u16;
        files.push(path.to_owned());
        let id = FileId(len + FileId::MIN.0);
        self.reverse_files.borrow_mut().insert(path.to_owned(), id);
        id
    }

    /// Look up a file's ID by its path, without inserting it.
    pub fn get_id(&self, path: &Path) -> Option<FileId> {
        self.reverse_files.borrow().get(path).cloned()
    }

    /// Look up a file path by its index returned from `register_file`.
    pub fn get_path(&self, file: FileId) -> Ref<'_, Path> {
        let files = self.files.borrow();
        if file == FileId::BUILTINS {
            return Ref::map(files, |_| Path::new("(builtins)"));
        }
        let idx = (file.0 - FileId::MIN.0) as usize;
        if idx > files.len() {
            Ref::map(files, |_| Path::new("(unknown)"))
        } else {
            Ref::map(files, |files| files[idx].as_path())
        }
    }

    /// Iterate over known file paths.
    pub fn for_each<F: FnMut(&Path)>(&self, mut f: F) {
        for each in self.files.borrow().iter() {
            f(each);
        }
    }
}

impl Context {
    // ------------------------------------------------------------------------
    // Configuration

    /// Set a severity at and above which errors will be printed immediately.
    pub fn set_print_severity(&mut self, print_severity: Option<Severity>) {
        self.print_severity = print_severity;
    }

    /// Enables or disables pre-515.1644 BYOND integer-literal clamping.
    ///
    /// When enabled, integer literals above `i32::MAX` clamp to `i32::MAX`,
    /// including hexadecimal and octal forms. Exponent and decimal-point
    /// forms are unaffected. Disabled by default.
    pub fn set_clamp_integer_literals(&self, clamp: bool) {
        self.clamp_integer_literals.set(clamp);
    }

    /// Returns whether pre-515.1644 integer-literal clamping is enabled.
    pub fn clamp_integer_literals(&self) -> bool {
        self.clamp_integer_literals.get()
    }

    /// Enables or disables BYOND's pre-516.1682 reading of `()`.
    ///
    /// When enabled, `()` written as a whole argument, list index, string
    /// embed, conditional branch, or `return` value stands for an omitted
    /// expression, and is an error elsewhere. When disabled, `()` is always
    /// an error. Disabled by default.
    pub fn set_pre_1682_empty_parens(&self, enabled: bool) {
        self.pre_1682_empty_parens.set(enabled);
    }

    /// Returns whether pre-516.1682 `()` omissions are enabled.
    pub fn pre_1682_empty_parens(&self) -> bool {
        self.pre_1682_empty_parens.get()
    }

    /// Sets whether multiline macro call expansions are located at the
    /// closing parenthesis instead of the macro name.
    ///
    /// DreamMaker gives those tokens the line of the closing parenthesis in
    /// debug information, so a compiler reproducing DreamMaker's line numbers
    /// enables this option. Disabled by default so diagnostics and editor
    /// features point to the macro name.
    pub fn set_expansions_at_closing_line(&self, enabled: bool) {
        self.expansions_at_closing_line.set(enabled);
    }

    /// Returns whether multiline macro call expansions are located at the
    /// closing parenthesis.
    pub fn expansions_at_closing_line(&self) -> bool {
        self.expansions_at_closing_line.get()
    }

    /// Sets whether the parser declares only built-ins from before BYOND 516.1648.
    ///
    /// Builds before 516.1648 do not declare `/alist`, `/callee`, `/pixloc`, or
    /// `/vector` (so source code may define them as ordinary types), omit the
    /// `icon_w`, `icon_z`, and `pixloc` variables, and lack the global procs added
    /// in BYOND 516 such as `lerp()`. Disabled by default, which registers the
    /// BYOND 516 built-in set.
    pub fn set_pre_516_builtins(&self, enabled: bool) {
        self.pre_516_builtins.set(enabled);
    }

    /// Returns whether the parser declares only built-ins from before BYOND
    /// 516.1648.
    pub fn pre_516_builtins(&self) -> bool {
        self.pre_516_builtins.get()
    }

    /// Omit the `icon.Size()` proc from older versions of stddef.dm.
    pub fn set_without_icon_size(&self, enabled: bool) {
        self.without_icon_size.set(enabled);
    }

    pub(crate) fn without_icon_size(&self) -> bool {
        self.without_icon_size.get()
    }

    /// Sets whether `/image` also declares the legacy movable variables and
    /// atom procs that BYOND removed in 515.1638.
    ///
    /// On BYOND 515.1637, `/image` (and `/mutable_appearance` through it)
    /// includes `bounds`, `bound_x`, `bound_y`, `bound_width`, `bound_height`,
    /// `locs`, `step_size`, `step_x`, `step_y`, and the 19 `/atom` interaction
    /// procs (`Click`, `Cross`, `Enter`, `MouseDown`, `Stat`, etc.). Disabled
    /// by default.
    pub fn set_legacy_movable_image_builtins(&self, enabled: bool) {
        self.legacy_movable_image_builtins.set(enabled);
    }

    /// Returns whether `/image` declares the legacy movable variables and atom
    /// procs removed in BYOND 515.1638.
    pub fn legacy_movable_image_builtins(&self) -> bool {
        self.legacy_movable_image_builtins.get()
    }

    /// Sets whether `/mutable_appearance` inherits all of `/image`'s built-in
    /// variables instead of having its own built-in set.
    ///
    /// Before BYOND 515.1643, `/mutable_appearance` was a plain subtype of
    /// `/image` with `loc`, `x`, `y`, `z`, and `contents` and without
    /// `vis_flags`, `vis_locs`, or `pixloc`. Starting in 515.1643, it remains
    /// parented to `/image` for user-defined members and `parent_type`, but
    /// drops `/image`'s built-in `loc`, `x`, `y`, `z`, and `contents` and
    /// adds `vis_flags` and `vis_locs` (plus `pixloc` in BYOND 516). Disabled
    /// by default.
    pub fn set_image_derived_mutable_appearance(&self, enabled: bool) {
        self.image_derived_mutable_appearance.set(enabled);
    }

    /// Returns whether `/mutable_appearance` inherits all of `/image`'s
    /// built-in variables as before BYOND 515.1643.
    pub fn image_derived_mutable_appearance(&self) -> bool {
        self.image_derived_mutable_appearance.get()
    }

    /// Sets whether `/mutable_appearance` omits inherited built-in procs, as
    /// on BYOND 515.1643.
    ///
    /// On BYOND 515.1643, `/mutable_appearance` had no built-in procs (`New`,
    /// `Del`, `Read`, `Topic`, `Write`, `Bump`, `Move`), while still
    /// inheriting user-defined procs from `/image` and `/datum`. BYOND 515.1644
    /// restored those built-in procs. Disabled by default.
    pub fn set_mutable_appearance_without_builtin_procs(&self, enabled: bool) {
        self.mutable_appearance_without_builtin_procs.set(enabled);
    }

    /// Returns whether `/mutable_appearance` omits inherited built-in procs, as
    /// on BYOND 515.1643.
    pub fn mutable_appearance_without_builtin_procs(&self) -> bool {
        self.mutable_appearance_without_builtin_procs.get()
    }

    /// Sets whether a type's variable defaults do not require its parent type's
    /// defaults to compile first.
    ///
    /// BYOND builds before 516.1685 do not add that parent dependency. Starting in
    /// 516.1685, DreamMaker compiles a parent type's defaults first, so a default
    /// that reads `/type::name` on one of its own subtypes forms a cross-reference
    /// loop. Disabled by default, which follows the 516.1685 behavior.
    pub fn set_pre_1685_type_defaults(&self, enabled: bool) {
        self.pre_1685_type_defaults.set(enabled);
    }

    /// Returns whether type variable defaults omit the parent-first dependency
    /// introduced in BYOND 516.1685.
    pub fn pre_1685_type_defaults(&self) -> bool {
        self.pre_1685_type_defaults.get()
    }

    /// Sets whether a ternary waiting for its `:` keeps waiting inside
    /// parentheses, call arguments, and `list()` entries, as on BYOND builds
    /// before 515.1646.
    ///
    /// While it waits, a `:` directly after a literal, a call, or a list index
    /// ends the ternary's first branch instead of starting a field access, so
    /// those builds refuse `a ? max("x":len, 1) : 2`. Disabled by default,
    /// which follows 515.1646.
    pub fn set_pre_1646_ternary_waits(&self, enabled: bool) {
        self.pre_1646_ternary_waits.set(enabled);
    }

    /// Returns whether a waiting ternary keeps waiting inside parentheses, as
    /// before BYOND 515.1646.
    pub fn pre_1646_ternary_waits(&self) -> bool {
        self.pre_1646_ternary_waits.get()
    }

    /// Sets whether `#pragma optimize ** off` stays active after later
    /// `#pragma optimize ** on` directives, as in BYOND 516.1690.
    ///
    /// BYOND 516.1690 introduced `#pragma optimize ** off` without allowing
    /// `#pragma optimize ** on` to re-enable optimization. BYOND 516.1691
    /// made `#pragma optimize ** on` re-enable it. Disabled by default,
    /// which follows the 516.1691 behavior.
    pub fn set_sticky_power_optimization_off(&self, enabled: bool) {
        self.sticky_power_optimization_off.set(enabled);
    }

    /// Returns whether `#pragma optimize ** off` stays active after
    /// `#pragma optimize ** on`, as in BYOND 516.1690.
    pub fn sticky_power_optimization_off(&self) -> bool {
        self.sticky_power_optimization_off.get()
    }

    /// Returns how many proc bodies the parser has read with this context.
    pub fn proc_bodies(&self) -> ProcBodies {
        self.proc_bodies.get()
    }

    pub(crate) fn count_proc_body(&self, parsed: bool) {
        let mut bodies = self.proc_bodies.get();
        if parsed {
            bodies.parsed += 1;
        } else {
            bodies.failed += 1;
        }
        self.proc_bodies.set(bodies);
    }

    /// Get the configuration.
    pub fn config(&self) -> &Config {
        &self.config
    }

    #[doc(hidden)]
    pub fn set_config(&mut self, config: Config) {
        self.config = config;
    }

    /// Load configuration and detect root `.dme` file.
    ///
    /// The root may be one of:
    /// - A directory, containing `SpacemanDMM.toml` or at least one `.dme` file.
    /// - A `.toml` file. If it sets `environment` then that `.dme` is loaded, otherwise a sibling `.dme` is chosen.
    /// - A `.dme` file. If it has a sibling `SpacemanDMM.toml` it is loaded, and `environment` is ignored.
    ///
    /// Returns the root `.dme` file name, or `Err` if none could be found.
    pub fn configure(&mut self, root: &Path) -> Result<PathBuf, DMError> {
        let dme: PathBuf;
        if root.is_dir() {
            // Root is a directory, so look for SpacemanDMM.toml and a .dme.
            dme = self.configure_from_directory(root)?;
        } else if let Some(ext) = root.extension()
            && ext == "toml"
        {
            // Root is a .toml file, so load it and look for a .dme.
            dme = self.configure_from_toml(root)?;
        } else if let Some(ext) = root.extension()
            && (ext == "dme" || ext == "dm")
        {
            // Root is a .dme file, so look for SpacemanDMM.toml.
            dme = self.configure_from_dme(root);
        } else {
            let file = self.register_file(root);
            return Err(DMError::new(
                Location {
                    file,
                    line: 1,
                    column: 1,
                },
                "root must be a .dme file, .toml file, or directory",
            ));
        }
        // Remove `./` from the front of the `.dme` name in case `root` started with it.
        Ok(dme.strip_prefix(".").map(Path::to_owned).unwrap_or(dme))
    }

    /// Like [configure][Self::configure] but exits on failure.
    pub fn configure_cli(&mut self, root: impl AsRef<Path>) -> PathBuf {
        let result = self.configure(root.as_ref());
        self.unwrap(result)
    }

    /// Search for `SpacemanDMM.toml` neighboring the given `.dme` if present,
    /// then force [Config::environment] to the given `.dme`.
    ///
    /// Returns the path to the `.dme` to use.
    pub fn configure_from_dme(&mut self, dme: &Path) -> PathBuf {
        // Set environment upfront.
        let env = dme.strip_prefix(".").unwrap_or(dme).to_owned();
        self.config.environment = Some(env.clone());
        // Load adjacent `SpacemanDMM.toml` if present.
        if let Some(parent) = dme.parent() {
            _ = self.configure_from_directory(parent);
        }
        // Always override `config.environment`.
        self.config.environment.insert(env).clone()
    }

    /// Search for `SpacemanDMM.toml` within the given directory, defaulting
    /// [Config::environment] if absent by searching the given directory.
    ///
    /// Sensible CLI behavior is to `configure_from_directory(".".as_ref())`.
    ///
    /// Returns the path to the `.dme` to use.
    pub fn configure_from_directory(&mut self, directory: &Path) -> Result<PathBuf, DMError> {
        let toml = directory.join("SpacemanDMM.toml");
        if toml.exists() {
            self.configure_from_toml(&toml)
        } else {
            self.detect_environment(directory)
        }
    }

    /// Load the given `.toml`, defaulting [Config::environment] if absent by
    /// searching its neighbors.
    ///
    /// Returns the path to the `.dme` to use.
    pub fn configure_from_toml(&mut self, toml: &Path) -> Result<PathBuf, DMError> {
        let file = self.register_file(toml);
        match Config::read_toml(file, toml) {
            Ok(config) => {
                // Override .toml file's `environment` with already-configured
                // environment if set by `configure_from_dme` above.
                let env = self.config.environment.take();
                self.config = config;
                self.config.environment = env.or(self.config.environment.take());
            },
            Err(err) => err.register(self),
        }
        if let Some(parent) = toml.parent() {
            self.detect_environment(parent)
        } else {
            match self.config.environment.clone() {
                Some(env) => Ok(env),
                None => {
                    // Rare weird situation
                    Err(DMError::new(
                        Location {
                            file,
                            line: 1,
                            column: 1,
                        },
                        "no .dme file detected: no `environment` set and no parent directory to search",
                    ))
                },
            }
        }
    }

    fn detect_environment(&mut self, directory: &Path) -> Result<PathBuf, DMError> {
        match &self.config.environment {
            Some(env) => {
                // `environment` is set, so join `directory` with it.
                let env = directory.join(env);
                let env = env.strip_prefix(".").map(Path::to_owned).unwrap_or(env);
                Ok(self.config.environment.insert(env).to_owned())
            },
            None => {
                // No `environment` set, so search `directory` for it.
                let directory = if directory == "" {
                    ".".as_ref()
                } else {
                    directory
                };

                let file = self.register_file(directory);
                let mut error = DMError::new(
                    Location {
                        file,
                        line: 1,
                        column: 1,
                    },
                    "no .dme file detected",
                );
                let mut warning = DMError::new(
                    Location {
                        file,
                        line: 1,
                        column: 1,
                    },
                    "to pick another .dme file, set `environment` in SpacemanDMM.toml, or try passing `-e`",
                )
                .with_severity(Severity::Info);
                let mut best = None;
                match std::fs::read_dir(directory) {
                    Ok(read_dir) => {
                        for (i, entry) in read_dir.enumerate() {
                            let location = Location {
                                file,
                                line: (i + 1) as u32,
                                column: 1,
                            };
                            match entry {
                                Ok(entry) => {
                                    let name = entry.file_name();
                                    let utf8_name = name.to_string_lossy();
                                    if !utf8_name.ends_with(".dme") {
                                        continue;
                                    }
                                    // For determinism, pick the alphabetically first `.dme` file.
                                    if let Some(best) = &mut best {
                                        if name < *best {
                                            warning
                                                .add_note(location, format!("candidate: {best:?}"));
                                            *best = name;
                                        } else {
                                            warning
                                                .add_note(location, format!("candidate: {name:?}"));
                                        }
                                    } else {
                                        best = Some(name);
                                    }
                                },
                                Err(err) => {
                                    error.add_note(location, err.to_string());
                                },
                            }
                        }
                    },
                    Err(err) => error = error.with_cause(err),
                }
                if !warning.notes.is_empty() {
                    self.register_error(warning);
                }
                match best {
                    Some(best) => {
                        let path = directory.join(best);
                        let path = path.strip_prefix(".").map(Path::to_owned).unwrap_or(path);
                        Ok(self.config.environment.insert(path).to_owned())
                    },
                    None => Err(error),
                }
            },
        }
    }

    // ------------------------------------------------------------------------
    // Files

    pub fn files(&self) -> &FileList {
        &self.files
    }

    /// Add a new file to the context and return its index.
    pub fn register_file(&self, path: &Path) -> FileId {
        self.files.register(path)
    }

    /// Look up a file path by its index returned from `register_file`.
    pub fn file_path(&self, file: FileId) -> Ref<'_, Path> {
        self.files.get_path(file)
    }

    // ------------------------------------------------------------------------
    // Errors

    /// Records the closing parenthesis location of a multiline macro call.
    pub(crate) fn note_macro_close(&self, call: Location, close: Location) {
        self.macro_closes.borrow_mut().entry(call).or_insert(close);
    }

    /// Returns the line DreamMaker gives code at `at` in debug information
    /// and `__LINE__`.
    ///
    /// For a multiline macro call located at the macro name, this returns
    /// the line of the closing parenthesis. Otherwise, it returns `at.line`.
    pub fn debug_line(&self, at: Location) -> u32 {
        match self.macro_closes.borrow().get(&at) {
            Some(close) => close.line,
            None => at.line,
        }
    }

    /// Records the number of line breaks inside the token at `at`.
    pub(crate) fn note_token_breaks(&self, at: Location, breaks: u32) {
        self.token_breaks.borrow_mut().insert(at, breaks);
    }

    /// Returns the number of line breaks inside the token at `at`, excluding
    /// line continuations.
    pub(crate) fn token_breaks(&self, at: Location) -> u32 {
        self.token_breaks.borrow().get(&at).copied().unwrap_or(0)
    }

    /// Records the whitespace before the token at `at`.
    pub(crate) fn note_spacing(&self, at: Location, spacing: crate::lexer::Spacing) {
        self.spacings.borrow_mut().insert(at, spacing);
    }

    /// Returns the recorded whitespace before the token at `at`, for macro
    /// stringification.
    ///
    /// Whitespace is recorded only when it contains a tab or a line
    /// continuation. Plain spaces on a single line are derived from column
    /// numbers instead.
    pub(crate) fn spacing(&self, at: Location) -> Option<crate::lexer::Spacing> {
        self.spacings.borrow().get(&at).cloned()
    }

    /// Records a literal's original source text for macro stringification.
    pub fn note_written_text(&self, at: Location, text: &str) {
        self.written_texts.borrow_mut().insert(at, text.into());
    }

    /// Returns a literal's recorded source text, if available.
    pub fn written_text(&self, at: Location) -> Option<Box<str>> {
        self.written_texts.borrow().get(&at).cloned()
    }

    /// Records a source macro invocation that has no expansion token at its
    /// location.
    pub(crate) fn note_macro_start(&self, at: Location) {
        self.macro_starts.borrow_mut().insert(at);
    }

    /// Returns the first source macro invocation in `range` that has no
    /// expansion token at its location.
    ///
    /// This covers macros that expand to nothing, as well as multiline macro
    /// calls when [`Context::expansions_at_closing_line`] is enabled.
    pub fn first_macro_start(&self, range: std::ops::Range<Location>) -> Option<Location> {
        self.macro_starts.borrow().range(range).next().copied()
    }

    /// Records the location given to the tokens of a macro expansion.
    pub(crate) fn note_expansion(&self, at: Location) {
        self.expansions.borrow_mut().insert(at);
    }

    /// Records that the macro expansion located at `at` spells a `-` and
    /// a number with nothing between them.
    pub(crate) fn note_negative_literal(&self, at: Location) {
        self.negative_literals.borrow_mut().insert(at);
    }

    /// Returns whether a `-` at `minus` and a number at `number` were
    /// written as one negative number, as DreamMaker reads them: with
    /// nothing between them in the source, or both inside one macro
    /// expansion that spells them together. Tokens from different
    /// expansions, or from an expansion and the source around it, never
    /// form one. An expansion is judged as a whole, so one that spells
    /// both `-1` and `- 1` reads each as `-1`.
    pub fn is_negative_literal(&self, minus: Location, number: Location) -> bool {
        match (self.is_expansion(minus), self.is_expansion(number)) {
            (false, false) => minus.line == number.line && minus.column + 1 == number.column,
            (true, true) => minus == number && self.negative_literals.borrow().contains(&minus),
            _ => false,
        }
    }

    /// Returns whether tokens at `at` come from a macro expansion.
    pub fn is_expansion(&self, at: Location) -> bool {
        self.expansions.borrow().contains(&at)
    }

    /// Records the end line of a multiline token.
    pub(crate) fn note_token_end(&self, start: Location, line: u32) {
        self.token_ends.borrow_mut().insert(start, line);
    }

    /// Returns the end line of the token at `start`, if it spans multiple
    /// lines.
    pub fn token_end(&self, start: Location) -> Option<u32> {
        self.token_ends.borrow().get(&start).copied()
    }

    /// Records where a preprocessor directive starts.
    pub(crate) fn note_directive(&self, at: Location) {
        self.directives.borrow_mut().insert(at);
    }

    /// Returns the first preprocessor directive in `range`.
    pub fn first_directive(&self, range: std::ops::Range<Location>) -> Option<Location> {
        self.directives.borrow().range(range).next().copied()
    }

    /// Clears all location data recorded for a file before it is lexed again.
    pub(crate) fn forget_file_locations(&self, file: FileId) {
        let range = Location {
            file,
            line: 0,
            column: 0,
        }..=Location {
            file,
            line: u32::MAX,
            column: u16::MAX,
        };
        fn forget<V>(
            map: &mut std::collections::BTreeMap<Location, V>,
            range: std::ops::RangeInclusive<Location>,
        ) {
            let keys: Vec<Location> = map.range(range).map(|(&k, _)| k).collect();
            for key in keys {
                map.remove(&key);
            }
        }
        fn forget_set(
            set: &mut std::collections::BTreeSet<Location>,
            range: std::ops::RangeInclusive<Location>,
        ) {
            let keys: Vec<Location> = set.range(range).copied().collect();
            for key in keys {
                set.remove(&key);
            }
        }
        forget(&mut self.written_texts.borrow_mut(), range.clone());
        forget(&mut self.token_ends.borrow_mut(), range.clone());
        forget(&mut self.macro_closes.borrow_mut(), range.clone());
        forget(&mut self.spacings.borrow_mut(), range.clone());
        forget(&mut self.token_breaks.borrow_mut(), range.clone());
        forget_set(&mut self.macro_starts.borrow_mut(), range.clone());
        forget_set(&mut self.expansions.borrow_mut(), range.clone());
        forget_set(&mut self.negative_literals.borrow_mut(), range.clone());
        forget_set(&mut self.directives.borrow_mut(), range);
    }

    /// Push an error or other diagnostic to the context.
    pub fn register_error(&self, error: DMError) {
        let Some(error) = self.config.set_configured_severity(error) else {
            return; // errortype is disabled
        };
        // ignore errors with severity above configured level
        if !self.config.registerable_error(&error) {
            return;
        }
        if let Some(print_severity) = self.print_severity
            && error.severity() <= print_severity
        {
            let stderr = termcolor::StandardStream::stderr(termcolor::ColorChoice::Auto);
            self.pretty_print_error(&mut stderr.lock(), &error)
                .expect("error writing to stderr");
        }
        self.errors.borrow_mut().push(error);
    }

    /// Like [Result::unwrap], but pretty-prints the DMError and exits, for CLI use.
    pub fn unwrap<T>(&self, result: Result<T, DMError>) -> T {
        match result {
            Ok(ok) => ok,
            Err(error) => {
                let stderr = termcolor::StandardStream::stderr(termcolor::ColorChoice::Auto);
                let stderr = &mut stderr.lock();
                for err in self.errors().iter() {
                    // Don't double-print errors which would have been printed immediately.
                    if self.print_severity.is_none_or(|p| err.severity > p) {
                        _ = self.pretty_print_error(stderr, err);
                    }
                }
                self.pretty_print_error(stderr, &error).unwrap();
                std::process::exit(1);
            },
        }
    }

    /// Access the list of diagnostics generated so far.
    pub fn errors(&self) -> Ref<'_, [DMError]> {
        Ref::map(self.errors.borrow(), |x| &**x)
    }

    /// Mutably access the diagnostics list. Dangerous.
    #[doc(hidden)]
    pub fn errors_mut(&self) -> RefMut<'_, Vec<DMError>> {
        self.errors.borrow_mut()
    }

    /// Pretty-print a `DMError` to the given output.
    pub fn pretty_print_error<W: termcolor::WriteColor>(
        &self,
        w: &mut W,
        error: &DMError,
    ) -> io::Result<()> {
        writeln!(
            w,
            "{}, line {}, column {}:",
            self.file_path(error.location.file).display(),
            error.location.line,
            error.location.column,
        )?;

        w.set_color(&error.severity.style())?;
        write!(w, "{}", error.severity())?;
        w.reset()?;
        writeln!(w, ": {}", error.description())?;

        for note in error.notes().iter() {
            if note.location == error.location {
                writeln!(w, "- {}", note.description)?;
            } else if note.location.file == error.location.file {
                writeln!(
                    w,
                    "- {}:{}: {}",
                    note.location.line, note.location.column, note.description,
                )?;
            } else {
                writeln!(
                    w,
                    "- {}:{}:{}: {}",
                    self.file_path(note.location.file).display(),
                    note.location.line,
                    note.location.column,
                    note.description,
                )?;
            }
        }
        writeln!(w)
    }

    pub fn pretty_print_error_nocolor<W: io::Write>(
        &self,
        w: &mut W,
        error: &DMError,
    ) -> io::Result<()> {
        self.pretty_print_error(&mut termcolor::NoColor::new(w), error)
    }

    /// Pretty-print all registered diagnostics to standard error.
    ///
    /// Returns `true` if any errors were printed, `false` if none were.
    fn print_all_errors(&self, min_severity: Severity) -> bool {
        let stderr = termcolor::StandardStream::stderr(termcolor::ColorChoice::Auto);
        let stderr = &mut stderr.lock();
        let errors = self.errors();
        let mut printed = false;
        for err in errors.iter() {
            if err.severity <= min_severity {
                self.pretty_print_error(stderr, err)
                    .expect("error writing to stderr");
                printed = true;
            }
        }
        printed
    }

    /// Print messages and panic if there were any errors.
    #[doc(hidden)]
    pub fn assert_success(&self) {
        if self.print_all_errors(Severity::Info) {
            panic!("there were parse errors");
        }
    }

    // ------------------------------------------------------------------------
    // Additional diagnostics

    pub fn reset_io_time(&self) {
        self.io_time.take();
    }

    pub fn add_io_time(&self, add: std::time::Duration) {
        self.io_time.set(self.io_time.get() + add);
    }

    pub fn get_io_time(&self) -> std::time::Duration {
        self.io_time.get()
    }
}

// ----------------------------------------------------------------------------
// Location handling

/// File, line, and column information for an error.
#[derive(Debug, Copy, Clone, Eq, PartialEq, Ord, PartialOrd, Hash, GetSize, Serialize)]
pub struct Location {
    /// The index into the file table.
    pub file: FileId,
    /// The line number, starting at 1.
    pub line: u32,
    /// The column number, starting at 1.
    pub column: u16,
}

impl Location {
    pub const BUILTINS: Location = Location {
        file: FileId::BUILTINS,
        line: 1,
        column: 1,
    };

    pub const UNKNOWN: Location = Location {
        file: FileId::UNKNOWN,
        line: 1,
        column: 1,
    };

    /// Pack this Location for use in `u64`-keyed structures.
    pub fn pack(self) -> u64 {
        (u64::from(self.file.0) << 48) | (u64::from(self.line) << 16) | u64::from(self.column)
    }

    /// Return the predecessor of this `Location`.
    pub fn pred(mut self) -> Location {
        if self.column != 0 {
            self.column -= 1;
        } else if self.line != 0 {
            self.column = !0;
            self.line -= 1;
        } else if self.file == FileId::UNKNOWN {
            // This file ID generally comes from using Location::default().
            // In that case hopefully it's a test or something, so just let it
            // stay 0:0.
        } else if self.file.0 != 0 {
            self.column = !0;
            self.line = !0;
            self.file.0 -= 1;
        } else {
            panic!("cannot take pred() of lowest possible Location")
        }
        self
    }

    pub fn add_columns(mut self, num: u16) -> Location {
        self.column += num;
        self
    }

    pub fn is_builtins(self) -> bool {
        self.file == FileId::BUILTINS
    }
}

/// A trait for types which may yield location information.
pub(crate) trait HasLocation {
    /// Get the current location of this parsing stage.
    fn location(&self) -> Location;

    #[inline]
    #[doc(hidden)]
    fn error<S: Into<String>>(&self, message: S) -> DMError {
        DMError::new(self.location(), message)
    }
}

// ----------------------------------------------------------------------------
// Error handling

/// The possible diagnostic severities available.
#[derive(Debug, Copy, Clone, Eq, PartialEq, Ord, PartialOrd, Default)]
pub enum Severity {
    #[default]
    Error = 1,
    Warning = 2,
    Info = 3,
    Hint = 4,
}

impl Severity {
    fn style(self) -> ColorSpec {
        let mut spec = ColorSpec::new();
        match self {
            Severity::Error => {
                spec.set_fg(Some(Color::Red));
            },
            Severity::Warning => {
                spec.set_fg(Some(Color::Yellow));
            },
            Severity::Info => {
                spec.set_fg(Some(Color::White)).set_intense(true);
            },
            Severity::Hint => {},
        }
        spec
    }
}

impl fmt::Display for Severity {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match *self {
            Severity::Error => f.write_str("error"),
            Severity::Warning => f.write_str("warning"),
            Severity::Info => f.write_str("info"),
            Severity::Hint => f.write_str("hint"),
        }
    }
}

/// A component which generated a diagnostic, when separation is desired.
#[derive(Debug, Copy, Clone, Eq, PartialEq, Default)]
pub enum Component {
    #[default]
    Unspecified,
    DreamChecker,
}

impl Component {
    pub fn name(self) -> Option<&'static str> {
        match self {
            Component::Unspecified => None,
            Component::DreamChecker => Some("dreamchecker"),
        }
    }
}

impl fmt::Display for Component {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self.name() {
            Some(name) => f.write_str(name),
            None => Ok(()),
        }
    }
}

/// An error produced during DM parsing, with location information.
#[derive(Debug)]
#[must_use]
pub struct DMError {
    location: Location,
    severity: Severity,
    component: Component,
    description: String,
    notes: Vec<DiagnosticNote>,
    cause: Option<Box<dyn error::Error + Send + Sync>>,
    errortype: Option<&'static str>,
}

/// An additional note attached to an error, at some other location.
#[derive(Debug, Clone)]
pub struct DiagnosticNote {
    location: Location,
    description: String,
}

#[allow(unused_variables)]
impl DMError {
    pub fn new<S: Into<String>>(location: Location, desc: S) -> DMError {
        DMError {
            location,
            severity: Default::default(),
            component: Default::default(),
            description: desc.into(),
            notes: Vec::new(),
            cause: None,
            errortype: None,
        }
    }

    fn with_boxed_cause(mut self, cause: Box<dyn error::Error + Send + Sync>) -> DMError {
        self.add_note(self.location, cause.to_string());
        self.cause = Some(cause);
        self
    }

    pub fn with_cause<E: error::Error + Send + Sync + 'static>(self, cause: E) -> DMError {
        self.with_boxed_cause(Box::new(cause))
    }

    pub fn with_severity(mut self, severity: Severity) -> DMError {
        self.severity = severity;
        self
    }

    pub fn add_note<S: Into<String>>(&mut self, location: Location, desc: S) {
        self.notes.push(DiagnosticNote {
            location,
            description: desc.into(),
        });
    }

    pub fn with_note<S: Into<String>>(mut self, location: Location, desc: S) -> DMError {
        self.add_note(location, desc);
        self
    }

    pub fn with_component(mut self, component: Component) -> DMError {
        self.component = component;
        self
    }

    pub fn with_errortype(mut self, errortype: &'static str) -> DMError {
        self.errortype = Some(errortype);
        self
    }

    pub fn with_location(mut self, location: Location) -> DMError {
        self.location = location;
        self
    }

    #[inline]
    pub fn register(self, context: &Context) {
        context.register_error(self)
    }

    /// Get the location in the code at which this error was observed.
    pub fn location(&self) -> Location {
        self.location
    }

    /// Get the severity of this diagnostic.
    pub fn severity(&self) -> Severity {
        self.severity
    }

    /// Get the component which generated this diagnostic.
    pub fn component(&self) -> Component {
        self.component
    }

    /// Get the description associated with this error.
    pub fn description(&self) -> &str {
        &self.description
    }

    /// Get the errortype associated with this error.
    pub fn errortype(&self) -> Option<&'static str> {
        self.errortype
    }

    /// Get the additional notes associated with this error.
    pub fn notes(&self) -> &[DiagnosticNote] {
        &self.notes
    }
}

impl fmt::Display for DMError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        // Like `pretty_print_error` above, but without filename information.
        write!(
            f,
            "{}:{}: {}: {}",
            self.location.line, self.location.column, self.severity, self.description
        )?;
        for note in self.notes.iter() {
            if note.location == self.location {
                write!(f, "\n- {}", note.description)?;
            } else {
                write!(
                    f,
                    "\n- {}:{}: {}",
                    note.location.line, note.location.column, note.description,
                )?;
            }
        }
        Ok(())
    }
}

impl error::Error for DMError {
    fn description(&self) -> &str {
        &self.description
    }

    fn cause(&self) -> Option<&dyn error::Error> {
        self.cause.as_ref().map(|x| &**x as &dyn error::Error)
    }
}

impl Clone for DMError {
    fn clone(&self) -> DMError {
        DMError {
            location: self.location,
            severity: self.severity,
            component: self.component,
            description: self.description.clone(),
            notes: self.notes.clone(),
            cause: None, // not trivially cloneable
            errortype: self.errortype,
        }
    }
}

impl DiagnosticNote {
    /// Get the location in the code at which this error was observed.
    pub fn location(&self) -> Location {
        self.location
    }

    /// Get the description associated with this error.
    pub fn description(&self) -> &str {
        &self.description
    }
}
