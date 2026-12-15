//! Minimalist parser which turns a token stream into an object tree.

use std::borrow::Cow;
use std::collections::{BTreeMap, VecDeque};
use std::ops::Range;
use std::str::FromStr;

use crate::annotation::{Annotation, AnnotationTree};
use crate::ast::*;
use crate::docs::{DocCollection, DocComment, DocTarget};
use crate::lexer::{LocatedToken, Punctuation, StringKind, Token};
use crate::objtree::{ObjectTree, ObjectTreeBuilder, TypeIndex, VarBlock, VarDeclarationSyntax};
use crate::{Context, DMError, FileId, HasLocation, Location, Severity};

// ----------------------------------------------------------------------------
// Error handling

type Status<T> = Result<Option<T>, DMError>;
// Ok(Some(x)) = the thing was parsed successfully
// Ok(None) = there isn't one of those here, nothing was read, try another
// Err(e) = an unrecoverable error

#[inline]
fn success<T>(t: T) -> Status<T> {
    Ok(Some(t))
}

#[inline]
fn try_another<T>() -> Status<T> {
    Ok(None)
}

const SUCCESS: Status<()> = Ok(Some(()));

#[derive(Clone, Debug)]
struct VarDeclContext {
    absolute: bool,
    block: Option<VarBlock>,
    path: Vec<(Ident, Location)>,
}

impl VarDeclContext {
    fn finish(self) -> VarDeclarationSyntax {
        VarDeclarationSyntax {
            absolute: self.absolute,
            block: self.block,
            path: self.path.into_boxed_slice(),
            parse_order: 0,
        }
    }
}

/// One alternative in a "got X, expected one of: ..." error.
/// We only format when the error happens since alternatives are recorded for every token.
#[derive(PartialEq, Eq, Hash)]
enum Expected {
    Text(Cow<'static, str>),
    Keyword(Ident),
}

impl std::fmt::Display for Expected {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Expected::Text(text) => f.write_str(text),
            Expected::Keyword(ident) => write!(f, "`{ident}`"),
        }
    }
}

macro_rules! require {
    ($self:ident.$($rest:tt)*) => {{
        let v = $self.$($rest)*;
        $self.require(v)?
    }}
}

macro_rules! leading {
    ($e:expr) => {
        match $e? {
            Some(x) => x,
            None => return try_another(),
        }
    };
}

macro_rules! take_match {
    (
        $self:ident {
            $(
                $p:pat $( if $condition:expr )? => $branch:expr,
            )*
        }
        // else mandatory because you should never be matching on every option
        else $else:expr
    ) => {
        // Both $p introduce bindings. The first set are by-ref, the second set
        // are by-move. It'd be nice to warn if *both* were unused, but warning
        // when just one is unused is too much, so don't warn.
        {
            #[allow(unused_variables)]
            match $self.peek() {
                $(
                    $p $( if $condition )? => {
                        // inner match that moves instead of refs
                        match $self.take() {
                            // no duplicate `if` because types are different
                            $p => {
                                #[warn(unused_variables)]
                                $branch
                            }
                            // might be unreachable because of missing `if`
                            #[allow(unreachable_patterns)]
                            _ => panic!("take_match inner match failed somehow"),
                        }
                    }
                )*
                _ => $else
            }
        }
    }
}

// ----------------------------------------------------------------------------
// Convenience functions

impl Context {
    /// Parse a token stream into an expression.
    ///
    /// Fatal errors will be directly returned and miscellaneous diagnostics will
    /// be registered with this context.
    pub fn parse_expression<I>(&self, location: Location, iter: I) -> Result<Expression, DMError>
    where
        I: IntoIterator<Item = LocatedToken>,
    {
        let mut parser = Parser::new_direct(self, iter);
        parser.location = location;
        let expression = parser.expression();
        parser.report_empty_parens();
        parser.require(expression)
    }
}

/// How far a range loop's `step` is read as DreamMaker's simple chain of
/// fields, see [`Parser::is_single_step_term`].
#[derive(Clone, Copy)]
enum StepChain {
    /// A name or literal and plain fields so far.
    Simple,
    /// The chain ended in `[i]` or `.f()`. Only a field or call may follow.
    AfterSuffix,
    /// The chain ended in `++` or `--`. Nothing may follow.
    AfterIncrement,
    /// Read as an ordinary expression: anything but `++` or `--` follows.
    General,
}

// ----------------------------------------------------------------------------
// Operator precedence table

#[derive(Debug, Clone, Copy)]
struct OpInfo {
    strength: Strength,
    token: Punctuation,
    oper: Op,
}

impl OpInfo {
    fn matches(self, token: &Token) -> bool {
        match *token {
            Token::Punct(p) => self.token == p,
            _ => false,
        }
    }
}

#[derive(Debug, Clone, Copy)]
// Too much effort to change now, and it matches the ast naming, so whatever
#[allow(clippy::enum_variant_names)]
enum Op {
    BinaryOp(BinaryOp),
    AssignOp(AssignOp),
    TernaryOp(TernaryOp),
}

impl Op {
    fn build(self, lhs: Box<Expression>, rhs: Box<Expression>) -> Expression {
        match self {
            Op::BinaryOp(op) => Expression::BinaryOp { op, lhs, rhs },
            Op::AssignOp(op) => Expression::AssignOp { op, lhs, rhs },
            Op::TernaryOp(_) => unreachable!(),
        }
    }
}

macro_rules! oper_table {
    (@elem ($strength:ident) ($kind:ident, $op:ident)) => {
        OpInfo {
            strength: Strength::$strength,
            token: Punctuation::$op,
            oper: Op::$kind($kind::$op),
        }
    };
    (@elem ($strength:ident) ($kind:ident, $op:ident = $punct:ident)) => {
        OpInfo {
            strength: Strength::$strength,
            token: Punctuation::$punct,
            oper: Op::$kind($kind::$op),
        }
    };
    ($name:ident; $($strength:ident {$($child:tt,)*})*) => {
        #[derive(Debug, Clone, Copy, Eq, PartialEq, Ord, PartialOrd)]
        enum Strength {
            $($strength),*
        }

        const $name: &'static [OpInfo] = &[
            $($(
                oper_table!(@elem ($strength) $child),
            )*)*
        ];
    }
}

// Highest precedence is first in the list, to match the reference.
oper_table! { BINARY_OPS;
    // () . : /        // here . : / are path operators
    // [] ?[]
    // . : ?. :
    // ~ ! - ++ --     // unary operators
    // **
    Pow {
        (BinaryOp, Pow),
    }
    // * / % %%
    Mul {
        (BinaryOp, Mul), //
        (BinaryOp, Div = Slash), //
        (BinaryOp, Mod),
        (BinaryOp, FloatMod),
    }
    // + -
    Add {
        (BinaryOp, Add),
        (BinaryOp, Sub),
    }
    // < <= > >=
    Compare {
        (BinaryOp, Less),
        (BinaryOp, Greater),
        (BinaryOp, LessEq),
        (BinaryOp, GreaterEq),
        (BinaryOp, LessOrGreater),
    }
    // << >>
    Shift {
        (BinaryOp, LShift),
        (BinaryOp, RShift),
    }
    // == != <> ~= ~!
    Equality {
        (BinaryOp, Eq),
        (BinaryOp, NotEq), //
        (BinaryOp, NotEq = LessGreater),
        (BinaryOp, Equiv),
        (BinaryOp, NotEquiv),
    }
    // &
    BitAnd {
        (BinaryOp, BitAnd),
    }
    // ^
    BitXor {
        (BinaryOp, BitXor),
    }
    // |
    BitOr {
        (BinaryOp, BitOr),
    }
    // &&
    And {
        (BinaryOp, And),
    }
    // ||
    Or {
        (BinaryOp, Or),
    }
    // ?               // ternary a ? b : c
    Conditional {
        (TernaryOp, Conditional = QuestionMark),
    }
    // = += -= -= *= /= %= %%= &= |= ^= <<= >>=
    Assign {
        (AssignOp, Assign),
        (AssignOp, AddAssign),
        (AssignOp, SubAssign),
        (AssignOp, MulAssign),
        (AssignOp, DivAssign),
        (AssignOp, ModAssign),
        (AssignOp, FloatModAssign),
        (AssignOp, BitAndAssign),
        (AssignOp, BitOrAssign),
        (AssignOp, BitXorAssign),
        (AssignOp, LShiftAssign),
        (AssignOp, RShiftAssign),
        (AssignOp, AssignInto),
        (AssignOp, AndAssign),
        (AssignOp, OrAssign),
    }
    // "in" is special and has different precedence in different contexts
    In {
        // N.B. the RHS of "in" is evaluated before the LHS
        (BinaryOp, In),
    }
}

impl Strength {
    fn right_binding(self) -> bool {
        matches!(self, Strength::Assign)
    }
}

// ----------------------------------------------------------------------------
// Token-tree-based skip and recovery handling

#[derive(Debug, Copy, Clone)]
enum TTKind {
    Paren,   // ()
    Brace,   // {}
    Bracket, // []
}

impl TTKind {
    fn from_token(token: &Token) -> Option<TTKind> {
        match *token {
            Token!['('] => Some(TTKind::Paren),
            Token!['{'] => Some(TTKind::Brace),
            Token!['['] => Some(TTKind::Bracket),
            _ => None,
        }
    }

    fn end(self) -> &'static str {
        match self {
            TTKind::Paren => "`)`",
            TTKind::Brace => "`}`",
            TTKind::Bracket => "`]`",
        }
    }

    fn is_end(self, token: &Token) -> bool {
        matches!(
            (self, token),
            (TTKind::Paren, &Token![')'])
                | (TTKind::Brace, &Token!['}'])
                | (TTKind::Bracket, &Token![']'])
        )
    }
}

// ----------------------------------------------------------------------------
// The parser

/// A single-lookahead, recursive-descent DM parser.
///
/// Results are accumulated into an inner [ObjectTree].
/// To parse an entire environment, use [Context::parse_environment].
///
/// To parse an expression, use [Context::parse_expression].
pub struct Parser<'ctx, 'an, 'inp> {
    context: &'ctx Context,
    annotations: Option<&'an mut AnnotationTree>,
    tree: ObjectTreeBuilder,
    fatal_errored: bool,

    input: Box<dyn Iterator<Item = LocatedToken> + 'inp>,
    eof: bool,
    possible_indentation_error: bool,
    /// Lookahead buffer. Usually one token, sometimes two in error handling.
    next: VecDeque<LocatedToken>,
    location: Location,
    expected: Vec<Expected>,
    skipping_location: Option<Location>,

    doc_comments_pending: VecDeque<(Location, DocComment)>,
    module_docs: BTreeMap<FileId, Vec<(u32, DocComment)>>,

    procs: bool,

    /// Next source token after the body and after each statement, for debug
    /// lines.
    in_body: bool,
    after_body: Option<Location>,
    /// Whether a `catch` parameter is being read, where a `var/`
    /// declaration can stand for a term.
    in_catch_parameter: bool,
    /// Whether the next argument list is inside a ternary's first branch,
    /// for [`Context::set_pre_1646_ternary_waits`].
    in_ternary_arguments: bool,
    /// The root types a definition named before the proc body being read,
    /// such as `datum` after `/datum/t`. See `catch_var`.
    named_root_types: Vec<Ident>,
    next_lines: Vec<(Location, u32)>,
    /// Start location and end line of the last token consumed.
    last_taken: Location,
    last_taken_line: u32,
    /// Multiline end locations and operator lines collected so far.
    end_lines: Vec<(Location, u32)>,
    operator_lines: Vec<(Location, u32)>,
    /// Locations of `()` not yet found in a place that allows them.
    empty_parens: Vec<Location>,
}

impl<'ctx, 'an, 'inp> HasLocation for Parser<'ctx, 'an, 'inp> {
    fn location(&self) -> Location {
        self.location
    }
}

