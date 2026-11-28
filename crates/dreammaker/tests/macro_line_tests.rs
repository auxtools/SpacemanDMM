extern crate dreammaker as dm;

use dm::lexer::Token::{Ident, Int};
use dm::preprocessor::Preprocessor;

#[test]
fn a_multiline_call_takes_its_closing_line() {
    // Checked with DreamMaker 515.1637 and 516.1689: `__LINE__` in a
    // multiline call is the line of its closing parenthesis.
    let source = "#define L(a, b) X(a, b, __LINE__)\n#define LN X(__LINE__)\n#define C(x) x\nL(\"p\", \\\n\t\"q\")\nC(LN)\nC(\\\n\tLN)\n";
    let expand = |at_closing_line: bool| {
        let ctx = dm::Context::default();
        ctx.set_expansions_at_closing_line(at_closing_line);
        let pp = Preprocessor::from_buffer(&ctx, "macro_line_tests.rs".into(), source);
        let tokens: Vec<_> = pp.collect();
        let lines: Vec<i32> = tokens
            .iter()
            .filter_map(|t| match t.token {
                Int(n) => Some(n),
                _ => None,
            })
            .collect();
        assert_eq!(lines, [5, 6, 8]);
        let first = tokens
            .iter()
            .find(|t| matches!(&t.token, Ident(name, _) if name.as_str() == "X"))
            .unwrap();
        (first.start.line, ctx.debug_line(first.start))
    };
    // The expansion is located at the macro name, or at the closing
    // parenthesis for a compiler. Its debug line is always the closing line.
    assert_eq!(expand(false), (4, 5));
    assert_eq!(expand(true), (5, 5));
}

#[test]
fn line_macro_matches_dreammaker() {
    // Checked with DreamMaker 515.1637 and 516.1689. A multiline call takes
    // the line of its closing parenthesis. DreamMaker rescans the expanded
    // text, so line breaks substituted before `__LINE__` (in strings or
    // between tokens) advance it. In interpolated text, line breaks up to
    // the end of the text count.
    let source = concat!(
        "#define L(a, b) world.log << list(a, b, __LINE__)[3]\n",
        "#define L2(a) world.log << \"[a] [__LINE__] [a] [__LINE__]\"\n",
        "#define U(a) world.log << __LINE__\n",
        "#define B(a, b) world.log << \"[__LINE__] [a] [b]\"\n",
        "#define Q(a) world.log << \"[a]\"\n",
        "#define H(a) world.log << __LINE__ + length(#a)\n",
        "#define M(a) world.log << a; world.log << __LINE__\n",
        "#define M2(a) world.log << __LINE__; world.log << a\n",
        "#define M3(a) world.log << \"[__LINE__]\" + a\n",
        "#define M4(a, b) world.log << json_encode(list(__LINE__, a, __LINE__, b, __LINE__)); world.log << json_encode(list(__LINE__, a, __LINE__, b, __LINE__))\n",
        "#define LN world.log << __LINE__\n",
        "#define C(x) x\n",
        "/world/New()\n",
        "\tL(\"p\", \\\n",
        "\t\t\"q\")\n",
        "\tL({\"x\n",
        "y\"}, \"r\")\n",
        "\tL2({\"p\n",
        "q\"})\n",
        "\tC(LN)\n",
        "\tC(\\\n",
        "\t\tLN)\n",
        "\tU({\"x\n",
        "y\"})\n",
        "\tB(1 /* c\n",
        "d */, 2)\n",
        "\tB(\"x\\\n",
        "y\", 3)\n",
        "\tB({\"x\n",
        "y\"}, __LINE__)\n",
        "\tQ(list(__LINE__, {\"x\n",
        "y\"})[1])\n",
        "\tB(@{\"x\n",
        "y\"}, 3)\n",
        "\tH({\"x\n",
        "y\"})\n",
        "\tM({\"x\n",
        "y\"})\n",
        "\tM2({\"x\n",
        "y\"})\n",
        "\tM3({\"x\n",
        "y\"})\n",
        "\tM4({\"x\n",
        "y\"}, {\"p\n",
        "q\"})\n",
        "\tL(list(\"a\",\n",
        "\t\t\"b\"), \"c\")\n",
        "\tM2(list(\"a\",\n",
        "\t\t\"b\"))\n",
        "\tworld.log << __LINE__\n",
        "\tshutdown()\n"
    );
    let ctx = dm::Context::default();
    let pp = Preprocessor::from_buffer(&ctx, "macro_tests.rs".into(), source);
    let tokens: Vec<_> = pp.collect();
    // The literals in the source are all below 10.
    let lines: Vec<i32> = tokens
        .iter()
        .filter_map(|t| match t.token {
            Int(n) if n > 10 => Some(n),
            _ => None,
        })
        .collect();
    assert_eq!(
        lines,
        [
            15, 18, 21, 21, 20, 22, 24, 26, 28, 31, 31, 33, 35, 36, 39, 40, 42, 45, 46, 47, 47, 48,
            49, 48, 49, 50
        ]
    );
    // The expansion is located at the macro name, and its debug line is the
    // line of the closing parenthesis.
    let first = tokens
        .iter()
        .find(|t| t.start.line == 14 && matches!(t.token, Ident(..)))
        .unwrap();
    assert_eq!(first.token, Ident("world".into(), false));
    assert_eq!(ctx.debug_line(first.start), 15);
}
