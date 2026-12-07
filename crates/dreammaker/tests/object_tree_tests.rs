extern crate dreammaker as dm;

use dm::objtree::ObjectTree;
use dm::preprocessor::Preprocessor;
use dm::{Context, Parser};

fn parse(code: &'static str) -> (Context, ObjectTree) {
    parse_with(Context::default(), code)
}

fn parse_pre_516(code: &'static str) -> (Context, ObjectTree) {
    let context = Context::default();
    context.set_pre_516_builtins(true);
    parse_with(context, code)
}

fn parse_with(context: Context, code: &'static str) -> (Context, ObjectTree) {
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

fn sorted_errors(context: &Context) -> Vec<String> {
    let mut errors = errors(context);
    errors.sort_by_key(|e| e.split(':').next().unwrap().parse::<u32>().unwrap());
    errors
}

fn notes(context: &Context, description: &str) -> Vec<String> {
    let errors = context.errors();
    let error = errors
        .iter()
        .find(|e| e.description() == description)
        .unwrap();
    error
        .notes()
        .iter()
        .map(|n| {
            let at = n.location();
            let place = if at.is_builtins() {
                "builtins".to_owned()
            } else {
                at.line.to_string()
            };
            format!("{place}: {}", n.description())
        })
        .collect()
}

#[test]
fn declarations_repeated_from_a_parent_type_are_errors() {
    let (context, _) = parse(
        "
/datum/a/b/var/early
/datum/a/var/early
/datum/a/var/late
/datum/a/b/c/var/late
/datum/a/proc/p()
/datum/a/b/proc/p()
/datum/a/b/verb/q()
/datum/a/proc/q()
/datum/a/var/static/s
/datum/a/b/var/s
/zz/var/r
/datum/var/r
/datum/y/var/t
/datum/x
    parent_type = /datum/y
    var/t
",
    );
    assert_eq!(
        sorted_errors(&context),
        [
            "1: duplicate definition of var/early",
            "4: duplicate definition of var/late",
            "6: duplicate definition of proc/p",
            "7: duplicate definition of verb/q",
            "10: duplicate definition of var/s",
            "11: duplicate definition of var/r",
            "16: duplicate definition of var/t",
        ]
    );
    assert_eq!(
        notes(&context, "duplicate definition of var/early"),
        ["2: previous definition"]
    );
    assert_eq!(
        notes(&context, "duplicate definition of verb/q"),
        ["8: previous definition"]
    );
}

#[test]
fn a_proc_declared_again_below_a_built_in_proc_is_an_error() {
    let (context, _) = parse(
        "
/datum/zd/proc/Read()
/obj/verb/Click()
",
    );
    assert_eq!(
        sorted_errors(&context),
        [
            "1: duplicate definition of proc/Read",
            "2: duplicate definition of verb/Click",
        ]
    );
    assert_eq!(
        notes(&context, "duplicate definition of proc/Read"),
        ["builtins: previous definition"]
    );
}

#[test]
fn declarations_that_do_not_repeat_a_parent_types_are_allowed() {
    let (context, _) = parse(
        "
/datum/a/var/v
/datum/b/var/v
/obj/var/m
/mob/var/m
/datum/a/var/n
/datum/a/c/proc/n()
/var/g
/datum/var/g
/proc/h()
/datum/proc/h()
/client/var/c
/datum/var/c
/datum/y
/datum/q/var/u
/datum/q/x
    parent_type = /datum/y
    var/u
/datum/proc/Click()
/atom/var/step_x
/obj/zz/var/name
/datum/a/proc/o()
/datum/a/c/o()
",
    );
    assert_eq!(errors(&context), Vec::<String>::new());
}

#[test]
fn builds_before_516_have_none_of_its_built_ins() {
    let code = "
/proc/lerp(a, b, t)
    return a
/alist/var/static/v0 = 0
/atom/movable/var/pixloc
";
    let (context, tree) = parse_pre_516(code);
    assert_eq!(errors(&context), Vec::<String>::new());
    assert_eq!(parent(&tree, "/alist"), "/datum");
    for (ty, var) in [
        ("/atom", "pixloc"),
        ("/atom", "icon_w"),
        ("/image", "icon_z"),
        ("/sound", "atom"),
        ("/sound", "transform"),
    ] {
        assert!(
            tree.expect(ty).get_var_declaration(var).is_none(),
            "{ty}/{var}"
        );
    }
    assert!(
        !tree
            .expect("/atom/movable")
            .get_var_declaration("pixloc")
            .unwrap()
            .location
            .is_builtins()
    );
    for path in ["/callee", "/pixloc", "/vector"] {
        assert!(tree.find(path).is_none(), "{path}");
    }
    for name in ["sign", "astype", "bound_pixloc", "values_sum", "vector"] {
        assert!(tree.root().get_proc(name).is_none(), "{name}");
    }

    let (context, tree) = parse(code);
    assert_eq!(errors(&context), ["1: duplicate definition of proc/lerp"]);
    assert!(tree.expect("/alist").parent_type().unwrap().is_root());
}

#[test]
fn bounds_and_vis_flags_are_not_built_into_atom() {
    let (_, tree) = parse("");
    let declared_on = |ty: &str, var: &str| {
        tree.expect(ty)
            .get_var_declaration(var)
            .map(|d| d.ty().path.clone())
    };
    assert_eq!(declared_on("/atom", "bounds"), None);
    assert_eq!(declared_on("/turf", "bounds"), None);
    assert_eq!(
        declared_on("/obj", "bounds").as_deref(),
        Some("/atom/movable")
    );
    assert_eq!(declared_on("/atom", "vis_flags"), None);
    assert_eq!(declared_on("/area", "vis_flags"), None);
    assert_eq!(declared_on("/turf", "vis_flags").as_deref(), Some("/turf"));
    assert_eq!(
        declared_on("/mob", "vis_flags").as_deref(),
        Some("/atom/movable")
    );
}
