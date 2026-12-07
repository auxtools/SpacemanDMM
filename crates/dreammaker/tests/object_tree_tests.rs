extern crate dreammaker as dm;

use dm::objtree::ObjectTree;
use dm::preprocessor::Preprocessor;
use dm::{Context, Parser};

fn parse(code: &'static str) -> (Context, ObjectTree) {
    let context = Context::default();
    let pp = Preprocessor::from_buffer(&context, "test.dm".into(), code.trim());
    let mut parser = Parser::new(&context, pp);
    parser.enable_procs();
    let tree = parser.parse_object_tree();
    (context, tree)
}

fn errors(context: &Context) -> Vec<String> {
    context
        .errors()
        .iter()
        .filter(|e| e.severity() == dm::Severity::Error)
        .map(|e| format!("{}: {}", e.location().line, e.description()))
        .collect()
}

fn parent(tree: &ObjectTree, path: &str) -> String {
    tree.expect(path).parent_type().unwrap().path.clone()
}

#[test]
fn a_parent_type_cycle_is_reported_on_its_first_parent_type() {
    let (context, tree) = parse(
        "
/b
    parent_type = /c
/c
    parent_type = /a
/a
    parent_type = /b
/d
    parent_type = /a
",
    );
    assert_eq!(errors(&context), ["2: cyclic parent type for /b: /c"]);
    assert_eq!(parent(&tree, "/b"), "/datum");
    assert_eq!(parent(&tree, "/a"), "/b");
    assert_eq!(parent(&tree, "/d"), "/a");
}

#[test]
fn a_type_cannot_be_its_own_parent_type() {
    let (context, tree) = parse(
        "
/datum/x
    parent_type = /datum/x
",
    );
    assert_eq!(
        errors(&context),
        ["2: cyclic parent type for /datum/x: /datum/x"]
    );
    assert_eq!(parent(&tree, "/datum/x"), "/datum");
}

#[test]
fn a_cycle_through_a_path_child_falls_back_to_the_path_parent() {
    let (context, tree) = parse(
        "
/datum/x
    parent_type = /datum/x/y
    var/v = 1
/datum/x/y
    v = 2
",
    );
    assert_eq!(
        errors(&context),
        ["2: cyclic parent type for /datum/x: /datum/x/y"]
    );
    assert_eq!(parent(&tree, "/datum/x"), "/datum");
    assert_eq!(parent(&tree, "/datum/x/y"), "/datum/x");
}

#[test]
fn a_cycle_through_a_built_in_parent_is_reported_on_the_code() {
    let (context, tree) = parse(
        "
/atom/movable
    parent_type = /obj
",
    );
    assert_eq!(
        errors(&context),
        ["2: cyclic parent type for /atom/movable: /obj"]
    );
    assert_eq!(parent(&tree, "/atom/movable"), "/atom");
    assert_eq!(parent(&tree, "/obj"), "/atom/movable");
}

#[test]
fn parent_types_without_a_cycle_are_kept() {
    let (context, tree) = parse(
        "
/atom/movable
    parent_type = /turf
/datum/q/x
    parent_type = /datum/y
/datum/y
",
    );
    assert_eq!(errors(&context), Vec::<String>::new());
    assert_eq!(parent(&tree, "/atom/movable"), "/turf");
    assert_eq!(parent(&tree, "/datum/q/x"), "/datum/y");
}

#[test]
fn world_parent_type_is_accepted_and_ignored() {
    let (context, tree) = parse(
        "
/world
    parent_type = /datum
",
    );
    assert_eq!(errors(&context), Vec::<String>::new());
    assert!(tree.expect("/world").parent_type().unwrap().is_root());
}

#[test]
fn parent_type_on_list_and_savefile_is_refused() {
    let (context, _) = parse(
        "
/list
    parent_type = /datum
/savefile
    parent_type = /datum
",
    );
    assert_eq!(
        errors(&context),
        [
            "2: not allowed to change /list/parent_type",
            "4: not allowed to change /savefile/parent_type",
        ]
    );
}