impl<'ctx, 'an, 'inp> Parser<'ctx, 'an, 'inp> {
    /// Construct a new parser using the given input stream.
    pub fn new<I: IntoIterator<Item = LocatedToken> + 'inp>(
        context: &'ctx Context,
        input: I,
    ) -> Self
    where
        'ctx: 'inp,
    {
        Self::new_direct(
            context,
            crate::indents::IndentProcessor::new(context, input),
        )
    }

    /// Construct a new parser directly from the given input stream, without
    /// processing indentation.
    fn new_direct<I: IntoIterator<Item = LocatedToken> + 'inp>(
        context: &'ctx Context,
        input: I,
    ) -> Self {
        Parser {
            context,
            annotations: None,
            tree: Default::default(),
            fatal_errored: false,

            input: Box::new(input.into_iter()),
            eof: false,
            possible_indentation_error: false,
            next: Default::default(),
            location: Location::UNKNOWN,
            expected: Vec::new(),
            skipping_location: None,

            doc_comments_pending: Default::default(),
            module_docs: Default::default(),

            procs: false,

            in_body: false,
            after_body: None,
            in_catch_parameter: false,
            in_ternary_arguments: false,
            named_root_types: Vec::new(),
            next_lines: Vec::new(),
            last_taken: Location::UNKNOWN,
            last_taken_line: 0,
            end_lines: Vec::new(),
            operator_lines: Vec::new(),
            empty_parens: Vec::new(),
        }
    }

    pub fn enable_procs(&mut self) {
        self.procs = true;
    }

    /// Reports duplicate var declarations on the same type.
    fn duplicate_var(&mut self, ty: TypeIndex, name: &Ident, location: Location) {
        if let Some(previous) = self.tree.get_var_declaration(ty, name) {
            if previous.location.is_builtins() {
                return;
            }
            DMError::new(location, format!("duplicate definition of var/{name}"))
                .with_note(previous.location, "previous definition")
                .register(self.context);
        }
    }

    pub fn annotate_to(&mut self, annotations: &'an mut AnnotationTree) {
        self.annotations = Some(annotations);
        self.procs = true;
    }

    pub fn parse_object_tree(mut self) -> ObjectTree {
        self.tree.register_builtins_for(self.context);
        self.run();
        self.finalize_object_tree()
    }

    pub fn parse_object_tree_2(mut self) -> (bool, ObjectTree) {
        self.tree.register_builtins_for(self.context);
        self.run();
        (self.fatal_errored, self.finalize_object_tree())
    }

    #[doc(hidden)]
    pub fn parse_object_tree_without_builtins(mut self) -> ObjectTree {
        self.run();
        self.tree.skip_finish()
    }

    pub fn parse_with_module_docs(
        mut self,
    ) -> (ObjectTree, BTreeMap<FileId, Vec<(u32, DocComment)>>) {
        self.tree.register_builtins_for(self.context);
        self.run();
        let docs = std::mem::take(&mut self.module_docs);
        (self.finalize_object_tree(), docs)
    }

    pub fn parse_annotations_only(mut self, annotations: &'an mut AnnotationTree) {
        self.annotate_to(annotations);
        self.run();
    }

    fn run(&mut self) {
        let root = self.root();
        if let Err(mut e) = self.require(root) {
            let loc = e.location();
            e = e.with_severity(Severity::Error);
            e.add_note(loc, "fatal error: the parser cannot continue");
            e.add_note(loc, "constant evaluation will be skipped");
            self.fatal_errored = true;
            self.context.register_error(e);
        }
        self.report_empty_parens();
    }

    /// Reports each `()` that is not a whole expression in a place where
    /// BYOND before 516.1682 reads it as an omitted expression.
    fn report_empty_parens(&mut self) {
        for location in std::mem::take(&mut self.empty_parens) {
            DMError::new(location, "missing expression").register(self.context);
        }
    }

    /// Accepts `expr` when it is a whole `()` in a place where BYOND before
    /// 516.1682 reads it as an omitted expression.
    fn allow_empty_parens(&mut self, expr: &Expression) {
        let Expression::Base { term, follow } = expr else {
            return;
        };
        if follow.is_empty()
            && term.elem == Term::Omitted
            && let Some(at) = self.empty_parens.iter().position(|&at| at == term.location)
        {
            self.empty_parens.remove(at);
            DMError::new(
                term.location,
                "`()` is accepted as an omitted expression only before BYOND 516.1682",
            )
            .with_severity(Severity::Warning)
            .with_errortype("empty_parens")
            .register(self.context);
        }
    }

    fn finalize_object_tree(self) -> ObjectTree {
        self.tree.finish(self.context, self.fatal_errored)
    }

    // ------------------------------------------------------------------------
    // Basic setup

    // Call this to get a DMError in the event of an entry point returning None
    fn parse_error(&mut self) -> DMError {
        let expected = self
            .expected
            .iter()
            .collect::<indexmap::IndexSet<_>>() // Deduplicate
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(", ");
        if self.eof {
            let mut error = self.error(format!("got EOF, expected one of: {expected}"));
            if let Some(loc) = self.skipping_location {
                error.add_note(loc, "unmatched pair here");
            }
            error
        } else {
            let got = self.peek();
            let message = format!("got `{got:#}`, expected one of: {expected}");
            let mut error = self.error(message);
            if self.possible_indentation_error {
                let next = self.peek_n(1);
                error.add_note(
                    next.start,
                    "check for extra indentation at the start of the next line",
                );
                self.possible_indentation_error = false;
            }
            error
        }
    }

    fn require<T>(&mut self, t: Result<Option<T>, DMError>) -> Result<T, DMError> {
        match t {
            Ok(Some(v)) => Ok(v),
            Ok(None) => Err(self.parse_error()),
            Err(e) => Err(e),
        }
    }

    /// Push an alternative to the "got X, expected one of: ..." list.
    fn expected(&mut self, expected: impl Into<Cow<'static, str>>) {
        let expected = expected.into();
        if !expected.is_empty() {
            // Deduped when the error is reported
            self.expected.push(Expected::Text(expected));
        }
    }

    /// Peek next token without consuming it, and update location.
    fn peek(&mut self) -> &Token {
        self.peek_n(0);
        let t = self.next.front().unwrap();
        self.location = t.start;
        &t.token
    }

    fn peek_n(&mut self, n: usize) -> &LocatedToken {
        while n >= self.next.len() {
            match self.input.next() {
                Some(LocatedToken {
                    start: location,
                    token: Token::DocComment(comment),
                    ..
                }) => {
                    self.doc_comments_pending.push_back((location, comment));
                },
                Some(token) => {
                    self.next.push_back(token);
                },
                None => {
                    if !self.eof {
                        self.eof = true;
                        self.next
                            .push_back(LocatedToken::new(self.location, Token::Eof));
                    } else {
                        panic!("internal parser error: kept parsing after EOF");
                    }
                },
            }
        }
        self.next.get(n).unwrap()
    }

    /// Consume next token unconditionally. Cannot be undone. Try `take_match!` instead.
    fn take(&mut self) -> Token {
        self.take_located().token
    }

    fn take_located(&mut self) -> LocatedToken {
        self.peek(); // Always populates self.next, so .take().unwrap() is OK
        self.doc_comments_pending.clear();
        self.expected.clear();
        let token = self.next.pop_front().unwrap();
        self.last_taken = token.start;
        self.last_taken_line = match token.token {
            Token::InterpStringEnd(_) => self
                .context
                .token_end(token.start)
                .unwrap_or(token.start.line),
            _ => self.context.debug_line(token.start),
        };
        token
    }

    fn next_comment_of_target(&mut self, target: DocTarget) -> Status<DocComment> {
        loop {
            if let Some((location, comment)) = self.doc_comments_pending.pop_front() {
                if comment.target == target {
                    self.location = location;
                    return success(comment);
                } else if comment.target == DocTarget::FollowingItem {
                    //^ out-of-position `//!` comments have to be dropped or they infect later declarations
                    self.doc_comments_pending.push_front((location, comment));
                    return Ok(None);
                }
            }
            if !self.next.is_empty() {
                return Ok(None);
            }
            match self.input.next() {
                Some(LocatedToken {
                    start: location,
                    token: Token::DocComment(comment),
                    ..
                }) => {
                    if comment.target == target {
                        self.location = location;
                        return success(comment);
                    } else if comment.target == DocTarget::FollowingItem {
                        //^ out-of-position `//!` comments have to be dropped or they infect later declarations
                        self.doc_comments_pending.push_front((location, comment));
                        return Ok(None);
                    }
                },
                Some(other) => {
                    self.next.push_back(other);
                    return Ok(None);
                },
                None => return Ok(None),
            }
        }
    }

    fn updated_location(&mut self) -> Location {
        self.peek();
        self.location
    }

    #[inline]
    fn annotate<F: FnOnce() -> Annotation>(&mut self, start: Location, f: F) {
        let end = self.updated_location();
        self.annotate_precise(start..end, f);
    }

    fn annotate_precise<F: FnOnce() -> Annotation>(&mut self, range: Range<Location>, f: F) {
        if let Some(dest) = self.annotations.as_mut() {
            dest.insert(range, f());
        }
    }

    fn exact(&mut self, tok: impl AsRef<Token>) -> Status<()> {
        self.expected(tok.as_ref().single_quoted());
        if self.peek() == tok.as_ref() {
            self.take();
            SUCCESS
        } else {
            try_another()
        }
    }

    fn ident(&mut self) -> Status<Ident> {
        self.expected("identifier");
        take_match!(self {
            Token::Ident(i, _) => success(i),
        } else try_another())
    }

    fn ident_in_seq(&mut self, idx: usize) -> Status<Ident> {
        let start = self.updated_location();
        self.expected("identifier");
        take_match!(self {
            Token::Ident(i, _) => {
                self.annotate(start, || Annotation::InSequence(idx));
                success(i)
            },
            Token::Int(i) => {
                // Handles `var/const/OPEN = 1` in some old codebases.
                DMError::new(start, format!("got `{i}`, expected identifier")).register(self.context);
                let i = Ident::from_nonstatic(&i.to_string());
                self.annotate(start, || Annotation::InSequence(idx));
                success(i)
            },
            Token![..] => {
                // Handles unscoped `..()` in some old codebases.
                DMError::new(start, "got `..`, expected identifier").register(self.context);
                let i = ident!("..");
                self.annotate(start, || Annotation::InSequence(idx));
                success(i)
            },
        } else try_another())
    }

    fn exact_ident(&mut self, ident: Ident) -> Status<()> {
        self.expected.push(Expected::Keyword(ident.clone()));
        take_match!(self {
            Token::Ident(i, _) if *i == ident => SUCCESS,
        } else try_another())
    }

    // ------------------------------------------------------------------------
    // Doc comment tracking

    fn following_doc_comment(&mut self) -> Status<DocComment> {
        //self.expected("`///`");
        //self.expected("`/**`");
        self.next_comment_of_target(DocTarget::FollowingItem)
    }

    fn enclosing_doc_comment(&mut self) -> Status<DocComment> {
        //self.expected("`//!`");
        //self.expected("`/*!`");
        self.next_comment_of_target(DocTarget::EnclosingItem)
    }

    // ------------------------------------------------------------------------
    // Object tree - root

    fn root(&mut self) -> Status<()> {
        self.tree_entries(self.tree.root_index(), None, None, None, Token::Eof)
    }

    fn tree_entries(
        &mut self,
        current: TypeIndex,
        proc_builder: Option<ProcDeclBuilder>,
        var_type: Option<VarTypeBuilder>,
        var_decl: Option<VarDeclContext>,
        terminator: Token,
    ) -> Status<()> {
        loop {
            self.expected("`;`");
            if terminator != Token::Eof {
                self.expected(terminator.single_quoted());
            }

            if current == self.tree.root_index() {
                self.expected("`//!`");
                self.expected("`/*!`");
                if let Some(module_comment) = self.enclosing_doc_comment()? {
                    // If we're not inside a type, this is where module `//!` comments appear.
                    self.module_docs
                        .entry(self.location.file)
                        .or_default()
                        .push((self.location.line, module_comment));
                    continue;
                }
            }

            take_match!(self {
                Token::Eof => break,
                tok if tok == &terminator => break,
                Token![;] => continue,
            } else {
                require!(self.tree_entry(current, proc_builder, var_type.clone(), var_decl.clone()));
            });
        }
        SUCCESS
    }

    // ------------------------------------------------------------------------
    // Object tree - types

    fn tree_path(&mut self, always_absolute: bool) -> Status<(bool, Vec<Ident>)> {
        let Some((absolute, parts)) = self.tree_path_located(always_absolute)? else {
            return Ok(None);
        };
        success((
            absolute,
            parts.into_iter().map(|(ident, _)| ident).collect(),
        ))
    }

    fn tree_path_located(
        &mut self,
        always_absolute: bool,
    ) -> Status<(bool, Vec<(Ident, Location)>)> {
        // path :: '/'? ident ('/' ident?)*

        // handle leading slash
        let start = self.updated_location();
        let (absolute, spurious_lead) = self.possible_leading_slash()?;
        let mut slash_loc = self.location;

        // 2 is ~66.0%, 4 is ~83.4%, 8 is ~99.9%
        let mut parts: Vec<(Ident, Location)> = Vec::with_capacity(2);
        // expect at least one ident
        let part_loc = self.updated_location();
        match self.ident_in_seq(parts.len())? {
            Some(i) => parts.push((i, part_loc)),
            None if !(absolute || spurious_lead) => return Ok(None),
            None => {
                slash_loc.column += 1;
                self.annotate_precise(slash_loc..slash_loc, || {
                    Annotation::IncompleteTreePath(
                        absolute,
                        parts.iter().map(|(i, _)| i.clone()).collect(),
                    )
                });
                self.context
                    .register_error(self.error("path has no effect"));
                return success((absolute, Vec::new()));
            },
        }
        // followed by ('/' ident)*
        while self.slash()?.is_some() {
            let mut slash_loc = self.location;
            let part_loc = self.updated_location();
            if let Some(i) = self.ident_in_seq(parts.len())? {
                parts.push((i, part_loc));
            } else {
                // .../operator/<non-ident> = ... / "operator/"
                // but .../operator/ident = ... / "operator" / "ident"
                let (last, _) = parts.last_mut().unwrap();
                if *last == ident!("operator") {
                    *last = ident!("operator/");
                }

                slash_loc.column += 1;
                self.annotate_precise(slash_loc..slash_loc, || {
                    Annotation::IncompleteTreePath(
                        absolute || always_absolute,
                        parts.iter().map(|(i, _)| i.clone()).collect(),
                    )
                });
            }
        }

        self.annotate(start, || {
            Annotation::TreePath(
                absolute || always_absolute,
                parts.iter().map(|(i, _)| i.clone()).collect(),
            )
        });
        success((absolute, parts))
    }

    /// Look for nothing, silently accept `/`, and complain but continue if we see a `.` or `:`.
    ///
    /// Return: `(absolute, spurious_lead)`
    fn possible_leading_slash(&mut self) -> Result<(bool, bool), DMError> {
        self.expected("`/`");
        take_match!(self {
            Token![/] => Ok((true, false)),
            t @ Token![.] |
            t @ Token![CloseColon] |
            t @ Token![:] => {
                self.error(format!("path started by {}, should be unprefixed", t.single_quoted()))
                    .with_severity(Severity::Warning)
                    .register(self.context);
                Ok((false, true))
            },
        } else Ok((false, false)))
    }

    /// Look for a `/`, and complain but continue if we see a `.` or `:`.
    fn slash(&mut self) -> Status<()> {
        self.expected("`/`");
        take_match!(self {
            Token![/] => SUCCESS,
            t @ Token![.] |
            t @ Token![CloseColon] |
            t @ Token![:] => {
                self.error(format!("path separated by {}, should be `/`", t.single_quoted()))
                    .with_severity(Severity::Warning)
                    .register(self.context);
                SUCCESS
            },
        } else try_another())
    }

    #[allow(clippy::too_many_arguments)]
    fn traverse_tree(
        &mut self,
        current: &mut TypeIndex,
        proc_builder: &mut Option<ProcDeclBuilder>,
        var_type: &mut Option<VarTypeBuilder>,
        var_decl: &mut Option<VarDeclContext>,
        path_len: usize,
        absolute: bool,
        has_following: bool,
        relative_type_location: &mut Option<Location>,
        each: &Ident,
        each_loc: Location,
    ) {
        if *each == ident!("var") {
            *var_type = Some(VarTypeBuilder::default());
            *var_decl = Some(VarDeclContext {
                absolute: absolute && has_following && *current == self.tree.root_index(),
                block: None,
                path: Vec::new(),
            });
        } else if let Some(var_type) = var_type.as_mut() {
            if let Some(var_decl) = var_decl.as_mut() {
                var_decl.path.push((each.to_owned(), each_loc));
            }
            if let Some(flag) = VarTypeFlags::from_ident(each) {
                var_type.flags |= flag;
            } else {
                var_type.type_path.push(each.to_owned());
            }
        } else if let Some(kind) = ProcDeclKind::from_name(each) {
            *proc_builder = Some(ProcDeclBuilder::new(kind, None));
        } else if let Some(builder) = proc_builder.as_mut() {
            let flags = ProcFlags::from_ident(each);
            if let Some(found) = flags {
                builder.flags |= found
            } else {
                self.error("cannot have sub-blocks of `proc/` block")
                    .register(self.context);
            }
        } else {
            let len = self
                .tree
                .get_path(*current)
                .chars()
                .filter(|&c| c == '/')
                .count()
                + path_len;
            *current = self.tree.subtype_or_add(self.location, *current, each, len);

            if !absolute
                && self
                    .context
                    .config()
                    .code_standards
                    .disallow_relative_type_definitions
            {
                *relative_type_location = Some(self.location);
            }
        }
    }

    fn tree_entry(
        &mut self,
        mut current: TypeIndex,
        mut proc_builder: Option<ProcDeclBuilder>,
        mut var_type: Option<VarTypeBuilder>,
        mut var_decl: Option<VarDeclContext>,
    ) -> Status<()> {
        // tree_entry :: path ';'
        // tree_entry :: path '{' tree_entry* '}'
        // tree_entry :: path '=' expression ';'
        // tree_entry :: path '(' argument_list ')' ';'
        // tree_entry :: path '(' argument_list ')' code_block

        let entry_start = self.updated_location();

        let mut docs = DocCollection::default();
        while let Some(doc_comment) = self.following_doc_comment()? {
            docs.push(doc_comment);
        }

        // Handle spurious `{;}` at the tree level in case of misindented block comments.
        let mut garbage: bool = false;
        while *self.peek() == Token!['{'] {
            if !garbage {
                self.expected("`/`");
                self.expected("identifier");
                self.parse_error().register(self.context);
            }
            garbage = true;
            self.take();
            while *self.peek() == Token![;] {
                self.take();
            }
            require!(self.exact(Token!['}']));
        }

        // read and calculate the current path
        let path_start = self.updated_location();
        let (absolute, mut path) = if docs.is_empty() && !garbage {
            leading!(self.tree_path_located(false))
        } else {
            require!(self.tree_path_located(false))
        };

        if absolute && current != self.tree.root_index() {
            DMError::new(
                entry_start,
                format!(
                    "nested absolute path inside {}",
                    self.tree.get_path(current)
                ),
            )
            .with_severity(Severity::Warning)
            .register(self.context);
            current = self.tree.root_index();
        }

        let path_len = path.len();
        let Some(((last_part, last_loc), traverse)) = path.split_last_mut() else {
            self.error("tree entry appears to have no name")
                .register(self.context);
            return SUCCESS;
        };

        let mut relative_type_location = None;
        macro_rules! handle_relative_type_error {
            () => {
                if let Some(loc) = relative_type_location {
                    DMError::new(loc, "relatively pathed type defined here")
                        .with_severity(Severity::Warning)
                        .register(self.context);
                }
            };
        }

        for (each, each_loc) in traverse {
            self.traverse_tree(
                &mut current,
                &mut proc_builder,
                &mut var_type,
                &mut var_decl,
                path_len,
                absolute,
                true,
                &mut relative_type_location,
                each,
                *each_loc,
            );
        }

        // parse operator overloading definitions
        if *last_part == ident!("operator")
            && let Some(operator_x) = self.try_read_operator_name()?
        {
            *last_part = operator_x;
        }

        let var_suffix = if var_type.is_some() {
            require!(self.var_suffix())
        } else {
            Default::default()
        };

        // Same-line `//!` comment for types.
        // Also incidentally allows putting `/*!` in weird places, but that's probably fine.
        while let Some(doc_comment) = self.enclosing_doc_comment()? {
            docs.push(doc_comment);
        }

        // read the contents for real
        self.expected("`=`");
        self.expected("`(`");
        self.expected("`{`");
        match self.peek() {
            Token!['{'] => {
                self.take();
                // `thing{` - block
                self.traverse_tree(
                    &mut current,
                    &mut proc_builder,
                    &mut var_type,
                    &mut var_decl,
                    path_len,
                    absolute,
                    false,
                    &mut relative_type_location,
                    last_part,
                    *last_loc,
                );
                if let Some(ctx) = var_decl.as_mut() {
                    ctx.block
                        .get_or_insert_with(|| self.tree.allocate_var_block(path_start));
                }
                handle_relative_type_error!();
                let start = self.updated_location();

                // Inside-block `//!` comments for types.
                while let Some(comment) = self.enclosing_doc_comment()? {
                    docs.push(comment);
                }
                if !docs.is_empty() && (proc_builder.is_some() || var_type.is_some()) {
                    // Can't apply docs to `var/` or `proc/` blocks.
                    DMError::new(
                        start,
                        "docs on `var/` or `proc/` block will be applied to their type",
                    )
                    .with_severity(Severity::Warning)
                    .register(self.context);
                }
                self.tree.extend_docs(current, docs);

                require!(self.tree_entries(
                    current,
                    proc_builder,
                    var_type.clone(),
                    var_decl.clone(),
                    Token!['}']
                ));

                let node = self.tree.get_path(current).to_owned();
                self.annotate(start, || {
                    Annotation::TreeBlock(reconstruct_path(
                        &node,
                        proc_builder,
                        var_type.as_ref(),
                        "",
                    ))
                });
                SUCCESS
            },
            Token![=] => {
                self.take();
                // `something=` - var
                handle_relative_type_error!();
                let location = self.location;

                let expression = require!(self.expression());
                // TODO: save `in` expression?
                let (input_type, _) = require!(self.input_specifier(false));

                // We have to annotate prior to consuming the statement terminator, as we
                // will otherwise consume following whitespace resulting in a bad annotation range
                let node = self.tree.get_path(current).to_owned();
                self.annotate(entry_start, || {
                    Annotation::Variable(reconstruct_path(
                        &node,
                        proc_builder,
                        var_type.as_ref(),
                        last_part,
                    ))
                });

                // Allow `//!` doc comments at the end of the line.
                while let Some(comment) = self.enclosing_doc_comment()? {
                    docs.push(comment);
                }

                require!(self.statement_terminator());

                if let Some(mut var_type) = var_type {
                    var_type.suffix(&var_suffix);
                    var_type.input_type = input_type;
                    self.duplicate_var(current, last_part, entry_start);
                    self.tree.declare_var(
                        current,
                        last_part,
                        location,
                        docs,
                        var_type.build(),
                        var_decl.map(VarDeclContext::finish).unwrap_or_default(),
                        Some(expression),
                    );
                } else {
                    self.tree
                        .override_var(current, last_part, location, docs, expression);
                }

                SUCCESS
            },
            Token!['('] => {
                // `something(` - proc
                require!(self.proc_params_and_body(
                    current,
                    proc_builder,
                    last_part,
                    entry_start,
                    absolute,
                    docs
                ));
                SUCCESS
            },
            _ => {
                // usually `thing;` - a contentless declaration

                let input_type = if var_type.is_some() {
                    // TODO: save `in` expression?
                    require!(self.input_specifier(false)).0
                } else {
                    None
                };

                // Same-line `//!` comment AFTER
                while let Some(comment) = self.enclosing_doc_comment()? {
                    docs.push(comment);
                }

                if *last_part == ident!("var") {
                    self.error("`var;` item has no effect")
                        .with_severity(Severity::Warning)
                        .register(self.context);
                } else if let Some(mut var_type) = var_type.take() {
                    if VarTypeFlags::from_ident(last_part).is_some() {
                        self.error(format!("`var/{last_part};` item has no effect"))
                            .with_severity(Severity::Warning)
                            .register(self.context);
                    } else {
                        var_type.suffix(&var_suffix);
                        var_type.input_type = input_type;
                        let node = self.tree.get_path(current).to_owned();
                        self.annotate(entry_start, || {
                            Annotation::Variable(reconstruct_path(
                                &node,
                                proc_builder,
                                Some(&var_type),
                                last_part,
                            ))
                        });
                        // Use the declaration's start, because parsing may have advanced into
                        // the next file.
                        self.duplicate_var(current, last_part, entry_start);
                        self.tree.declare_var(
                            current,
                            last_part,
                            entry_start,
                            docs,
                            var_type.build(),
                            var_decl.map(VarDeclContext::finish).unwrap_or_default(),
                            var_suffix.into_initializer(),
                        );
                    }
                } else if ProcDeclKind::from_name(last_part).is_some() {
                    self.error("`proc;` item has no effect")
                        .with_severity(Severity::Warning)
                        .register(self.context);
                } else if proc_builder.is_some() {
                    self.error("child of `proc/` without body")
                        .register(self.context);
                } else {
                    handle_relative_type_error!();
                    let len = self
                        .tree
                        .get_path(current)
                        .chars()
                        .filter(|&c| c == '/')
                        .count()
                        + path_len;
                    current = self
                        .tree
                        .subtype_or_add(entry_start, current, last_part, len);
                    self.tree.extend_docs(current, docs);
                }

                SUCCESS
            },
        }
    }

    // ------------------------------------------------------------------------
    // Object tree - Vars

    // ------------------------------------------------------------------------
    // Object tree - Procs

    fn try_read_operator_name(&mut self) -> Result<Option<Ident>, DMError> {
        if self.exact(Token![%])?.is_some() {
            Ok(Some(ident!("operator%")))
        } else if self.exact(Token![%=])?.is_some() {
            Ok(Some(ident!("operator%=")))
        } else if self.exact(Token![%%])?.is_some() {
            Ok(Some(ident!("operator%%")))
        } else if self.exact(Token![%%=])?.is_some() {
            Ok(Some(ident!("operator%%=")))
        } else if self.exact(Token![&])?.is_some() {
            Ok(Some(ident!("operator&")))
        } else if self.exact(Token![&=])?.is_some() {
            Ok(Some(ident!("operator&=")))
        } else if self.exact(Token![*])?.is_some() {
            Ok(Some(ident!("operator*")))
        } else if self.exact(Token![**])?.is_some() {
            Ok(Some(ident!("operator**")))
        } else if self.exact(Token![*=])?.is_some() {
            Ok(Some(ident!("operator*=")))
        } else if self.exact(Token![/])?.is_some() {
            // Here for completeness, but REALLY handled in tree_path().
            Ok(Some(ident!("operator/")))
        } else if self.exact(Token![/=])?.is_some() {
            Ok(Some(ident!("operator/=")))
        } else if self.exact(Token![+])?.is_some() {
            Ok(Some(ident!("operator+")))
        } else if self.exact(Token![++])?.is_some() {
            Ok(Some(ident!("operator++")))
        } else if self.exact(Token![+=])?.is_some() {
            Ok(Some(ident!("operator+=")))
        } else if self.exact(Token![-])?.is_some() {
            Ok(Some(ident!("operator-")))
        } else if self.exact(Token![--])?.is_some() {
            Ok(Some(ident!("operator--")))
        } else if self.exact(Token![-=])?.is_some() {
            Ok(Some(ident!("operator-=")))
        } else if self.exact(Token![<])?.is_some() {
            Ok(Some(ident!("operator<")))
        } else if self.exact(Token![<<])?.is_some() {
            Ok(Some(ident!("operator<<")))
        } else if self.exact(Token![<<=])?.is_some() {
            Ok(Some(ident!("operator<<=")))
        } else if self.exact(Token![<=])?.is_some() {
            Ok(Some(ident!("operator<=")))
        } else if self.exact(Token![<=>])?.is_some() {
            Ok(Some(ident!("operator<=>")))
        } else if self.exact(Token![>])?.is_some() {
            Ok(Some(ident!("operator>")))
        } else if self.exact(Token![>=])?.is_some() {
            Ok(Some(ident!("operator>=")))
        } else if self.exact(Token![>>])?.is_some() {
            Ok(Some(ident!("operator>>")))
        } else if self.exact(Token![>>=])?.is_some() {
            Ok(Some(ident!("operator>>=")))
        } else if self.exact(Token![^])?.is_some() {
            Ok(Some(ident!("operator^")))
        } else if self.exact(Token![^=])?.is_some() {
            Ok(Some(ident!("operator^=")))
        } else if self.exact(Token![|])?.is_some() {
            Ok(Some(ident!("operator|")))
        } else if self.exact(Token![|=])?.is_some() {
            Ok(Some(ident!("operator|=")))
        } else if self.exact(Token![~])?.is_some() {
            Ok(Some(ident!("operator~")))
        } else if self.exact(Token![~=])?.is_some() {
            Ok(Some(ident!("operator~=")))
        } else if self.exact(Token![~!])?.is_some() {
            Ok(Some(ident!("operator~!")))
        } else if self.exact(Token![:=])?.is_some() {
            Ok(Some(ident!("operator:=")))
        } else if self.exact(Token!['['])?.is_some() {
            require!(self.exact(Token![']']));
            if self.exact(Token![=])?.is_some() {
                Ok(Some(ident!("operator[]=")))
            } else {
                Ok(Some(ident!("operator[]")))
            }
        } else if self.exact(Token::empty_string())?.is_some() {
            Ok(Some(ident!("operator\"\"")))
        } else {
            Ok(None)
        }
    }

    fn proc_params_and_body(
        &mut self,
        current: TypeIndex,
        proc_builder: Option<ProcDeclBuilder>,
        name: &Ident,
        entry_start: Location,
        absolute: bool,
        mut docs: DocCollection,
    ) -> Status<()> {
        leading!(self.exact(Token!['(']));

        let location = self.location;
        let parameters =
            require!(self.separated(Token![,], Token![')'], None, Parser::proc_parameter));
        let return_type = self.return_type(proc_builder)?.unwrap_or_default();

        // split off a subparser so we can keep parsing the objtree
        // even when the proc body doesn't parse
        let mut body_tt = Vec::new();
        let body_start = self.updated_location();

        // Accept `//!` comments right after the `)` of the proc.
        while let Some(comment) = self.enclosing_doc_comment()? {
            docs.push(comment);
        }

        // The indentation token's next source location locates the body (see
        // `body_first_line`).
        let next_source = self.peek_n(0).next_source;
        if let Some(()) = self.statement_terminator()? {
            // proc has no body and just ends with `;`
            body_tt.push(LocatedToken::new(self.location, Token![;]));
        } else if let Some(()) = self.exact(Token!['{'])? {
            // proc has a body starting with `{`
            body_tt.push(LocatedToken {
                next_source,
                ..LocatedToken::new(self.location, Token!['{'])
            });

            // enclosing doc comments `//!` can appear after the `{`
            while let Some(comment) = self.enclosing_doc_comment()? {
                docs.push(comment);
            }

            // read the rest of the line
            while self.exact(Token!['}'])?.is_none() {
                require!(self.read_any_tt(&mut body_tt));
            }
            body_tt.push(LocatedToken::new(self.location, Token!['}']));
        } else {
            // proc has a same-line body, read until statement terminator
            while self.statement_terminator()?.is_none() {
                require!(self.read_any_tt(&mut body_tt));
            }
            body_tt.push(LocatedToken::new(self.location, Token![;]));
        }
        let first_line = self.body_first_line(&body_tt, body_start);
        let mut next_lines = Vec::new();
        let mut end_lines = Vec::new();
        let mut operator_lines = Vec::new();

        let code = if self.procs {
            let result = {
                let after_body = self.next_source_token();
                let mut subparser: Parser<'ctx, '_, '_> = Parser::new(self.context, body_tt);
                if let Some(a) = self.annotations.as_mut() {
                    subparser.annotations = Some(*a);
                }
                subparser.after_body = after_body;
                subparser.in_body = true;
                subparser.named_root_types = self.tree.named_root_types();
                let block = subparser.block();
                subparser.report_empty_parens();
                next_lines = std::mem::take(&mut subparser.next_lines);
                end_lines = std::mem::take(&mut subparser.end_lines);
                operator_lines = std::mem::take(&mut subparser.operator_lines);
                subparser.require(block)
            };
            self.context.count_proc_body(result.is_ok());
            match result {
                Err(err) => {
                    self.context.register_error(err);
                    None
                },
                Ok(code) => Some(code),
            }
        } else {
            None
        };

        match self.tree.register_proc(
            self.context,
            location,
            current,
            name,
            proc_builder,
            parameters,
            return_type,
            code,
            Some(body_start..self.location),
        ) {
            Ok((idx, proc)) => {
                proc.docs.extend(docs);
                proc.first_line = first_line;
                next_lines.sort_unstable();
                proc.next_lines = next_lines.into();
                end_lines.sort_unstable();
                proc.end_lines = end_lines.into();
                operator_lines.sort_unstable();
                proc.operator_lines = operator_lines.into();
                // manually performed for borrowck reasons
                if let Some(dest) = self.annotations.as_mut() {
                    let new_stack =
                        reconstruct_path(self.tree.get_path(current), proc_builder, None, name);
                    dest.insert(
                        entry_start..body_start,
                        Annotation::ProcHeader(new_stack.to_vec(), idx),
                    );
                    dest.insert(
                        body_start..self.location,
                        Annotation::ProcBody(new_stack.to_vec(), idx),
                    );
                }
                if !absolute
                    && self
                        .context
                        .config()
                        .code_standards
                        .disallow_relative_proc_definitions
                {
                    DMError::new(location, "relatively pathed proc defined here")
                        .with_severity(Severity::Warning)
                        .register(self.context);
                }
            },
            Err(e) => self.context.register_error(e),
        };

        SUCCESS
    }

    fn proc_parameter(&mut self) -> Status<Parameter> {
        if let Some(()) = self.exact(Token![...])? {
            return success(Parameter {
                var_type: Default::default(),
                name: ident!("..."),
                default: None,
                in_list: None,
                location: self.location,
                absolute: false,
            });
        }

        // `name` or `obj/name` or `var/obj/name` or ...
        let leading_loc = self.updated_location();
        let (absolute, mut path) = leading!(self.tree_path(true));
        let name = match path.pop() {
            Some(name) => name,
            None => {
                self.parse_error().register(self.context);
                crate::ast::Ident::default()
            },
        };
        if path.first().is_some_and(|i| *i == ident!("var")) {
            path.remove(0);
            DMError::new(leading_loc, "`var/` is unnecessary here")
                .with_severity(Severity::Hint)
                .with_errortype("var_in_proc_parameter")
                .register(self.context);
        }
        let mut var_type: VarTypeBuilder = path.into_iter().collect();
        if var_type.flags.is_static() {
            DMError::new(leading_loc, "`static/` has no effect here")
                .with_severity(Severity::Warning)
                .with_errortype("static_in_proc_parameter")
                .register(self.context);
        }
        let location = self.location;
        // In parameters, the expression within the annotation is ignored.
        var_type.suffix(&require!(self.var_suffix()));
        // = <expr>
        let default = if let Some(()) = self.exact(Token![=])? {
            Some(require!(self.expression()))
        } else {
            None
        };
        let (input_type, in_list) = require!(self.input_specifier(false));
        var_type.input_type = input_type;

        // Allow a trailing `;` since BYOND accepts it, but this is dumb
        if let Some(()) = self.exact(Token![;])? {
            DMError::new(self.updated_location(), "extraneous `;` in proc parameter")
                .with_severity(Severity::Warning)
                .with_errortype("semicolon_in_proc_parameter")
                .register(self.context);
        }

        success(Parameter {
            var_type: var_type.build(),
            name,
            default,
            in_list,
            location,
            absolute,
        })
    }

    // ------------------------------------------------------------------------
    // Statements

    /// Parse list size declarations.
    fn var_suffix(&mut self) -> Status<VarSuffix> {
        let mut list = Vec::new();
        while let Some(()) = self.exact(Token!['['])? {
            list.push(self.expression()?);
            require!(self.exact(Token![']']));
        }
        success(VarSuffix { list })
    }

    /// Parse an optional 'as' input_type and 'in' expression pair.
    fn input_specifier(
        &mut self,
        in_ternary: bool,
    ) -> Status<(Option<InputType>, Option<Expression>)> {
        // as obj|turf
        let input_type = if let Some(()) = self.exact_ident(ident!("as"))? {
            Some(require!(self.input_type()))
        } else {
            None
        };
        // `in view(7)` or `in list("a", "b")` or ...
        let in_list;
        if let Some(()) = self.exact(Token![in])? {
            let strength = self.in_list_strength();
            in_list = Some(require!(self.expression_ex(strength, in_ternary)));
            // in case it is out of order
            if let Some(()) = self.exact_ident(ident!("as"))? {
                self.error("`as` clause should precede `in` clause, and is being ignored")
                    .with_errortype("in_precedes_as")
                    .with_severity(Severity::Warning)
                    .register(self.context);
                let _ = require!(self.input_type());
            }
        } else {
            in_list = None;
        }
        success((input_type, in_list))
    }

    /// Parse an optional as return type signifier (for procs)
    fn return_type(&mut self, proc_builder: Option<ProcDeclBuilder>) -> Status<ProcReturnType> {
        if self.exact_ident(ident!("as"))?.is_none() {
            return try_another();
        }

        if proc_builder.is_none() {
            self.error("cannot specify a return type for a proc override")
                .register(self.context);
        }

        // Alternative one: a traditional input type as usually follows `as`.
        if let Some(input_type) = self.input_type()? {
            return success(ProcReturnType::InputType(input_type));
        }

        // Option two: a typepath.
        require!(self.exact(Token![/]));
        let mut path_vec = vec![require!(self.ident())];
        while let Some(()) = self.exact(Token![/])? {
            path_vec.push(require!(self.ident()));
        }

        success(ProcReturnType::TypePath(path_vec.into_iter().collect()))
    }

    /// Parse a verb input type. Used by proc params and the input() form.
    fn input_type(&mut self) -> Status<InputType> {
        // Not supporting `as((mob|obj)|turf)` constructs right now.
        if self.exact(Token!['('])?.is_some() {
            require!(self.exact(Token![')']));
            return success(InputType::empty());
        }

        let ident = leading!(self.ident());
        let mut as_what = match InputType::from_str(&ident) {
            Ok(what) => what,
            Err(()) => {
                self.context
                    .register_error(self.error(format!("bad input type: `{ident}`")));
                InputType::empty()
            },
        };
        while let Some(()) = self.exact(Token![|])? {
            let ident = require!(self.ident());
            match InputType::from_str(&ident) {
                Ok(what) => as_what |= what,
                Err(()) => {
                    self.context
                        .register_error(self.error(format!("bad input type: `{ident}`")));
                },
            }
        }
        success(as_what)
    }

    /// Returns the first debug line of a proc body, including empty macro
    /// expansions.
    ///
    /// An empty body uses the next non-empty line after it.
    fn body_first_line(&mut self, body: &[LocatedToken], header_end: Location) -> Option<u32> {
        // Only synthetic indentation tokens record a next source location.
        let made_up = |t: &LocatedToken| t.next_source.is_some();
        let (first, empty) = match body {
            // A braced body starts at the opening brace.
            [open, ..] if open.token == Token!['{'] && !made_up(open) => (open.start, false),
            // An indented body starts at its first source token.
            [open, rest @ ..] if open.token == Token!['{'] => {
                match rest.iter().find(|t| !made_up(t)) {
                    Some(t) if t.token != Token!['}'] => (t.start, false),
                    _ => (header_end, true),
                }
            },
            [only] if only.token == Token![;] => (header_end, true),
            // An inline body starts on the header's line.
            [first, ..] => (first.start, false),
            [] => return None,
        };
        // An empty body uses the next non-empty line.
        let first = if empty {
            self.next_source_token()?
        } else {
            first
        };
        if first.file != header_end.file || (empty && first.line <= header_end.line) {
            return None;
        }
        let first = self
            .context
            .first_macro_start(header_end..first)
            .unwrap_or(first);
        Some(first.line)
    }

    /// Returns the next source location, using the recorded location for a
    /// synthetic indentation token.
    fn next_source_token(&mut self) -> Option<Location> {
        let next = self.peek_n(0);
        match next.token {
            Token::Eof => None,
            _ => Some(next.next_source.unwrap_or(next.start)),
        }
    }

    /// Records the next non-empty line after a statement, including
    /// directives and empty macro expansions.
    fn note_next_line(&mut self, at: Location) {
        if !self.in_body {
            return;
        }
        // Start after the statement's last token, including a consumed `;`.
        let from = self.last_taken;
        // Skip the body's closing tokens to find the next source location.
        let mut k = 0;
        let to = loop {
            let next = self.peek_n(k);
            match next.token {
                Token::Eof => match self.after_body {
                    Some(after_body) => break after_body,
                    None => return,
                },
                Token![;] | Token!['}'] if next.next_source.is_none() => k += 1,
                _ => break next.next_source.unwrap_or(next.start),
            }
        };
        if to.file != from.file || to < from {
            return;
        }
        let to = [
            self.context.first_macro_start(from..to),
            self.context.first_directive(from..to),
        ]
        .into_iter()
        .flatten()
        .fold(to, Location::min);
        self.next_lines.push((at, to.line));
    }

    /// Records a multiline construct's end at the last token consumed.
    fn note_end(&mut self, start: Location) {
        if self.in_body && self.last_taken_line > self.context.debug_line(start) {
            self.end_lines.push((start, self.last_taken_line));
        }
    }

    /// Records the operator's line against the following operand's location
    /// when they span a newline.
    fn note_operator(&mut self) {
        if !self.in_body {
            return;
        }
        let operator = self.context.debug_line(self.last_taken);
        let next = self.updated_location();
        if self.context.debug_line(next) != operator {
            self.operator_lines.push((next, operator));
        }
    }

    fn block(&mut self) -> Status<Block> {
        let mut vars = Vec::new();
        let result = if let Some(()) = self.exact(Token!['{'])? {
            let mut statements = Vec::new();
            loop {
                if let Some(()) = self.exact(Token!['}'])? {
                    break;
                } else if let Some(()) = self.exact(Token![;])? {
                    continue;
                } else {
                    let statement = require!(self.statement(&mut vars));
                    self.note_next_line(statement.location);
                    statements.push(statement);
                }
            }
            statements
        } else if let Some(()) = self.statement_terminator()? {
            // empty blocks: proc/foo();
            Vec::new()
        } else {
            // and one-line blocks: if(1) neat();
            let statement = require!(self.statement(&mut vars));
            self.note_next_line(statement.location);
            vec![statement]
        };
        for (loc, var_type, name) in vars {
            self.annotate(loc, || Annotation::LocalVarScope(var_type, name));
        }
        success(result.into_boxed_slice())
    }

    fn statement(
        &mut self,
        vars: &mut Vec<(Location, VarType, Ident)>,
    ) -> Status<Spanned<Statement>> {
        let start = self.location();
        let spanned = |v| success(Spanned::new(start, v));

        // BLOCK STATEMENTS
        if let Some(()) = self.exact_ident(ident!("if"))? {
            // statement :: 'if' '(' expression ')' block ('else' 'if' '(' expression ')' block)* ('else' block)?
            require!(self.exact(Token!['(']));
            let expr = Spanned::new(self.location(), require!(self.expression()));
            require!(self.exact(Token![')']));
            self.note_end(expr.location);
            let block = require!(self.block());
            let mut arms = vec![(expr, block)];

            let mut else_arm = None;
            self.skip_phantom_semicolons()?;
            while let Some(()) = self.exact_ident(ident!("else"))? {
                if let Some(()) = self.exact_ident(ident!("if"))? {
                    require!(self.exact(Token!['(']));
                    let expr = Spanned::new(self.location(), require!(self.expression()));
                    require!(self.exact(Token![')']));
                    self.note_end(expr.location);
                    let block = require!(self.block());
                    arms.push((expr, block));
                } else {
                    else_arm = Some(require!(self.block()));
                    break;
                }
                self.skip_phantom_semicolons()?;
            }

            spanned(Statement::If { arms, else_arm })
        } else if let Some(()) = self.exact_ident(ident!("while"))? {
            // statement :: 'while' '(' expression ')' block
            require!(self.exact(Token!['(']));
            let condition = Spanned::new(self.location, require!(self.expression()));
            require!(self.exact(Token![')']));
            self.note_end(condition.location);
            let block = require!(self.block());
            spanned(Statement::While {
                condition: Box::new(condition),
                block,
            })
        } else if let Some(()) = self.exact_ident(ident!("do"))? {
            // statement :: 'do' block 'while' '(' expression ')' ';'
            let block = require!(self.block());
            self.skip_phantom_semicolons()?;
            require!(self.exact_ident(ident!("while")));
            require!(self.exact(Token!['(']));
            let condition = Spanned::new(self.location(), require!(self.expression()));
            require!(self.exact(Token![')']));
            require!(self.statement_terminator());
            spanned(Statement::DoWhile {
                block,
                condition: Box::new(condition),
            })
        } else if let Some(()) = self.exact_ident(ident!("for"))? {
            // for ()
            // for (Var [as Type] [in List]) Statement
            // for (Init, Test, Inc) Statement
            // for (Var in Low to High)
            // for (Var = Low to High)
            require!(self.exact(Token!['(']));
            let init = self.simple_statement(true, vars)?;

            // We do this here otherwise it's consumed after the comma (for key-value loops with typed keys)
            let key_input_type = if let Some(()) = self.exact_ident(ident!("as"))? {
                Some(require!(self.input_type()))
            } else {
                None
            };

            // three-pronged loop form ("for loop")
            if let Some(()) = self.semicolon()? {
                // DreamMaker accepts both `for(init; test; inc)` and
                // `for(init; test, inc)`.
                let first_empty = init.is_none();
                let mut init = init;
                let mut test = self.expression()?;
                let mut second_separator = true;
                let mut inc = match self.semicolon()? {
                    Some(()) => self.simple_statement(false, vars)?,
                    None => match self.comma()? {
                        Some(()) => self.simple_statement(false, vars)?,
                        None => {
                            second_separator = false;
                            None
                        },
                    },
                };
                // DreamMaker treats `for (a; )` as `for (a)`. Two semicolons are
                // required for an unconditional loop. Keep the loop as written after
                // reporting the error so the rest of the proc is still parsed.
                if !first_empty && test.is_none() && !second_separator {
                    self.error("ambiguous `for (x; )`: DreamMaker treats it as `for (x)` (use `for (x; ; )` for an unconditional loop)")
                        .register(self.context);
                }
                // DreamMaker drops an empty initial clause before a semicolon:
                // `for (; a; b)` becomes `for (a; b)`, initializing with `a` and
                // testing `b`. With commas, `for (, a, b)` keeps the empty clause.
                if first_empty {
                    match (test.take(), inc.take()) {
                        (Some(first), Some(Statement::Expr(second))) => {
                            self.error("`for (; a; b)` runs `a` once and loops while `b` is true: DreamMaker drops the empty first clause")
                                .with_severity(Severity::Warning)
                                .with_errortype("for_empty_init")
                                .register(self.context);
                            init = Some(Statement::Expr(first));
                            test = Some(second);
                            inc = match self.comma()? {
                                Some(()) => self.simple_statement(false, vars)?,
                                None => match self.semicolon()? {
                                    Some(()) => self.simple_statement(false, vars)?,
                                    None => None,
                                },
                            };
                        },
                        (first, second) => {
                            // DreamMaker drops the empty first clause, so `for (; a; )` and
                            // `for (;; a)` become `for (a)`: world iteration for a var, or no
                            // code (not even the body) for other expressions.
                            let message = match (&first, &second) {
                                (None, None) => None,
                                (Some(_), None) => Some(
                                    "ambiguous `for (; x; )`: DreamMaker treats it as `for (x)` (use `while (x)` for a conditional loop)",
                                ),
                                (None, Some(_)) => Some(
                                    "ambiguous `for (;; x)`: DreamMaker treats it as `for (x)` (move `x` to the end of the loop body)",
                                ),
                                (Some(_), Some(_)) => Some(
                                    "invalid `for (; a; b)`: DreamMaker treats `b` as the condition",
                                ),
                            };
                            if let Some(message) = message {
                                self.error(message).register(self.context);
                            }
                            test = first;
                            inc = second;
                        },
                    }
                }
                require!(self.exact(Token![')']));
                spanned(Statement::ForLoop {
                    init: init.map(Box::new),
                    test: test.map(Box::new),
                    inc: inc.map(Box::new),
                    block: require!(self.block()),
                })
            // ... copypasted but with commas
            } else if let Some(()) = self.comma()? {
                // for(init, test [, inc])
                let test = self.expression()?;
                // DreamMaker also accepts `for(init, test; inc)`.
                let inc = match self.comma()? {
                    Some(()) => self.simple_statement(false, vars)?,
                    None => match self.semicolon()? {
                        Some(()) => self.simple_statement(false, vars)?,
                        None => None,
                    },
                };
                // Increment exists
                if inc.is_some() {
                    require!(self.exact(Token![')']));
                    spanned(Statement::ForLoop {
                        init: init.map(Box::new),
                        test: test.map(Box::new),
                        inc: inc.map(Box::new),
                        block: require!(self.block()),
                    })
                } else {
                    // for (..., ... in ...)
                    match test {
                        // This should necessarily be caught because the expression is going be
                        //for(k, [v in x]) and [v in x] will be passed as BinaryOp::In
                        // This is a bit ugly but it workss
                        Some(Expression::BinaryOp {
                            op: BinaryOp::In,
                            lhs,
                            rhs,
                        }) => {
                            // Just... throws an error and pulls some type info if it's there
                            let (var_type, key) = match init {
                                Some(Statement::Var(var_statement)) => match var_statement.value {
                                    None => {
                                        let key = self.declared_loop_variable(
                                            var_statement.name,
                                            var_statement.list_sizes,
                                        );
                                        (Some(var_statement.var_type), key)
                                    },
                                    _ => return Err(self.error("cannot assign a value to key in a for(key, value) statement")),
                                },
                                Some(Statement::Expr(expr)) => match self.loop_variable(expr) {
                                    Some(key) => (None, key),
                                    _ => return Err(self.error("for-list must start with variable")),
                                },
                                _ => return Err(self.error("for-list must start with variable")),
                            };
                            // Value is the lhs of for(k, [v in x])
                            let Some(value) = self.loop_variable(*lhs) else {
                                return Err(self.error(
                                    "value must be a variable in a for (key, value) statement",
                                ));
                            };
                            // TODO : check if `x` is an ident/a "list()" or "alist()" statement ?
                            require!(self.exact(Token![')']));
                            // Returns a for(k,v)
                            spanned(Statement::ForKeyValue(Box::new(ForKeyValueStatement {
                                var_type,
                                key,
                                key_input_type,
                                value,
                                in_list: Some(*rhs), // We'll assume the rhs of [v in x] is a list. Any other case, DM will catch anyway.
                                block: require!(self.block()),
                            })))
                        },
                        // We will just assume everything else for(k, [...]) is a two-pronged for loop
                        // for (init, test) {...}
                        _ => {
                            require!(self.exact(Token![')']));
                            spanned(Statement::ForLoop {
                                init: init.map(Box::new),
                                test: test.map(Box::new),
                                inc: inc.map(Box::new),
                                block: require!(self.block()),
                            })
                        },
                    }
                }
            } else if let Some(init) = init {
                // in-list form ("for list")
                let (var_type, var) = match init {
                    // this is a really terrible way to do this
                    Statement::Var(vs) => match vs.value {
                        None => (
                            Some(vs.var_type),
                            self.declared_loop_variable(vs.name, vs.list_sizes),
                        ),
                        Some(value) => {
                            let var = self.declared_loop_variable(vs.name, vs.list_sizes);
                            // for(var/a = 1 to
                            if self.exact_ident(ident!("to"))?.is_none() {
                                let lhs = match var {
                                    ForListVar::Name(name) => Expression::from(Term::Ident(name)),
                                    ForListVar::Place(place) => place,
                                };
                                let assigned = Expression::AssignOp {
                                    op: AssignOp::Assign,
                                    lhs: Box::new(lhs),
                                    rhs: Box::new(value),
                                };
                                return spanned(require!(self.for_expression(
                                    Some(vs.var_type),
                                    assigned,
                                    key_input_type
                                )));
                            }
                            let rhs = require!(self.expression());
                            return spanned(require!(self.for_range(
                                RangeKeyword::Assign,
                                Some(vs.var_type),
                                var,
                                None,
                                value,
                                rhs
                            )));
                        },
                    },
                    Statement::Expr(Expression::AssignOp {
                        op: AssignOp::Assign,
                        lhs,
                        rhs,
                    }) => {
                        // for(a = 1 to
                        if self.exact_ident(ident!("to"))?.is_none() {
                            let assigned = Expression::AssignOp {
                                op: AssignOp::Assign,
                                lhs,
                                rhs,
                            };
                            return spanned(require!(self.for_expression(
                                None,
                                assigned,
                                key_input_type
                            )));
                        }
                        let Some(var) = self.loop_variable(*lhs) else {
                            return Err(self.error("for-list must start with variable"));
                        };
                        let to_rhs = require!(self.expression());
                        return spanned(require!(self.for_range(
                            RangeKeyword::Assign,
                            None,
                            var,
                            None,
                            *rhs,
                            to_rhs
                        )));
                    },
                    Statement::Expr(Expression::BinaryOp {
                        op: BinaryOp::In,
                        lhs,
                        rhs,
                    }) => {
                        let Some(var) = self.loop_variable(*lhs) else {
                            return Err(self.error("for-list must start with variable"));
                        };
                        match *rhs {
                            Expression::BinaryOp {
                                op: BinaryOp::To,
                                lhs,
                                rhs,
                            } => {
                                return spanned(require!(self.for_range(
                                    RangeKeyword::In,
                                    None,
                                    var,
                                    None,
                                    *lhs,
                                    *rhs
                                )));
                            },
                            rhs => {
                                // I love code duplication, don't you?
                                require!(self.exact(Token![')']));
                                return spanned(Statement::ForList(Box::new(ForListStatement {
                                    var_type: None,
                                    var,
                                    input_type: None,
                                    in_list: Some(rhs),
                                    block: require!(self.block()),
                                })));
                            },
                        }
                    },
                    // DreamMaker assigns each item to any place, such as `a.b` or `a::b`.
                    Statement::Expr(expr @ Expression::Base { .. }) => {
                        match self.loop_variable(expr) {
                            Some(var) => (None, var),
                            None => return Err(self.error("for-list must start with variable")),
                        }
                    },
                    Statement::Expr(expr) => {
                        return spanned(require!(self.for_expression(None, expr, key_input_type)));
                    },
                    _ => return Err(self.error("for-list must start with variable")),
                };

                if key_input_type.is_none()
                    && matches!(self.peek(), Token::Ident(i, _) if *i == ident!("to"))
                {
                    // for(a to b)
                    let lhs = match var {
                        ForListVar::Name(name) => Expression::from(Term::Ident(name)),
                        ForListVar::Place(place) => place,
                    };
                    return spanned(require!(self.for_expression(var_type, lhs, None)));
                }

                let input_type = if let Some(()) = self.exact_ident(ident!("as"))? {
                    // for(var/a as obj
                    Some(require!(self.input_type()))
                } else {
                    // The type clause was already parsed as a potential key type.
                    key_input_type
                };

                let in_list = if let Some(()) = self.exact(Token![in])? {
                    let value = require!(self.expression());
                    if let Some(()) = self.exact_ident(ident!("to"))? {
                        let rhs = require!(self.expression());
                        return spanned(require!(self.for_range(
                            RangeKeyword::In,
                            var_type,
                            var,
                            input_type,
                            value,
                            rhs
                        )));
                    }
                    Some(value)
                } else {
                    None
                };

                require!(self.exact(Token![')']));
                spanned(Statement::ForList(Box::new(ForListStatement {
                    var_type,
                    var,
                    input_type,
                    in_list,
                    block: require!(self.block()),
                })))
            } else {
                require!(self.exact(Token![')']));
                spanned(Statement::ForInfinite {
                    block: require!(self.block()),
                })
            }
        } else if let Some(()) = self.exact_ident(ident!("spawn"))? {
            let expr;
            if let Some(()) = self.exact(Token!['('])? {
                expr = self.expression()?;
                require!(self.exact(Token![')']));
            } else {
                expr = None;
            }
            spanned(Statement::Spawn {
                delay: expr,
                block: require!(self.block()),
            })
        } else if let Some(()) = self.exact_ident(ident!("switch"))? {
            require!(self.exact(Token!['(']));
            let expr = require!(self.expression());
            require!(self.exact(Token![')']));
            // DreamMaker accepts a switch with no body as an empty switch.
            let empty = match self.peek() {
                Token![;] => {
                    self.take();
                    true
                },
                Token!['}'] => true,
                _ => false,
            };
            if empty {
                return spanned(Statement::Switch {
                    input: Box::new(expr),
                    cases: Default::default(),
                    default: None,
                });
            }
            require!(self.exact(Token!['{']));
            let mut cases = Vec::new();
            let default = loop {
                if let Some(()) = self.exact_ident(ident!("if"))? {
                    require!(self.exact(Token!['(']));
                    let what = require!(self.separated(Token![,], Token![')'], None, Parser::case));
                    if what.is_empty() {
                        self.context
                            .register_error(self.error("switch case cannot be empty"));
                    }
                    let block = require!(self.block());
                    cases.push((Spanned::new(self.location(), what), block));
                } else if let Some(()) = self.exact_ident(ident!("else"))? {
                    break Some(require!(self.block()));
                } else if let Some(()) = self.exact(Token![;])? {
                    // Tolerate stray semicolons here because inert doc
                    // comments might synthesize them.
                } else {
                    break None;
                }
            };
            require!(self.exact(Token!['}']));
            spanned(Statement::Switch {
                input: Box::new(expr),
                cases: cases.into_boxed_slice(),
                default,
            })
        } else if let Some(()) = self.exact_ident(ident!("try"))? {
            let try_block = require!(self.block());
            self.skip_phantom_semicolons()?;
            require!(self.exact_ident(ident!("catch")));
            let catch_params = if let Some(()) = self.exact(Token!['('])? {
                require!(self.catch_parameters())
            } else {
                Vec::new()
            };
            let catch_block = require!(self.block());
            spanned(Statement::TryCatch {
                try_block,
                catch_params: catch_params.into_boxed_slice(),
                catch_block,
            })
        // SINGLE-LINE STATEMENTS
        } else if let Some(()) = self.exact_ident(ident!("set"))? {
            let name = require!(self.ident());
            let mode = if let Some(()) = self.exact(Token![=])? {
                SettingMode::Assign
            } else if let Some(()) = self.exact(Token![in])? {
                SettingMode::In
            } else {
                return Err(self.parse_error());
            };
            let value = require!(self.expression());
            require!(self.statement_terminator());
            spanned(Statement::Setting { name, mode, value })
        } else if let Some(()) = self.exact_ident(ident!("break"))? {
            let label = self.ident()?;
            require!(self.statement_terminator());
            spanned(Statement::Break(label))
        } else if let Some(()) = self.exact_ident(ident!("continue"))? {
            let label = self.ident()?;
            require!(self.statement_terminator());
            spanned(Statement::Continue(label))
        } else if let Some(()) = self.exact_ident(ident!("del"))? {
            let expr = require!(self.expression());
            require!(self.statement_terminator());
            spanned(Statement::Del(expr))
        } else if matches!(self.peek(), Token::Ident(i, _) if *i == ident!("var"))
            && self.var_block_ahead(1)
        {
            // statement :: 'var' ('/' ident)* block
            self.take();
            let mut prefix = Vec::new();
            while let Some(()) = self.exact(Token![/])? {
                if let Token::Ident(..) = self.peek() {
                    prefix.push(require!(self.ident()));
                }
            }
            let mut var_stmts = Vec::new();
            require!(self.var_block(prefix, vars, &mut var_stmts));
            spanned(Statement::Vars(var_stmts))
        } else {
            let result = leading!(self.simple_statement(false, vars));

            // check for a label `ident:`
            if let Statement::Expr(ref expr) = result
                && let Some(Term::Ident(name)) = expr.as_term()
                && let Some(()) = self.exact(Token![:])?
            {
                // it's a label! check for a block
                return spanned(Statement::Label {
                    name: name.to_owned(),
                    block: require!(self.block()),
                });
            }

            require!(self.statement_terminator());
            spanned(result)
        }
    }

    fn statement_terminator(&mut self) -> Status<()> {
        self.expected("`;`");
        match self.peek() {
            Token![;] => {
                self.take();
                SUCCESS
            },
            // Handle if(1){a=1;b=2} without a trailing semicolon
            Token!['}'] => SUCCESS,
            Token!['{'] => {
                self.possible_indentation_error = true;
                try_another()
            },
            _ => try_another(),
        }
    }

    fn skip_phantom_semicolons(&mut self) -> Result<(), DMError> {
        // Indent processor inserts these semicolons which should be ignored:
        //   if(cond){block}  ;
        //   else if(cond){block}  ;
        //   else {block}  ;
        // In other situations, we really want those semicolons:
        //   thing1 = /obj{name="prefab"}  ;
        //   thing2 = "foo"  ;
        // So it's easiest to just ignore them when it makes sense.
        while let Some(()) = self.exact(Token![;])? {}
        Ok(())
    }

    /// Whether the tokens from the `n`th on are a type path that a block of
    /// declarations follows (`/datum/t`, or nothing, then an indented block
    /// or braces), as after `var` in `var/datum/t` and its indented lines.
    fn var_block_ahead(&mut self, mut n: usize) -> bool {
        let start = n;
        loop {
            match self.peek_n(n).token {
                Token!['{'] => return true,
                Token![/] => n += 1,
                Token::Ident(..) if (n - start) % 2 == 1 => n += 1,
                _ => return false,
            }
        }
    }

    /// Reads a block of local declarations under `prefix`, such as the
    /// indented lines after `var/datum/t`, including nested blocks.
    fn var_block(
        &mut self,
        prefix: Vec<Ident>,
        vars: &mut Vec<(Location, VarType, Ident)>,
        out: &mut Vec<VarStatement>,
    ) -> Status<()> {
        require!(self.exact(Token!['{']));
        loop {
            if let Some(()) = self.exact(Token!['}'])? {
                return SUCCESS;
            }
            if let Some(()) = self.exact(Token![;])? {
                continue;
            }
            let type_path_start = self.location();
            let (_, path) = require!(self.tree_path(true));
            let mut path: Vec<Ident> = prefix.iter().cloned().chain(path).collect();
            if let Token!['{'] = self.peek() {
                require!(self.var_block(path, vars, out));
                continue;
            }
            let Some(name) = path.pop() else {
                return Err(self.error("`var` must be followed by a name"));
            };
            out.push(require!(self.local_var(
                type_path_start,
                path,
                name,
                false,
                vars
            )));
        }
    }

    /// Reads the rest of one local declaration after its type path and name:
    /// list sizes, a value, and an ignored `as` clause.
    fn local_var(
        &mut self,
        type_path_start: Location,
        tree_path: Vec<Ident>,
        name: Ident,
        in_for: bool,
        vars: &mut Vec<(Location, VarType, Ident)>,
    ) -> Status<VarStatement> {
        let mut var_type = tree_path.into_iter().collect::<VarTypeBuilder>();
        if var_type.flags.is_tmp() {
            DMError::new(type_path_start, "var/tmp has no effect here")
                .with_severity(Severity::Warning)
                .with_errortype("tmp_no_effect")
                .register(self.context);
        }
        if var_type.flags.is_final() {
            DMError::new(type_path_start, "var/final has no effect here")
                .with_severity(Severity::Warning)
                .with_errortype("final_no_effect")
                .register(self.context);
        }
        if var_type.flags.is_private() {
            DMError::new(
                type_path_start,
                "var/SpacemanDMM_private has no effect here",
            )
            .with_errortype("private_var")
            .with_severity(Severity::Warning)
            .register(self.context);
        }
        if var_type.flags.is_protected() {
            DMError::new(
                type_path_start,
                "var/SpacemanDMM_protected has no effect here",
            )
            .with_errortype("protected_var")
            .with_severity(Severity::Warning)
            .register(self.context);
        }
        let var_suffix = require!(self.var_suffix());
        var_type.suffix(&var_suffix);

        if self.annotations.is_some() {
            vars.push((self.location, var_type.clone().build(), name.clone()));
        }

        if in_for && var_suffix.list.iter().any(Option::is_none) {
            self.error("list sizes in a `for` statement cannot be empty")
                .register(self.context);
        }
        let (value, list_sizes) = if let Some(()) = self.exact(Token![=])? {
            (Some(require!(self.expression())), var_suffix.into_sizes())
        } else if in_for {
            (None, var_suffix.into_sizes())
        } else {
            (var_suffix.into_initializer(), Default::default())
        };
        let (input_types, in_list) = if !in_for {
            require!(self.input_specifier(false))
        } else {
            (None, None)
        };
        if input_types.is_some() || in_list.is_some() {
            self.error("`as` clause has no effect on local variables")
                .with_severity(Severity::Warning)
                .with_errortype("as_local_var")
                .register(self.context);
        }

        success(VarStatement {
            var_type: var_type.build(),
            name,
            value,
            list_sizes,
        })
    }

    // Single-line statements. Can appear in for loops. Followed by a semicolon.
    fn simple_statement(
        &mut self,
        in_for: bool,
        vars: &mut Vec<(Location, VarType, Ident)>,
    ) -> Status<Statement> {
        if let Some(()) = self.exact_ident(ident!("var"))? {
            // statement :: 'var' type_path name ('=' value)
            let mut var_stmts = Vec::new();
            loop {
                let type_path_start = self.location();
                let (_, mut tree_path) = require!(self.tree_path(true));
                let Some(name) = tree_path.pop() else {
                    return Err(self.error("`var` must be followed by a name"));
                };
                var_stmts.push(require!(self.local_var(
                    type_path_start,
                    tree_path,
                    name,
                    in_for,
                    vars
                )));
                if in_for || self.exact(Token![,])?.is_none() {
                    break;
                }
            }
            if var_stmts.len() == 1 {
                success(Statement::Var(Box::new(var_stmts.remove(0))))
            } else {
                success(Statement::Vars(var_stmts))
            }
        } else if let Some(()) = self.exact_ident(ident!("return"))? {
            // statement :: 'return' ';'
            // statement :: 'return' expression ';'
            let expression = self.expression()?;
            if let Some(expression) = &expression {
                self.allow_empty_parens(expression);
            }
            let expression = expression.filter(|e| {
                !matches!(e, Expression::Base { term, follow } if follow.is_empty() && term.elem == Term::Omitted)
            });
            success(Statement::Return(expression))
        } else if let Some(()) = self.exact_ident(ident!("CRASH"))? {
            // statement :: 'CRASH' '(' ')'
            // statement :: 'CRASH' '(' expression ')'
            require!(self.exact(Token!['(']));
            let expression = self.expression()?;
            if let Some(expression) = &expression {
                self.allow_empty_parens(expression);
            }
            require!(self.exact(Token![')']));
            success(Statement::Crash(expression))
        } else if let Some(()) = self.exact_ident(ident!("throw"))? {
            // statement :: 'throw' expression ';'
            let expression = require!(self.expression());
            success(Statement::Throw(expression))
        } else if let Some(()) = self.exact_ident(ident!("goto"))? {
            // statement :: 'goto' ident ';'
            let label_name = require!(self.ident());
            success(Statement::Goto(label_name))
        // EXPRESSION STATEMENTS
        } else {
            // statement :: expression ';'
            let expr = leading!(self.expression());
            success(Statement::Expr(expr))
        }
    }

    /// The loop variable a `var/` in a `for` statement's header declares.
    /// DreamMaker reads `var/L[3]` there as declaring `L` and looping over
    /// the place `L[3]`.
    fn declared_loop_variable(&self, name: Ident, list_sizes: Box<[Expression]>) -> ForListVar {
        if list_sizes.is_empty() {
            return ForListVar::Name(name);
        }
        let follow = list_sizes
            .into_vec()
            .into_iter()
            .map(|size| {
                Spanned::new(
                    self.location,
                    Follow::Index(ListAccessKind::Normal, Box::new(size)),
                )
            })
            .collect();
        ForListVar::Place(Expression::Base {
            term: Box::new(Spanned::new(self.location, Term::Ident(name))),
            follow,
        })
    }

    fn loop_variable(&self, expr: Expression) -> Option<ForListVar> {
        ForListVar::from_expression(expr, |minus, number| {
            self.context.is_negative_literal(minus, number)
        })
    }

    /// A `for (EXPR)` with no list, over an expression that is not a loop
    /// variable, such as `a + 1` or `a = 1`. DreamMaker compiles no code for
    /// it, but still declares a `var/` it starts with.
    fn for_expression(
        &mut self,
        var_type: Option<VarType>,
        expr: Expression,
        input_type: Option<InputType>,
    ) -> Status<Statement> {
        let mut expr = expr;
        if input_type.is_none() && self.exact_ident(ident!("to"))?.is_some() {
            expr = Expression::BinaryOp {
                op: BinaryOp::To,
                lhs: Box::new(expr),
                rhs: Box::new(require!(self.expression())),
            };
        }
        if input_type.is_some() || self.peek() != &Token![')'] {
            return Err(self.error("for-list must start with variable"));
        }
        self.take();
        success(Statement::ForList(Box::new(ForListStatement {
            var_type,
            var: ForListVar::Place(expr),
            input_type: None,
            in_list: None,
            block: require!(self.block()),
        })))
    }

    // for(var/a = 1 to 20
    // for(var/a in 1 to 20
    // This... isn't a boxed local, it's method arguments. Clippy??
    fn for_range(
        &mut self,
        keyword: RangeKeyword,
        var_type: Option<VarType>,
        var: ForListVar,
        input_type: Option<InputType>,
        start: Expression,
        end: Expression,
    ) -> Status<Statement> {
        // step 2
        let step = if let Some(()) = self.exact_ident(ident!("step"))? {
            Some(require!(self.step(keyword)))
        } else {
            None
        };
        // )
        require!(self.exact(Token![')']));
        // {...}
        success(Statement::ForRange(Box::new(ForRangeStatement {
            keyword,
            var_type,
            var,
            input_type,
            start,
            end,
            step,
            block: require!(self.block()),
        })))
    }

    /// A range loop's `step`. DreamMaker reads one term there, not an
    /// expression. In a loop written with `=`, an assignment after it, as
    /// in `step s = 2`, is kept as an assignment expression: DreamMaker then
    /// compiles no code for the loop.
    fn step(&mut self, keyword: RangeKeyword) -> Status<Expression> {
        let step = require!(self.group(false));
        let next = BINARY_OPS
            .iter()
            .find(|op| op.matches(self.peek()))
            .copied();
        if let (
            Some(OpInfo {
                oper: Op::AssignOp(op),
                ..
            }),
            RangeKeyword::Assign,
        ) = (next, keyword)
        {
            self.take();
            let rhs = require!(self.expression());
            return success(Expression::AssignOp {
                op,
                lhs: Box::new(step),
                rhs: Box::new(rhs),
            });
        }
        if next.is_some() || !self.is_single_step_term(&step) {
            return Err(
                self.error("`step` requires a single term (wrap other expressions in parentheses)")
            );
        }
        success(step)
    }

    /// Whether DreamMaker accepts `expr` as a range loop's `step`: a term
    /// with no prefix operator but the `-` of a negative number, not a
    /// global proc call unless a field follows it, and with suffixes (`[i]`,
    /// `.f()`, `++`, `--`) only where its reading of `step` allows them.
    fn is_single_step_term(&self, expr: &Expression) -> bool {
        let Expression::Base { term, follow } = expr else {
            return false;
        };
        let prefix = follow.iter().position(|f| {
            matches!(
                f.elem,
                Follow::Unary(
                    UnaryOp::Neg
                        | UnaryOp::Not
                        | UnaryOp::BitNot
                        | UnaryOp::PreIncr
                        | UnaryOp::PreDecr
                        | UnaryOp::Reference
                        | UnaryOp::Dereference
                )
            )
        });
        if let Some(at) = prefix {
            return at == 0
                && follow.len() == 1
                && matches!(term.elem, Term::Int(_) | Term::Float(_))
                && self
                    .context
                    .is_negative_literal(follow[0].location, term.location);
        }
        if term.elem == Term::Ident(ident!("global"))
            && matches!(follow.first().map(|f| &f.elem), Some(Follow::Call(..)))
        {
            return false;
        }
        let mut chain = match term.elem {
            Term::Ident(_)
            | Term::GlobalIdent(_)
            | Term::Null
            | Term::Int(_)
            | Term::Float(_)
            | Term::String(_)
            | Term::Resource(_) => StepChain::Simple,
            Term::Expr(_)
            | Term::InterpString(..)
            | Term::Prefab(_)
            | Term::SelfCall(_)
            | Term::ParentCall(_)
            | Term::__PROC__
            | Term::__TYPE__ => StepChain::General,
            Term::Call(..) | Term::GlobalCall(..) if !follow.is_empty() => StepChain::AfterSuffix,
            _ => return false,
        };
        for f in follow.iter() {
            let suffix = matches!(
                f.elem,
                Follow::Index(ListAccessKind::Normal, _)
                    | Follow::Call(PropertyAccessKind::Dot | PropertyAccessKind::Colon, ..)
            );
            let increment = matches!(f.elem, Follow::Unary(UnaryOp::PostIncr | UnaryOp::PostDecr));
            let safe = matches!(
                f.elem,
                Follow::Index(ListAccessKind::Safe, _)
                    | Follow::Field(
                        PropertyAccessKind::SafeDot | PropertyAccessKind::SafeColon,
                        _
                    )
                    | Follow::Call(
                        PropertyAccessKind::SafeDot | PropertyAccessKind::SafeColon,
                        ..
                    )
            );
            let plain_field = matches!(
                f.elem,
                Follow::Field(PropertyAccessKind::Dot | PropertyAccessKind::Colon, _)
            );
            let field = matches!(
                f.elem,
                Follow::Field(kind, _) | Follow::Call(kind, ..) if kind != PropertyAccessKind::Scope
            );
            chain = match chain {
                StepChain::General if increment => return false,
                StepChain::General => StepChain::General,
                StepChain::AfterIncrement => return false,
                StepChain::AfterSuffix if field => StepChain::General,
                StepChain::AfterSuffix => return false,
                StepChain::Simple if increment => StepChain::AfterIncrement,
                StepChain::Simple if safe => StepChain::General,
                StepChain::Simple if suffix => StepChain::AfterSuffix,
                StepChain::Simple if plain_field => StepChain::Simple,
                StepChain::Simple => StepChain::General,
            };
        }
        true
    }

    fn comma(&mut self) -> Status<()> {
        if let Some(()) = self.exact(Token![,])? {
            SUCCESS
        } else {
            Ok(None)
        }
    }

    fn semicolon(&mut self) -> Status<()> {
        if let Some(()) = self.exact(Token![;])? {
            SUCCESS
        } else {
            Ok(None)
        }
    }

    fn case(&mut self) -> Status<Case> {
        let first = require!(self.expression());
        if let Some(()) = self.exact_ident(ident!("to"))? {
            success(Case::Range(first, require!(self.expression())))
        } else {
            success(Case::Exact(first))
        }
    }

    /// Reads `catch` parameters after the `(`, through the `)`. DreamMaker
    /// ignores `;` before the `)`, as in `catch(e;)` and `catch(;)`.
    fn catch_parameters(&mut self) -> Status<Vec<Expression>> {
        let mut params = Vec::new();
        loop {
            while let Some(()) = self.exact(Token![;])? {}
            if let Some(()) = self.exact(Token![')'])? {
                return success(params);
            }
            if !params.is_empty() {
                require!(self.exact(Token![,]));
            }
            let was_in_catch = std::mem::replace(&mut self.in_catch_parameter, true);
            let param = self.expression();
            self.in_catch_parameter = was_in_catch;
            params.push(self.require(param)?);
            while let Some(()) = self.exact(Token![;])? {}
            if let Token![')'] = self.peek() {
                continue;
            }
            self.expected("`)`");
            if !matches!(self.peek(), Token![,]) {
                return Err(self.parse_error());
            }
        }
    }

    /// Whether a ternary still waits for its `:` inside parentheses, given
    /// whether it waits outside them.
    fn ternary_waits_in_parentheses(&self, in_ternary: bool) -> bool {
        in_ternary && self.context.pre_1646_ternary_waits()
    }

    /// How far the `in` list of `input()` or `locate()` reaches. In a `catch`
    /// parameter it stops before another `in`, as in DreamMaker, which then
    /// refuses `catch(var/e = locate() in L in L)`.
    fn in_list_strength(&self) -> Option<Strength> {
        self.in_catch_parameter.then_some(Strength::Assign)
    }

    /// Reads a `var/` declaration in a `catch` parameter after `var`.
    fn catch_var(&mut self) -> Status<CatchVar> {
        let mut parts: Vec<(Token, Ident)> = Vec::new();
        let mut then_dot = false;
        loop {
            let separator = self.peek_n(0).clone();
            if !matches!(
                separator.token,
                Token![/] | Token![.] | Token![:] | Token![CloseColon]
            ) {
                break;
            }
            if separator.spaced {
                return Err(self.error("unexpected whitespace in a `var` path"));
            }
            self.take();
            match self.peek_n(0).clone() {
                LocatedToken {
                    token: Token::Ident(name, _),
                    spaced,
                    ..
                } => {
                    if spaced {
                        return Err(self.error("unexpected whitespace in a `var` path"));
                    }
                    self.take();
                    parts.push((separator.token, name));
                },
                LocatedToken {
                    token: Token![/] | Token![.] | Token![:] | Token![CloseColon],
                    ..
                } => {},
                _ if separator.token == Token![.] && !parts.is_empty() => {
                    then_dot = true;
                    break;
                },
                _ => {
                    return Err(
                        self.error(format!("`var` path cannot end with `{}`", separator.token))
                    );
                },
            }
        }
        // DreamMaker reads `var.datum.e` as something else once a definition
        // has named `/datum`, and refuses it.
        if let [(Token![.], root), _, ..] = &parts[..]
            && self.named_root_types.contains(root)
        {
            return Err(self.error(format!(
                "`var.{root}` type path is not allowed after an earlier definition naming `/{root}`"
            )));
        }
        let Some((_, name)) = parts.pop() else {
            return Err(self.error("`var` must be followed by a name"));
        };
        let mut var_type: VarTypeBuilder = parts.into_iter().map(|(_, part)| part).collect();
        let suffix = require!(self.var_suffix());
        var_type.suffix(&suffix);
        success(CatchVar {
            var_type: var_type.build(),
            name,
            sizes: suffix.list.into_boxed_slice(),
            then_dot,
        })
    }

    // ------------------------------------------------------------------------
    // Expressions

    fn path_separator(&mut self) -> Status<PathOp> {
        take_match!(self {
            Token![/] => success(PathOp::Slash),
            Token![.] => success(PathOp::Dot),
            Token![CloseColon] => success(PathOp::Colon),
        } else try_another())
    }

    // distinct from a tree_path, path must begin with a path separator and can
    // use any path separator rather than just slash, AND can be followed by vars
    fn prefab(&mut self) -> Status<Box<Prefab>> {
        self.prefab_ex(Default::default())
    }

    fn prefab_ex(&mut self, mut parts: RelativePath) -> Status<Box<Prefab>> {
        // path :: path_sep ident (path_sep ident?)*
        // path_sep :: '/' | '.' | ':'
        let start = self.updated_location();

        // expect at least one path element
        let sep = match self.path_separator()? {
            Some(sep) => sep,
            None if !parts.is_empty() => return Ok(Some(Box::new(Prefab::from(parts)))),
            None => return Ok(None),
        };
        let mut separator_loc = self.location;
        if let Some(ident) = self.ident_in_seq(parts.len())? {
            parts.push((sep, ident));
        } else {
            separator_loc.column += 1;
            self.annotate_precise(separator_loc..separator_loc, || {
                Annotation::IncompleteTypePath(parts.clone(), sep)
            });
        }

        // followed by more path elements, empty ones ignored
        while let Some(sep) = self.path_separator()? {
            let mut separator_loc = self.location;
            if let Some(ident) = self.ident_in_seq(parts.len())? {
                parts.push((sep, ident));
            } else {
                separator_loc.column += 1;
                self.annotate_precise(separator_loc..separator_loc, || {
                    Annotation::IncompleteTypePath(parts.clone(), sep)
                });
            }
        }

        // avoid problems with returning an empty Vec
        if parts.is_empty() {
            parts.push((PathOp::Slash, ident!("__PARSE_ERROR__")));
        }

        self.annotate(start, || Annotation::TypePath(parts.clone()));

        // parse vars if we find them
        let mut vars = Vec::new();
        if let Some(()) = self.exact(Token!['{'])? {
            self.separated(Token![;], Token!['}'], Some(()), |this| {
                let key = require!(this.ident());
                require!(this.exact(Token![=]));
                let value = require!(this.expression());
                vars.push((key, value));
                SUCCESS
            })?;
        }

        success(Box::new(Prefab {
            path: parts,
            vars: vars.into_boxed_slice(),
        }))
    }

    fn expression(&mut self) -> Status<Expression> {
        self.expression_ex(None, false)
    }

    fn peek_operator(&mut self) -> Option<OpInfo> {
        let peek = self.peek();
        let mut info = *BINARY_OPS.iter().find(|op| op.matches(peek))?;
        if self.peek_n(0).unoptimized_power {
            info.oper = Op::BinaryOp(BinaryOp::PowUnoptimized);
        }
        Some(info)
    }

    fn expression_ex(
        &mut self,
        strength: Option<Strength>,
        in_ternary: bool,
    ) -> Status<Expression> {
        let mut expr = leading!(self.group(in_ternary));
        loop {
            // try to read the next operator
            self.expected("operator");
            let Some(info) = self.peek_operator() else {
                break;
            };

            // If we're a sub-expression within a ternary expression, don't try to read further than our parent's precedence would allow
            if let Some(strength) = strength
                && info.strength > strength
            {
                break;
            }

            self.take();
            self.note_operator();

            // trampoline high-strength expression parts as the lhs of the newly found op
            expr = require!(self.expression_part(expr, info, strength, in_ternary));
        }
        success(expr)
    }

    #[allow(clippy::only_used_in_recursion)]
    fn expression_part(
        &mut self,
        lhs: Expression,
        prev_op: OpInfo,
        strength: Option<Strength>,
        in_ternary: bool,
    ) -> Status<Expression> {
        use std::cmp::Ordering;

        // Between `?` and its `:`, a `:` directly after a literal ends the
        // branch instead of starting a field or call follow.
        let awaiting_colon = in_ternary || prev_op.strength == Strength::Conditional;
        let mut bits = vec![lhs];
        let mut ops = vec![prev_op.oper];
        let mut rhs = require!(self.group(awaiting_colon));
        loop {
            // try to read the next operator...
            self.expected("operator");
            let Some(info) = self.peek_operator() else {
                break;
            };

            // Strength is in reverse order: A < B means A binds tighter
            match info.strength.cmp(&prev_op.strength) {
                Ordering::Less => {
                    // the operator is stronger than us... recurse down
                    self.take();
                    self.note_operator();
                    rhs = require!(self.expression_part(rhs, info, strength, awaiting_colon));
                },
                Ordering::Greater => {
                    // the operator is weaker than us... return up
                    break;
                },
                Ordering::Equal => {
                    // the same strength... push it to the list
                    self.take();
                    self.note_operator();
                    ops.push(info.oper);
                    bits.push(rhs);
                    rhs = require!(self.group(awaiting_colon));
                },
            }
        }

        // Handle ternary ops... they should have their own precedence or else.
        if prev_op.strength == Strength::In {
            // "in" is optionally ternary: (x in 1 to 5)
            if let Some(()) = self.exact_ident(ident!("to"))? {
                rhs = Expression::BinaryOp {
                    op: BinaryOp::To,
                    lhs: Box::new(rhs),
                    rhs: Box::new(require!(self.expression_ex(Some(Strength::In), in_ternary))),
                };
                // "step" could appear here but doesn't actually do anything.
                // In for statements it is parsed by `for_range`.
            }
        } else if prev_op.strength == Strength::Conditional {
            // This is essentially a special associativity category.
            self.allow_empty_parens(&rhs);
            let mut result = rhs;
            while let Some(lhs) = bits.pop() {
                // Ensure that the next thing we see is a ':' by now.
                self.expected("`:`");
                take_match!(self {
                    Token![:] |
                    Token![CloseColon] => {},
                } else return Err(self.parse_error()));
                // Read the else branch. Only enclosing ternaries still wait
                // for their `:` there.
                let else_ = match self
                    .expression_ex(Some(Strength::Conditional), in_ternary || !bits.is_empty())?
                {
                    Some(else_) => {
                        self.allow_empty_parens(&else_);
                        else_
                    },
                    None => {
                        let next = self.peek();
                        if BINARY_OPS.iter().any(|op| op.matches(next))
                            || matches!(next, Token![:] | Token![CloseColon])
                        {
                            let message = format!("missing else arm before `{next}`");
                            self.error(message).register(self.context);
                        } else if matches!(next, Token![;] | Token!['}'] | Token::Eof) {
                            self.error("missing else arm of conditional operator at the end of a statement: DreamMaker reads the next line as the else arm")
                                .register(self.context);
                        } else {
                            self.error("missing else arm of conditional operator should be replaced with `null`")
                                .with_severity(Severity::Warning)
                                .register(self.context);
                        }
                        Expression::from(Term::Omitted)
                    },
                };
                // Compose the result.
                result = Expression::TernaryOp {
                    cond: Box::new(lhs),
                    if_: Box::new(result),
                    else_: Box::new(else_),
                }
            }
            return success(result);
        }

        // everything in 'ops' should be the same strength
        success(if prev_op.strength.right_binding() {
            let mut result = rhs;
            for (op, bit) in ops.into_iter().zip(bits).rev() {
                result = op.build(Box::new(bit), Box::new(result));
            }
            result
        } else {
            let mut iter = bits.into_iter();
            let mut ops_iter = ops.into_iter();
            let mut result = iter.next().unwrap();
            for (item, op) in iter.zip(&mut ops_iter) {
                result = op.build(Box::new(result), Box::new(item));
            }
            ops_iter
                .next()
                .unwrap()
                .build(Box::new(result), Box::new(rhs))
        })
    }

    // parse an Expression::Base (unary ops, term, follows)
    fn group(&mut self, in_ternary: bool) -> Status<Expression> {
        // Read prefix unary ops
        let mut unary_ops = Vec::new();
        loop {
            self.expected("operator");
            take_match!(self {
                Token![-] => unary_ops.push(Spanned::new(self.location, Follow::Unary(UnaryOp::Neg))),
                Token![!] => unary_ops.push(Spanned::new(self.location, Follow::Unary(UnaryOp::Not))),
                Token![~] => unary_ops.push(Spanned::new(self.location, Follow::Unary(UnaryOp::BitNot))),
                Token![++] => unary_ops.push(Spanned::new(self.location, Follow::Unary(UnaryOp::PreIncr))),
                Token![--] => unary_ops.push(Spanned::new(self.location, Follow::Unary(UnaryOp::PreDecr))),
                Token![&] => unary_ops.push(Spanned::new(self.location, Follow::Unary(UnaryOp::Reference))),
                Token![*] => unary_ops.push(Spanned::new(self.location, Follow::Unary(UnaryOp::Dereference))),
            } else break);
        }

        let mut belongs_to = Vec::new();
        let term = if unary_ops.is_empty() {
            leading!(self.term(&mut belongs_to, in_ternary))
        } else {
            require!(self.term(&mut belongs_to, in_ternary))
        };
        // Preserve base for `/type::var`.
        let mut typepath_base = match &term.elem {
            Term::Prefab(prefab) => Some(prefab.path.clone()),
            _ => None,
        };

        // Read postfix unary ops and field-access follows
        let mut follow = Vec::new();
        // DreamMaker reads a `:` after a name (a variable or a field) as a
        // follow even inside a ternary's first branch. After anything else,
        // such as a literal, a call or a list index, it ends the branch.
        let mut after_name = !belongs_to.is_empty() || matches!(term.elem, Term::Null);
        loop {
            self.expected("operator");
            take_match!(self {
                Token![++] => follow.push(Spanned::new(self.location, Follow::Unary(UnaryOp::PostIncr))),
                Token![--] => follow.push(Spanned::new(self.location, Follow::Unary(UnaryOp::PostDecr))),
            } else {
                let colon_ends_branch = in_ternary && !after_name;
                let after_safe_access = follow.iter().any(|f| f.elem.is_safe());
                match self.follow(
                    &mut belongs_to,
                    &mut typepath_base,
                    in_ternary,
                    colon_ends_branch,
                    after_safe_access,
                )? {
                    Some(f) => {
                        after_name = matches!(f.elem, Follow::Field(..));
                        follow.push(f);
                    },
                    None => break,
                }
            });
        }

        // Add prefix unary operators to the follows in reverse order
        follow.extend(unary_ops.into_iter().rev());

        // This has the effect of stripping unnecessary parentheses, which
        // simplifies later logic.
        /*if unary_ops.is_empty() && follow.is_empty() {
            if let Term::Expr(expr) = term.elem {
                return success(*expr);
            }
        }*/

        success(Expression::Base {
            term: Box::new(term),
            follow: follow.into_boxed_slice(),
        })
    }

    fn term(&mut self, belongs_to: &mut Vec<Ident>, in_ternary: bool) -> Status<Spanned<Term>> {
        let start = self.updated_location();
        // We look for a lot of different words here, so just explain the categories.
        self.expected("literal");
        self.expected("variable");
        self.expected("proc call");
        self.in_ternary_arguments = in_ternary;
        if self.in_catch_parameter
            && matches!(self.peek(), Token::Ident(i, _) if *i == ident!("var"))
            && matches!(
                self.peek_n(1).token,
                Token![/] | Token![.] | Token![:] | Token![CloseColon]
            )
        {
            self.take();
            let var = require!(self.catch_var());
            return success(Spanned::new(start, Term::CatchVar(Box::new(var))));
        }
        let term = take_match!(self {
            // term :: 'new' (prefab | (ident field*))? arglist?
            Token::Ident(i, _) if *i == ident!("new") => {
                // It's not entirely clear what is supposed to be valid here.
                // Some things definitely are:
                //   * new()
                //   * new /obj()
                //   * new /obj{name = "foo"}()
                //   * new .relative/path()
                //   * new various.field.accesses()
                // But some things definitely aren't:
                //   * new some_proc()() - first parens belong to the 'new'
                //   * new /path[0]() - DM gives "expected expression"
                //   * new 2 + 2() - DM gives "expected end of statement"
                // The following is what seems a reasonable approximation.

                // Try to read an ident or path, then read the arguments.
                if let Some(()) = self.exact(Token![.])? {
                    if let Some(ident) = self.ident()? {
                        // prefab
                        // TODO: arrange for this ident to end up in the prefab's annotation
                        Term::NewPrefab {
                            prefab: require!(self.prefab_ex(RelativePath::single(PathOp::Dot, ident))),
                            args: self.arguments(&[], &ident!("New"))?,
                        }
                    } else {
                        // bare dot
                        Term::NewMiniExpr {
                            expr: Box::new(MiniExpr {
                                ident: ident!("."),
                                fields: Default::default(),
                            }),
                            args: self.arguments(&[], &ident!("New"))?,
                        }
                    }
                } else if let Some(ident) = self.ident()? {
                    let mut fields = Vec::new();
                    let mut belongs_to = vec![ident.clone()];
                    while let Some(item) = self.field(&mut belongs_to, false)? {
                        fields.push(item);
                    }
                    Term::NewMiniExpr {
                        expr: Box::new(MiniExpr {
                            ident,
                            fields: fields.into_boxed_slice(),
                        }),
                        args: self.arguments(&[], &ident!("New"))?,
                    }
                } else if let Some(prefab) = self.prefab()? {
                    Term::NewPrefab {
                        prefab,
                        args: self.arguments(&[], &ident!("New"))?,
                    }
                } else {
                    Term::NewImplicit {
                        args: self.arguments(&[], &ident!("New"))?,
                    }
                }
            },

            // term :: 'list' list_lit
            // TODO: list arguments are actually subtly different, but
            // we're going to pretend they're not to make code simpler, and
            // anyone relying on the difference needs to fix their garbage
            Token::Ident(i, _) if *i == ident!("list") => match self.arguments(&[], &ident!("list"))? {
                Some(args) => Term::List(args),
                None => {
                    belongs_to.push(i.clone());
                    self.annotate(start, || Annotation::UnscopedVar(i.clone()));
                    Term::Ident(i)
                },
            },

            Token::Ident(i, _) if *i == ident!("alist") => match self.arguments(&[], &ident!("alist"))? {
                Some(args) => Term::Alist(args),
                None => {
                    belongs_to.push(i.clone());
                    self.annotate(start, || Annotation::UnscopedVar(i.clone()));
                    Term::Ident(i)
                },
            },

            // term :: 'call' arglist arglist
            Token::Ident(i, _) if *i == ident!("call") => Term::DynamicCall(
                require!(self.arguments(&[], &ident!("call"))),
                require!(self.arguments(&[], &ident!("call*"))),
            ),

            // term :: 'call_ext' ([library,] function) arglist
            Token::Ident(i, _) if *i == ident!("call_ext") => {
                require!(self.exact(Token!['(']));
                let first = require!(self.expression());
                let second = if self.exact(Token![,])?.is_some() {
                    Some(require!(self.expression()))
                } else {
                    None
                };
                require!(self.exact(Token![')']));

                let args = require!(self.arguments(&[], &ident!("call_ext*")));
                match second {
                    // call_ext(library, function)(...)
                    Some(function) => Term::ExternalCall {
                        library: Some(Box::new(first)),
                        function: Box::new(function),
                        args,
                    },
                    // call_ext(loaded_func)(...)
                    None => Term::ExternalCall {
                        library: None,
                        function: Box::new(first),
                        args,
                    }
                }
            },

            // term :: 'input' arglist input_specifier
            Token::Ident(i, _) if *i == ident!("input") => match self.arguments(&[], &ident!("input"))? {
                Some(args) => {
                    let (input_type, in_list) = require!(self.input_specifier(in_ternary));
                    Term::Input {
                        args,
                        input_type,
                        in_list: in_list.map(Box::new),
                    }
                },
                None => {
                    belongs_to.push(i.clone());
                    self.annotate(start, || Annotation::UnscopedVar(i.clone()));
                    Term::Ident(i)
                },
            },

            // term :: 'locate' arglist ('in' expression)?
            Token::Ident(i, _) if *i == ident!("locate") => match self.arguments(&[], &ident!("locate"))? {
                Some(args) => {
                    // warn against this mistake
                    if let Some(&Expression::BinaryOp { op: BinaryOp::In, .. } ) = args.first() {
                        self.error("bad `locate(X in Y)`, should be `locate(X) in Y`")
                            .with_severity(Severity::Warning)
                            .register(self.context);
                    }

                    // read "in" clause
                    let in_list = if let Some(()) = self.exact(Token![in])? {
                        if args.len() > 1 {
                            DMError::new(start, "bad `locate(x, y, z) in`")
                                .with_severity(Severity::Warning)
                                .register(self.context);
                        }
                        let strength = self.in_list_strength();
                        Some(Box::new(require!(self.expression_ex(strength, in_ternary))))
                    } else {
                        None
                    };
                    Term::Locate { args, in_list }
                },
                None => {
                    belongs_to.push(i.clone());
                    self.annotate(start, || Annotation::UnscopedVar(i.clone()));
                    Term::Ident(i)
                },
            },

            // term :: 'pick' pick_arglist
            Token::Ident(i, _) if *i == ident!("pick") => match self.pick_arguments()? {
                Some(args) => Term::Pick(args),
                None => {
                    belongs_to.push(i.clone());
                    self.annotate(start, || Annotation::UnscopedVar(i.clone()));
                    Term::Ident(i)
                },
            },

            Token::Ident(i, _) if *i == ident!("null") => Term::Null,

            // term :: 'as' '(' input_type ')'
            Token::Ident(i, _) if *i == ident!("as") => {
                require!(self.exact(Token!['(']));
                let input_type = self.input_type()?.unwrap_or_else(InputType::empty);
                require!(self.exact(Token![')']));
                Term::As(input_type)
            },
            // term :: __PROC__
            Token::Ident(i, _) if *i == ident!("__PROC__") => {
                // We cannot replace with the proc path yet, you don't need one it's fine
                Term::__PROC__
            },

            // term :: __TYPE__
            Token::Ident(i, _) if *i == ident!("__TYPE__") => {
                // We cannot replace with the typepath yet, so we'll hand back a term we can parse later
                Term::__TYPE__
            },

            // term :: __IMPLIED_TYPE__
            Token::Ident(i, _) if *i == ident!("__IMPLIED_TYPE__") => {
                // We cannot replace with the typepath yet, so we'll hand back a term we can parse later
                Term::__IMPLIED_TYPE__
            },

            // term :: ident arglist | ident
            Token::Ident(i, _) => {
                let first_token = self.updated_location();
                match self.arguments(&[], &i)? {
                    Some(args) => {
                        self.annotate_precise(start..first_token, || Annotation::UnscopedCall(i.clone()));
                        Term::Call(i, args)
                    },
                    None => {
                        belongs_to.push(i.clone());
                        self.annotate(start, || Annotation::UnscopedVar(i.clone()));
                        Term::Ident(i)
                    },
                }
            },

            // term :: '..' arglist
            Token![..] => {
                self.annotate(start, || Annotation::ParentCall);
                Term::ParentCall(require!(self.arguments(&[], &ident!(".."))))
            },

            // term :: '.'
            Token![.] => {
                let mut dot_loc = self.location;
                if let Some(ident) = self.ident()? {
                    // prefab
                    // TODO: arrange for this ident to end up in the prefab's annotation
                    Term::Prefab(require!(self.prefab_ex(RelativePath::single(PathOp::Dot, ident))))
                } else if let Some(args) = self.arguments(&[], &ident!("."))? {
                    // .() call
                    Term::SelfCall(args)
                } else {
                    // bare dot
                    dot_loc.column += 1;
                    self.annotate_precise(dot_loc..dot_loc, || {
                        Annotation::IncompleteTypePath(Default::default(), PathOp::Dot)
                    });
                    self.annotate(start, || Annotation::ReturnVal);
                    Term::Ident(ident!("."))
                }
            },
            Token![::] => {
                if let Some(ident) = self.ident()? {
                    if let Some(args) = self.arguments(&[], &ident!("::"))? {
                        Term::GlobalCall(ident, args)
                    } else {
                        Term::GlobalIdent(ident)
                    }
                } else {
                    // Go away
                    return Err(self.parse_error());
                }
            },

            // term :: str_lit | num_lit
            // Store raw strings in the same escaped representation as normal
            // strings: `@"a\b"` becomes `"a\\b"`.
            Token::String(val, StringKind::Raw) => Term::String(escape_raw(&val).into()),
            Token::String(val, _) => Term::String(val),
            Token::Resource(val) => {
                self.annotate_precise(start..start.add_columns(2 + val.len() as u16), || Annotation::Resource((*val).into()));
                Term::Resource(val.into())
            },
            Token::Int(val) => Term::Int(val),
            Token::Float(val) => Term::Float(val),

            // term :: '(' expression ')'
            Token!['('] => {
                if let Some(()) = self.exact(Token![')'])? {
                    match self.context.pre_1682_empty_parens() {
                        true => self.empty_parens.push(start),
                        false => DMError::new(start, "missing expression").register(self.context),
                    }
                    Term::Omitted
                } else {
                    let in_ternary = self.ternary_waits_in_parentheses(in_ternary);
                    let expr = require!(self.expression_ex(None, in_ternary));
                    require!(self.exact(Token![')']));
                    Term::Expr(Box::new(expr))
                }
            },

            Token::InterpStringBegin(begin) => {
                let mut parts = Vec::new();
                loop {
                    let expr = self.expression_ex(None, in_ternary)?;
                    if let Some(expr) = &expr {
                        self.allow_empty_parens(expr);
                    }
                    self.expected("`]`");
                    take_match!(self {
                        Token::InterpStringPart(part) => {
                            parts.push((expr, part));
                        },
                        Token::InterpStringEnd(end) => {
                            parts.push((expr, end));
                            break;
                        },
                    } else return Err(self.parse_error()));
                }
                Term::InterpString(begin, parts.into())
            },
        } else match self.peek() {
            // term :: prefab
            Token![/] |
            Token![CloseColon] => {
                Term::Prefab(require!(self.prefab()))
            },
            _ => return try_another(),
        });
        self.note_end(start);
        success(Spanned::new(start, term))
    }

    fn list_access(
        &mut self,
        belongs_to: &mut Vec<Ident>,
        in_ternary: bool,
    ) -> Status<Spanned<Follow>> {
        let first_location = self.updated_location();

        // follow :: ('[' | '?[') expression ']'
        self.expected("field access");
        let kind = take_match!(self {
            Token!['['] => ListAccessKind::Normal,
            Token![?'['] => ListAccessKind::Safe,
        } else return try_another());

        belongs_to.clear();
        let expr = require!(self.expression_ex(None, in_ternary));
        self.allow_empty_parens(&expr);
        require!(self.exact(Token![']']));
        success(Spanned::new(
            first_location,
            Follow::Index(kind, Box::new(expr)),
        ))
    }

    fn follow(
        &mut self,
        belongs_to: &mut Vec<Ident>,
        typepath_base: &mut Option<RelativePath>,
        in_ternary: bool,
        colon_ends_branch: bool,
        after_safe_access: bool,
    ) -> Status<Spanned<Follow>> {
        let first_location = self.updated_location();

        if let Some(follow) = self.list_access(belongs_to, in_ternary)? {
            *typepath_base = None;
            return success(follow);
        }

        // DreamMaker ignores a separator ending a `catch` parameter
        // (`catch(a.b.)`), and reads `..` there as a last `.` field
        // (`catch(a..)` stores into `.`).
        if self.in_catch_parameter
            && matches!(self.peek_n(1).token, Token![')'] | Token![,] | Token![;])
        {
            match self.peek_n(0).token {
                Token![.] | Token![:] | Token![CloseColon] => {
                    self.take();
                    return try_another();
                },
                Token![..] => {
                    self.take();
                    return success(Spanned::new(
                        first_location,
                        Follow::Field(PropertyAccessKind::Dot, ident!(".")),
                    ));
                },
                _ => {},
            }
        }

        // follow :: '.' ident arglist?
        self.expected("field access");
        if self.spaced_field_separator(!colon_ends_branch, after_safe_access) {
            return try_another();
        }
        // In a ternary's first branch, DreamMaker reads a `:` directly after
        // a name as a field access even when whitespace follows it, so
        // `a ? b: c` is refused.
        if in_ternary && !colon_ends_branch {
            let next = self.peek_n(0);
            if next.token == Token![:] && !next.spaced {
                return Err(self.error("unexpected whitespace after `:` in field access"));
            }
        }
        let kind = take_match!(self {
            Token![.] => PropertyAccessKind::Dot,
            Token![CloseColon] if !colon_ends_branch => PropertyAccessKind::Colon,
            Token![?.] => PropertyAccessKind::SafeDot,
            Token![?:] => PropertyAccessKind::SafeColon,
            Token![::] => PropertyAccessKind::Scope,
        } else return try_another());
        require!(self.field_name_unspaced(kind, after_safe_access));

        let mut index_op_loc = self.location;
        let start = self.updated_location();
        let ident = match self.ident()? {
            Some(ident) => ident,
            None => {
                index_op_loc.column += kind.name().len() as u16;
                self.annotate_precise(index_op_loc..index_op_loc, || {
                    Annotation::ScopedMissingIdent(belongs_to.clone())
                });
                // register the parse error, but keep going
                self.context.register_error(self.parse_error());
                Ident::default()
            },
        };
        let end = self.updated_location();

        self.in_ternary_arguments = in_ternary;
        let follow = match self.arguments(belongs_to, &ident)? {
            Some(args) => {
                *typepath_base = None;
                if !belongs_to.is_empty() {
                    let past = std::mem::take(belongs_to);
                    self.annotate_precise(start..end, || {
                        Annotation::ScopedCall(past, ident.clone())
                    });
                }
                match kind {
                    PropertyAccessKind::Scope => Follow::ProcReference(ident),
                    _ => Follow::Call(kind, ident, args),
                }
            },
            None => {
                if !belongs_to.is_empty() {
                    self.annotate_precise(start..end, || {
                        Annotation::ScopedVar(belongs_to.clone(), ident.clone())
                    });
                    belongs_to.push(ident.clone());
                    *typepath_base = None;
                } else if let Some(typepath) = typepath_base.take()
                    && kind == PropertyAccessKind::Scope
                {
                    self.annotate_precise(start..end, || {
                        Annotation::TypePathVar(typepath, ident.clone())
                    });
                }
                match kind {
                    PropertyAccessKind::Scope => Follow::StaticField(ident),
                    _ => Follow::Field(kind, ident),
                }
            },
        };
        self.note_end(first_location);
        success(Spanned::new(first_location, follow))
    }

    /// Whether the next token is a `.`, `:`, `?.`, or `?:` that whitespace or
    /// the end of a macro expansion separates from the term before it.
    /// DreamMaker does not read it as a field access then (`a .b`, `M.b` for
    /// a macro `M`), and refuses the statement. It does read a separated `?.`
    /// or `?:` as a field access after an earlier safe access in the chain
    /// (`a?.b ?.c`).
    fn spaced_field_separator(&mut self, colon_follows: bool, after_safe_access: bool) -> bool {
        let next = self.peek_n(0);
        next.spaced
            && match next.token {
                Token![.] => true,
                Token![?.] | Token![?:] => !after_safe_access,
                Token![CloseColon] => colon_follows,
                _ => false,
            }
    }

    /// Refuses whitespace between a field access separator and the name after
    /// it (`a. b`), which DreamMaker refuses.
    fn field_name_unspaced(
        &mut self,
        kind: PropertyAccessKind,
        after_safe_access: bool,
    ) -> Status<()> {
        let safe = matches!(
            kind,
            PropertyAccessKind::SafeDot | PropertyAccessKind::SafeColon
        );
        if kind != PropertyAccessKind::Scope
            && !(safe && after_safe_access)
            && self.peek_n(0).spaced
        {
            return Err(self.error(format!(
                "unexpected whitespace after `{}` in field access",
                kind.name()
            )));
        }
        SUCCESS
    }

    // TODO: somehow fix the fact that this is basically copy-pasted from
    // follow() above.
    fn field(&mut self, belongs_to: &mut Vec<Ident>, in_ternary: bool) -> Status<Field> {
        self.expected("field access");
        let colon_follows = !belongs_to.is_empty() || !in_ternary;
        if self.spaced_field_separator(colon_follows, false) {
            return try_another();
        }
        let kind = take_match!(self {
            // follow :: '.' ident
            Token![.] => PropertyAccessKind::Dot,
            Token![CloseColon] if colon_follows => PropertyAccessKind::Colon,
            Token![?.] => PropertyAccessKind::SafeDot,
            Token![?:] => PropertyAccessKind::SafeColon,
        } else return try_another());
        require!(self.field_name_unspaced(kind, false));

        let mut index_op_loc = self.location;
        let start = self.updated_location();
        let ident = match self.ident()? {
            Some(ident) => ident,
            None => {
                index_op_loc.column += kind.name().len() as u16;
                self.annotate_precise(index_op_loc..index_op_loc, || {
                    Annotation::ScopedMissingIdent(belongs_to.clone())
                });
                // register the parse error, but keep going
                self.context.register_error(self.parse_error());
                Ident::default()
            },
        };
        let end = self.updated_location();

        if !belongs_to.is_empty() {
            self.annotate_precise(start..end, || {
                Annotation::ScopedVar(belongs_to.clone(), ident.clone())
            });
            belongs_to.push(ident.clone());
        }
        success(Field { kind, ident })
    }

    /// a parenthesized, comma-separated list of expressions
    fn arguments(&mut self, parents: &[Ident], proc: &Ident) -> Status<Box<[Expression]>> {
        let in_ternary = self.ternary_waits_in_parentheses(self.in_ternary_arguments);
        leading!(self.exact(Token!['(']));
        let start = self.location;

        let mut arguments = Vec::new();
        let mut comma_legal = false;
        // Break out of the loop on error rather than returning, so the
        // arguments annotation below is recorded even when an argument
        // fails to parse.
        let result: Status<()> = loop {
            match self.exact(Token![')']) {
                Ok(Some(())) => break SUCCESS,
                Ok(None) => {},
                Err(e) => break Err(e),
            }
            match self.exact(Token![,]) {
                Ok(Some(())) => {
                    if comma_legal {
                        comma_legal = false;
                    } else {
                        arguments.push(Expression::from(Term::Omitted));
                    }
                    continue;
                },
                Ok(None) => {},
                Err(e) => break Err(e),
            }
            if comma_legal {
                break Err(self.parse_error());
            }
            let arg_start = self.location;
            let result = self.expression_ex(None, in_ternary);
            self.annotate(arg_start, || Annotation::ProcArgument(arguments.len()));
            match self.require(result) {
                Ok(expr) => {
                    self.allow_empty_parens(&expr);
                    arguments.push(expr);
                    comma_legal = true;
                },
                Err(e) => break Err(e),
            }
        };
        let end = self.location; // location of the closing parenthesis
        self.annotate_precise(start..end, || {
            Annotation::ProcArguments(parents.to_owned(), proc.clone(), arguments.len())
        });
        match result {
            Ok(Some(_)) => success(arguments.into()),
            Ok(None) => Ok(None),
            Err(e) => Err(e),
        }
    }

    fn pick_arguments(&mut self) -> Status<Box<PickArgs>> {
        leading!(self.exact(Token!['(']));
        success(
            require!(self.separated(Token![,], Token![')'], None, |this| {
                let expr = leading!(this.expression());
                if let Some(()) = this.exact(Token![;])? {
                    success((Some(expr), require!(this.expression())))
                } else {
                    success((None, expr))
                }
            }))
            .into(),
        )
    }

    fn separated<R: Clone, F: FnMut(&mut Self) -> Status<R>>(
        &mut self,
        sep: Token,
        terminator: Token,
        allow_empty: Option<R>,
        mut f: F,
    ) -> Status<Vec<R>> {
        let mut comma_legal = false;
        let mut elems = Vec::new();
        loop {
            if let Some(()) = self.exact(&terminator)? {
                return success(elems);
            } else if let Some(()) = self.exact(&sep)? {
                if comma_legal {
                    comma_legal = false;
                } else if let Some(empty) = allow_empty.clone() {
                    elems.push(empty);
                } else {
                    return Err(self.parse_error());
                }
            } else if !comma_legal {
                let v = f(self);
                elems.push(self.require(v)?);
                comma_legal = true;
            } else {
                return Err(self.parse_error());
            }
        }
    }

    // ------------------------------------------------------------------------
    // Procs

    fn read_any_tt(&mut self, target: &mut Vec<LocatedToken>) -> Status<()> {
        // read a single arbitrary "token tree", either a group or a single token
        if self.peek() == &Token::Eof {
            return try_another();
        }
        let start = self.take_located();
        let kind = TTKind::from_token(&start.token);
        target.push(start);
        let Some(kind) = kind else { return SUCCESS };
        let location = self.location;
        loop {
            self.expected(kind.end());
            if kind.is_end(self.peek()) {
                let end = self.take_located();
                target.push(end);
                return SUCCESS;
            } else {
                self.skipping_location = Some(location);
                require!(self.read_any_tt(target));
                self.skipping_location = None;
            }
        }
    }
}

fn reconstruct_path(
    node: &str,
    proc_deets: Option<ProcDeclBuilder>,
    var_type: Option<&VarTypeBuilder>,
    last: &str,
) -> Vec<Ident> {
    let mut result: Vec<Ident> = Vec::new();
    for entry in node.split('/').skip(1) {
        result.push(Ident::from_nonstatic(entry));
    }
    if let Some(deets) = proc_deets {
        result.push(deets.kind.into());
        result.extend(deets.flags.iter_idents());
    }
    if let Some(var) = var_type {
        result.extend(var.flags.iter_idents());
        result.extend(var.type_path.iter().cloned());
    }
    if !last.is_empty() {
        result.push(Ident::from_nonstatic(last));
    }
    result
}

/// Escapes raw contents for the AST's normal-string representation.
fn escape_raw(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        if matches!(ch, '\\' | '"' | '[') {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}
