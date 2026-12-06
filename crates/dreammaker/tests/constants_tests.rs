extern crate dreammaker as dm;

use dm::{Location, Preprocessor, constants::Constant};

fn eval(code: &str) -> Result<Constant, dm::DMError> {
    dm::constants::evaluate_str(Location::UNKNOWN, code.as_bytes())
}

#[test]
fn floating_point_rgb() {
    // https://github.com/SpaceManiac/SpacemanDMM/issues/81
    assert_eq!(
        eval("rgb(0.5 * 255, 0.5 * 255, 0.5 * 255)").unwrap(),
        Constant::string("#7f7f7f"),
    );
}

#[test]
fn rgb_base() {
    assert_eq!(eval("rgb(0, 255, 0)").unwrap(), Constant::string("#00ff00"));
    assert_eq!(
        eval("rgb(50, 50, 50)").unwrap(),
        Constant::string("#323232"),
    );
}

#[test]
fn rgb_range() {
    assert_eq!(
        eval("rgb(0, 300, 0)").unwrap_err().description(),
        "malformed rgb() call, 300 is not within the valid range (0..255)",
    );
    assert_eq!(
        eval("rgb(361, 0, 0, space=1)").unwrap_err().description(),
        "malformed rgb() call, 361 is not within the valid range (0..360)",
    );
}

#[test]
fn rgb_args() {
    assert_eq!(
        eval("rgb(50)").unwrap_err().description(),
        "malformed rgb() call, must have 3, 4, or 5 arguments and instead has 1",
    );
}

#[test]
fn rgb_alpha() {
    assert_eq!(
        eval("rgb(h=0, s=0, v=100, a=50, space=1)").unwrap(),
        Constant::string("#ffffff32"),
    );
    assert_eq!(
        eval("rgb(h=0, s=0, v=100, 50)").unwrap(),
        Constant::string("#ffffff32"),
    );
}

#[test]
fn rgb_hsv() {
    assert_eq!(
        eval("rgb(h=0, s=0, v=100)").unwrap(),
        Constant::string("#ffffff"),
    );
    assert_eq!(
        eval("rgb(h=50, s=50, v=50)").unwrap(),
        Constant::string("#807540"),
    );

    assert_eq!(
        eval("rgb(360, 0, 0, space=1)").unwrap(),
        Constant::string("#000000"),
    );
}

#[test]
fn rgb_hsl() {
    assert_eq!(
        eval("rgb(h=0, s=0, l=100)").unwrap(),
        Constant::string("#ffffff"),
    );
    assert_eq!(
        eval("rgb(h=50, s=50, l=50)").unwrap(),
        Constant::string("#bfaa40"),
    );

    assert_eq!(
        eval("rgb(360, 0, 0, space=2)").unwrap(),
        Constant::string("#000000"),
    );
}

#[test]
fn rgb_hcy() {
    assert_eq!(
        eval("rgb(h=0, c=0, y=100)").unwrap(),
        Constant::string("#ffffff"),
    );
    assert_eq!(
        eval("rgb(h=50, c=50, y=50)").unwrap(),
        Constant::string("#b65f37"),
    );

    assert_eq!(
        eval("rgb(360, 0, 0, space=3)").unwrap(),
        Constant::string("#000000"),
    );
}

#[test]
fn no_fexists_outside_preproc() {
    assert_eq!(
        eval("fexists()").unwrap_err().description(),
        "non-constant function call: fexists",
    );
}

#[test]
fn fexists_in_included_file() {
    let context = dm::Context::default();
    Preprocessor::from_buffer(
        &context,
        "tests/root.dme".into(),
        "#include \"fexists/child.dm\"\n",
    )
    .count();
    context.assert_success();
}

fn parse(code: &str) -> (dm::Context, dm::objtree::ObjectTree) {
    let context = dm::Context::default();
    let pp = dm::Preprocessor::from_buffer(&context, "test.dm".into(), code.to_owned());
    let mut parser = dm::Parser::new(&context, pp);
    parser.enable_procs();
    let tree = parser.parse_object_tree();
    (context, tree)
}

fn errors(code: &str) -> Vec<(u32, String)> {
    let (context, _) = parse(code);
    context
        .errors()
        .iter()
        .filter(|e| e.severity() == dm::Severity::Error)
        .map(|e| (e.location().line, e.description().to_owned()))
        .collect()
}

#[test]
fn a_failed_constant_is_reported_once_where_it_fails() {
    let sqrt = "non-constant function call: sqrt";
    let cases: &[(&str, &[(u32, &str)])] = &[
        // Readers of a failed constant report no error.
        (
            "/datum/a\n\tvar/const/A = sqrt(4)\n\tvar/const/B = A + 1\n\tvar/D = B * 2\n/datum/b\n\tvar/const/E = /datum/a::A",
            &[(2, sqrt)],
        ),
        // Reader evaluated before the constant it reads.
        (
            "/datum/a\n\tvar/const/B = A + 1\n\tvar/const/A = sqrt(4)",
            &[(3, sqrt)],
        ),
        (
            "/datum/a\n\tvar/const/C = B\n\tvar/const/B = A\n\tvar/const/A = sqrt(4)",
            &[(4, sqrt)],
        ),
        // Constant read through a typed global.
        (
            "/datum/globals/var/const/X = sqrt(4)\n/var/datum/globals/GLOB = null\n/obj/var/freq = GLOB.X",
            &[(1, sqrt)],
        ),
        (
            "/datum/globals/var/X = sqrt(4)\n/var/datum/globals/GLOB = null\n/datum/globals/reader/var/freq = GLOB.X",
            &[(1, sqrt), (3, "non-const variable: X")],
        ),
        // A built-in const is a value of each object, not a constant.
        (
            "/world\n\tview = 7\n/var/world/GW\n/obj/var/c = GW.view",
            &[(4, "non-const variable: view")],
        ),
        // Reference cycles and self-references.
        (
            "/datum/c\n\tvar/const/X = Y\n\tvar/const/Y = X",
            &[(3, "recursive constant reference: X")],
        ),
        (
            "/datum/a\n\tvar/const/Y = Y",
            &[(2, "recursive constant reference: Y")],
        ),
        // A non-const global may have a runtime initializer, so each
        // reader reports the error.
        (
            "var/G = rand(1, 5)\n/datum/a\n\tvar/x = G\n\tvar/y = G",
            &[
                (3, "non-constant function call: rand"),
                (4, "non-constant function call: rand"),
            ],
        ),
    ];
    for (code, expected) in cases {
        let expected: Vec<(u32, String)> = expected
            .iter()
            .map(|(line, message)| (*line, message.to_string()))
            .collect();
        assert_eq!(errors(code), expected, "{code}");
    }
}

#[test]
fn only_constants_that_read_a_failed_one_are_left_unfolded() {
    let (_, tree) = parse(
        "/datum/a\n\tvar/const/A = sqrt(4)\n\tvar/const/B = A + 1\n\tvar/const/C = 2\n\tvar/const/D = C + 1",
    );
    let a = tree.find("/datum/a").unwrap();
    let folded = |var: &str| a.get_value(var).unwrap().constant.is_some();
    assert!(!folded("A"));
    assert!(!folded("B"));
    assert!(folded("D"));
}
