extern crate dreammaker as dm;

use dm::Token;
use dm::lexer::Token::{Ident, Int};
use dm::preprocessor::Preprocessor;

fn process(source: &'static str) -> Vec<dm::lexer::Token> {
    let ctx = dm::Context::default();
    let pp = Preprocessor::from_buffer(&ctx, "macro_tests.rs".into(), source);

    // collect tokens, strip leading and trailing newlines
    let mut tokens: Vec<_> = pp
        .map(|loctok| loctok.token)
        .skip_while(|tok| *tok == Token!['\n'])
        .collect();
    ctx.assert_success();
    while let Some(&Token!['\n'] | &Token![' ']) = tokens.last() {
        tokens.pop();
    }
    tokens
}

#[test]
fn clamp_inside_clamp() {
    // check that both the inner and outer "CLAMP" calls became "clamp" calls
    assert_eq!(
        process(
            r#"
#define CLAMP(VAL, MIN, MAX) clamp(VAL, MIN, MAX)

CLAMP(alpha - CLAMP(beta - 2, 0, beta), 3, alpha)
"#
        ),
        &[
            Ident("clamp".into(), false),
            Token!['('],
            Ident("alpha".into(), true),
            Token![-],
            Ident("clamp".into(), false),
            Token!['('],
            Ident("beta".into(), true),
            Token![-],
            Int(2),
            Token![,],
            Int(0),
            Token![,],
            Ident("beta".into(), false),
            Token![')'],
            Token![,],
            Int(3),
            Token![,],
            Ident("alpha".into(), false),
            Token![')'],
        ]
    );
}

#[test]
fn variadic_token_pasting() {
    // Per https://www.byond.com/docs/ref/#/DM/preprocessor/define:
    // > If you use this with the last argument in a variadic macro, any preceding spaces and a comma (if found) will be removed if the replacement is empty.
    // Actually, the same applies to any empty argument.
    assert_eq!(
        process(
            r#"
#define MACRO_COMMA(x, y...) x, ##y
#define MACRO_SLASH(x, y...) x/ ##y
#define MANY(w, x, y, z) w ## x ## y ## z
MACRO_COMMA(1)
MACRO_COMMA(1, 2)
MACRO_SLASH(1)
MACRO_SLASH(1, 2)
MANY(w,,,z)
            "#
        )
        .split(|t| *t == Token!['\n'])
        .collect::<Vec<_>>(),
        &[
            &[Int(1)][..],
            &[Int(1), Token![,], Int(2)],
            &[Int(1), Token![/]],
            &[Int(1), Token![/], Int(2)],
            &[Ident("wz".into(), false)]
        ]
    );
}

#[test]
fn defined_function() {
    assert_eq!(
        process(
            r#"
#define FOO
#if defined(FOO)
ok1
#endif
"#
        ),
        &[Ident("ok1".into(), false),]
    );

    assert_eq!(
        process(
            r#"
#define A multiple.tokens()
#if defined(C) || defined(A) && !defined(B)
ok2
#endif
"#
        ),
        &[Ident("ok2".into(), false),]
    );
}

#[test]
fn fexists_function() {
    assert_eq!(
        process(
            r#"
#if fexists("README.md")
exists
#endif
"#
        ),
        &[Ident("exists".into(), false),]
    );

    assert_eq!(
        process(
            r#"
#if fexists("this file does not exist")
exists
#endif
"#
        ),
        &[]
    );
}

#[test]
fn pragma_consumes_its_whole_line() {
    // The words after a pragma's name are part of the pragma, not code.
    assert_eq!(
        process("#pragma ignore unused_var\nX\n"),
        vec![Ident("X".into(), false)],
    );
}

#[test]
fn file_macro_without_an_environment_directory() {
    // An environment path with no parent directory must not panic.
    let ctx = dm::Context::default();
    let pp = Preprocessor::from_buffer(&ctx, "".into(), "__FILE__\n");
    let tokens: Vec<_> = pp.map(|t| t.token).collect();
    assert!(
        tokens
            .iter()
            .any(|t| matches!(t, dm::lexer::Token::String(..)))
    );
}

