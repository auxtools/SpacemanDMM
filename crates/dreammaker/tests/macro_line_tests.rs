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