/// Preprocesses and stringifies each expression using the test defines
/// checked against DreamMaker.
fn stringified(expressions: &[&str]) -> Vec<String> {
    let defines = "#define S(x) #x\n#define S2(x, y) #x + \"|\" + #y\n#define F(y) S(y)\n#define G(y) S(y + 1)\n#define H(a, b) S(a b)\n#define K(a, b) S(a  b)\n#define V(x...) #x\n#define FV(x...) V(x)\n";
    let source: String = expressions.iter().map(|e| format!("X = {e}\n")).collect();
    let ctx = dm::Context::default();
    let source = format!("{defines}{source}");
    let pp = Preprocessor::from_buffer(&ctx, "macro_tests.rs".into(), source);
    let mut strings = Vec::new();
    let mut tokens = pp.map(|t| t.token).peekable();
    while let Some(token) = tokens.next() {
        if let dm::lexer::Token::String(text, _) = token {
            // `S2` joins its two strings with `"|"`.
            let mut text = text.to_string();
            while tokens.next_if(|t| *t == Token![+]).is_some() {
                if let Some(dm::lexer::Token::String(more, _)) = tokens.next() {
                    text.push_str(&more);
                }
            }
            strings.push(text);
        }
    }
    ctx.assert_success();
    strings
}

#[test]
fn stringification_matches_dreammaker() {
    // Each result was checked with DreamMaker 515.1637 and 516.1689. A line
    // continuation counts as one space, and a continued line's indentation
    // is dropped. Forwarded arguments keep their spelling and spacing
    // because DreamMaker substitutes text.
    let cases = [
        ("S(a + \\\n\t\tb)", "a +  b"),
        ("S(a +\\\n\t\tb)", "a + b"),
        ("S(a + \\\nb)", "a +  b"),
        ("S(a +   \\\n   b)", "a +    b"),
        ("S(a\\\n+ b)", "a + b"),
        ("S(f(a, \\\n\t\tb))", "f(a,  b)"),
        ("S2(a, \\\n\t\tb)", "a| b"),
        ("S2(a \\\n\t\t, b)", "a  |b"),
        ("S(a + \\\n\t\\\n\tb)", "a +   b"),
        ("S(\\\n\t\ta)", " a"),
        ("S(a \\\n)", "a  "),
        ("S( \\\n\t\ta)", " a"),
        ("S2(a,  \\\n\t\tb)", "a| b"),
        ("S(a  \\\n\t  )", "a   "),
        ("S(  \\\n\t\\\n  a)", "  a"),
        ("S(a.\\\nb)", "a. b"),
        ("S(a   +   b)", "a   +   b"),
        ("S( a )", "a "),
        ("S(\ta\t+\tb\t)", "a\t+\tb\t"),
        ("S(f( a , b ))", "f( a , b )"),
        ("F(1e3)", "1e3"),
        ("F(a  +  b)", "a  +  b"),
        ("F(\\\n\t\ta)", "a"),
        ("F(a  )", "a  "),
        ("G(a  +b)", "a  +b + 1"),
        ("H(x  y, z  w)", "x  y z  w"),
        ("F(@\"raw\")", "@\"raw\""),
        ("F(0x10)", "0x10"),
        ("F(a\t+\tb)", "a\t+\tb"),
        ("V(a,  b)", "a,  b"),
        ("V(a ,b)", "a ,b"),
        ("V(a, \\\n\t\tb)", "a,  b"),
        ("V(  a  ,  b  )", "a  ,  b  "),
        ("FV(a,  b)", "a,  b"),
        ("F(a + \\\n\t\tb)", "a +  b"),
        ("K(x, y)", "x  y"),
        ("F(1.50)", "1.50"),
        ("H(1e3, 2)", "1e3 2"),
    ];
    let (expressions, expected): (Vec<&str>, Vec<&str>) = cases.into_iter().unzip();
    assert_eq!(stringified(&expressions), expected);
}

#[test]
fn file_macro_is_relative_to_the_environment() {
    // Checked with DreamMaker 515.1637 and 516.1689 using an absolute
    // environment path.
    let ctx = dm::Context::default();
    let mut pp = Preprocessor::from_buffer(&ctx, "/project/world.dme".into(), "X = __FILE__\n");
    pp.push_file(
        "/project/code/a.dm".into(),
        std::io::Cursor::new("X = __FILE__\n"),
    )
    .unwrap();
    let files: Vec<String> = pp
        .filter_map(|t| match t.token {
            dm::lexer::Token::String(text, _) => Some(text.to_string()),
            _ => None,
        })
        .collect();
    assert_eq!(files, ["code/a.dm", "world.dme"]);
}

#[test]
fn a_reparsed_file_inherits_power_optimization_from_earlier_files() {
    let ctx = dm::Context::default();
    let mut pp = Preprocessor::from_buffer(&ctx, "before.dm".into(), "#pragma optimize ** off\n");
    pp.by_ref().for_each(drop);
    let id = pp.push_file("after.dm".into(), &b"x ** 2\n"[..]).unwrap();
    pp.by_ref().for_each(drop);
    let history = pp.finalize();
    let mut pp = history.branch_at_file(id, &ctx);
    pp.push_file("after.dm".into(), &b"x ** 2\n"[..]).unwrap();
    assert!(
        pp.find(|t| t.token == Token![**])
            .unwrap()
            .unoptimized_power
    );
}

#[test]
fn power_pragma_expands_macros_and_ignores_comments_and_trailing_words() {
    for directive in [
        "optimize ** off /// comment",
        "optimize ** /** comment */ off",
        "optimize ** off extra",
        "OPT POW MODE(OFF)",
        "FULL_OFF",
    ] {
        let ctx = dm::Context::default();
        let source = format!(
            "#define OPT optimize\n#define POW **\n#define MODE(x) x\n#define OFF off\n#define FULL_OFF OPT POW OFF\n#pragma {directive}\nx ** 2\n"
        );
        let mut pp = Preprocessor::from_buffer(&ctx, "test.dm".into(), &source);
        assert!(
            pp.find(|t| t.token == Token![**])
                .unwrap()
                .unoptimized_power,
            "{directive}"
        );
        ctx.assert_success();
    }

    for directive in [
        "optimize ** on /// comment",
        "optimize ** /** comment */ on",
        "optimize ** on extra",
        "OPT POW MODE(ON)",
        "FULL_ON",
    ] {
        for sticky_off in [false, true] {
            let ctx = dm::Context::default();
            ctx.set_sticky_power_optimization_off(sticky_off);
            let source = format!(
                "#define OPT optimize\n#define POW **\n#define MODE(x) x\n#define ON on\n#define FULL_ON OPT POW ON\n#pragma optimize ** off\n#pragma {directive}\nx ** 2\n"
            );
            let mut pp = Preprocessor::from_buffer(&ctx, "test.dm".into(), &source);
            assert_eq!(
                pp.find(|t| t.token == Token![**])
                    .unwrap()
                    .unoptimized_power,
                sticky_off,
                "{directive} (sticky_off={sticky_off})"
            );
            ctx.assert_success();
        }
    }
}

#[test]
fn power_optimization_history_tracks_file_entry_exit_and_reparse_changes() {
    let reparse_disables = |history: &dm::preprocessor::DefineHistory,
                            ctx: &dm::Context,
                            path: &str,
                            id: dm::FileId,
                            body: &'static str,
                            sticky_off: bool| {
        let reparse_ctx = dm::Context::default();
        reparse_ctx.set_sticky_power_optimization_off(sticky_off);
        ctx.files().for_each(|file| {
            reparse_ctx.register_file(file);
        });
        let mut pp = history.branch_at_file(id, &reparse_ctx);
        pp.push_file(path.into(), body.as_bytes()).unwrap();
        pp.by_ref().for_each(drop);
        let defines = pp.finalize();
        reparse_ctx.assert_success();
        defines.disables_power_optimization(id)
    };

    let branch_is_unoptimized = |mut pp: Preprocessor<'_>| {
        pp.push_file("probe.dm".into(), &b"x ** 2\n"[..]).unwrap();
        pp.find(|t| t.token == Token![**])
            .unwrap()
            .unoptimized_power
    };

    for sticky_off in [false, true] {
        let ctx = dm::Context::default();
        ctx.set_sticky_power_optimization_off(sticky_off);
        let mut pp = Preprocessor::from_buffer(&ctx, "clean.dm".into(), "x ** 2\n");
        let clean_id = ctx
            .files()
            .get_id(std::path::Path::new("clean.dm"))
            .unwrap();
        pp.by_ref().for_each(drop);
        let off_id = pp
            .push_file("off.dm".into(), &b"#pragma optimize ** off\n"[..])
            .unwrap();
        pp.by_ref().for_each(drop);
        let on_id = pp
            .push_file("on.dm".into(), &b"#pragma optimize ** on\n"[..])
            .unwrap();
        pp.by_ref().for_each(drop);
        let after_id = pp.push_file("after.dm".into(), &b"x ** 2\n"[..]).unwrap();
        pp.by_ref().for_each(drop);
        let history = pp.finalize();
        ctx.assert_success();

        assert!(!history.disables_power_optimization(clean_id));
        assert!(history.disables_power_optimization(off_id));
        assert_eq!(history.disables_power_optimization(on_id), sticky_off);
        assert_eq!(history.disables_power_optimization(after_id), sticky_off);

        let probe_ctx = dm::Context::default();
        assert!(!branch_is_unoptimized(
            history.branch_at_file(clean_id, &probe_ctx)
        ));
        assert!(!branch_is_unoptimized(
            history.branch_at_file(off_id, &probe_ctx)
        ));
        assert!(branch_is_unoptimized(
            history.branch_at_file(on_id, &probe_ctx)
        ));
        assert_eq!(
            branch_is_unoptimized(history.branch_at_file(after_id, &probe_ctx)),
            sticky_off
        );
        assert_eq!(
            branch_is_unoptimized(history.branch_at_end(&probe_ctx)),
            sticky_off
        );

        // Removing `#pragma optimize ** on` from an on-only file that inherited off.
        let removed_on = reparse_disables(&history, &ctx, "on.dm", on_id, "", sticky_off);
        assert!(removed_on);
        assert_eq!(
            history.disables_power_optimization(on_id) != removed_on,
            !sticky_off
        );

        // Changing `off` to `off` + `on`.
        let off_then_on = reparse_disables(
            &history,
            &ctx,
            "off.dm",
            off_id,
            "#pragma optimize ** off\n#pragma optimize ** on\n",
            sticky_off,
        );
        assert_eq!(off_then_on, sticky_off);
        assert_eq!(
            history.disables_power_optimization(off_id) != off_then_on,
            !sticky_off
        );

        // Adding a balanced `off` + `on` to a clean file leaves downstream unchanged only in 516.1691.
        let balanced = reparse_disables(
            &history,
            &ctx,
            "clean.dm",
            clean_id,
            "#pragma optimize ** off\nx ** 2\n#pragma optimize ** on\n",
            sticky_off,
        );
        assert_eq!(balanced, sticky_off);
        assert_eq!(
            history.disables_power_optimization(clean_id) != balanced,
            sticky_off
        );
    }
}

#[test]
fn power_optimization_follows_nested_include_order() {
    struct TempDir(std::path::PathBuf);
    impl Drop for TempDir {
        fn drop(&mut self) {
            _ = std::fs::remove_dir_all(&self.0);
        }
    }

    let dir = {
        let base = std::env::temp_dir();
        let pid = std::process::id();
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let mut attempt = 0u64;
        loop {
            let path = base.join(format!("spacemandmm-power-include-{pid}-{nanos}-{attempt}"));
            match std::fs::create_dir(&path) {
                Ok(()) => break TempDir(path),
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => attempt += 1,
                Err(err) => panic!("failed to create {}: {err}", path.display()),
            }
        }
    };
    let dme = dir.0.join("world.dme");
    std::fs::write(
        &dme,
        "#include \"off.dm\"\n#include \"mid.dm\"\n#include \"after.dm\"\n",
    )
    .unwrap();
    std::fs::write(dir.0.join("off.dm"), "#pragma optimize ** off\n").unwrap();
    std::fs::write(dir.0.join("mid.dm"), "#include \"sub_on.dm\"\nx ** 2\n").unwrap();
    std::fs::write(dir.0.join("sub_on.dm"), "#pragma optimize ** on\n").unwrap();
    std::fs::write(dir.0.join("after.dm"), "x ** 2\n").unwrap();

    for sticky_off in [false, true] {
        let ctx = dm::Context::default();
        ctx.set_sticky_power_optimization_off(sticky_off);
        let mut pp = Preprocessor::new(&ctx, dme.clone()).unwrap();
        let powers: Vec<bool> = pp
            .by_ref()
            .filter(|t| t.token == Token![**])
            .map(|t| t.unoptimized_power)
            .collect();
        let history = pp.finalize();
        ctx.assert_success();

        assert_eq!(powers, [sticky_off, sticky_off]);

        let off_id = ctx.files().get_id(std::path::Path::new("off.dm")).unwrap();
        let mid_id = ctx.files().get_id(std::path::Path::new("mid.dm")).unwrap();
        let sub_on_id = ctx
            .files()
            .get_id(std::path::Path::new("sub_on.dm"))
            .unwrap();
        let after_id = ctx
            .files()
            .get_id(std::path::Path::new("after.dm"))
            .unwrap();
        let dme_id = ctx.files().get_id(&dme).unwrap();

        assert!(history.disables_power_optimization(off_id));
        assert_eq!(history.disables_power_optimization(sub_on_id), sticky_off);
        assert_eq!(history.disables_power_optimization(mid_id), sticky_off);
        assert_eq!(history.disables_power_optimization(after_id), sticky_off);
        assert_eq!(history.disables_power_optimization(dme_id), sticky_off);
    }
}
