extern crate dreammaker as dm;

use dm::Preprocessor;
use dm::constants::Constant;
use dm::objtree::ObjectTree;
use dm::*;

fn with_code<F: FnOnce(Context, ObjectTree)>(code: &'static str, f: F) {
    let context = Context::default();
    let path = std::path::PathBuf::from(r"test.dm");
    let pp = Preprocessor::from_buffer(&context, path, code.trim());
    let mut parser = Parser::new(&context, pp);
    parser.enable_procs();
    let tree = parser.parse_object_tree();
    f(context, tree)
}

fn folded(tree: &ObjectTree, var: &str) -> Option<String> {
    let value = tree.find("/obj").unwrap().get_value(var).unwrap();
    match value.constant.as_ref()? {
        Constant::Prefab(pop) => Some(pop.path.to_string()),
        other => panic!("{var} folded to {other}, which is not a path"),
    }
}

fn assert_no_errors(context: &Context) {
    let errors = context.errors();
    let errors: Vec<_> = errors
        .iter()
        .filter(|e| e.severity() == Severity::Error)
        .map(|e| e.description().to_owned())
        .collect();
    assert!(errors.is_empty(), "unexpected errors: {errors:?}");
}

// The expected paths match DreamMaker in BYOND 515.1637 and 516.1689.

#[test]
fn names_the_type_that_defines_the_proc() {
    with_code(
        "
/datum/proc/foo()
/datum/a/foo()
/datum/a/b
/obj/var/declared = /datum::foo()
/obj/var/overridden = /datum/a::foo()
/obj/var/inherited_override = /datum/a/b::foo()
/obj/var/inherited_declaration = /datum/a::bar()
/datum/proc/bar()
",
        |context, tree| {
            assert_no_errors(&context);
            assert_eq!(
                folded(&tree, "declared").as_deref(),
                Some("/datum/proc/foo")
            );
            assert_eq!(folded(&tree, "overridden").as_deref(), Some("/datum/a/foo"));
            assert_eq!(
                folded(&tree, "inherited_override").as_deref(),
                Some("/datum/a/foo")
            );
            assert_eq!(
                folded(&tree, "inherited_declaration").as_deref(),
                Some("/datum/proc/bar")
            );
        },
    );
}

#[test]
fn names_the_last_definition() {
    with_code(
        "
/datum/c/qux()
/datum/c/proc/qux()
/datum/c/proc/baz()
/datum/c/baz()
/datum/c/baz()
/datum/e/proc/first()
/datum/e/qux()
/datum/e/proc/qux()
/obj/var/two_overrides = /datum/c::baz()
/obj/var/override_before_only_declaration = /datum/c::qux()
/obj/var/override_before_later_declaration = /datum/e::qux()
",
        |context, tree| {
            assert_no_errors(&context);
            // The second override is last, and no path names it.
            assert_eq!(folded(&tree, "two_overrides"), None);
            // The declaration takes the place of the type's first `proc`
            // declaration, which here is itself.
            assert_eq!(
                folded(&tree, "override_before_only_declaration").as_deref(),
                Some("/datum/c/proc/qux")
            );
            // Here it takes the place of `first`, before the override.
            assert_eq!(
                folded(&tree, "override_before_later_declaration").as_deref(),
                Some("/datum/e/qux")
            );
        },
    );
}

#[test]
fn stddef_proc_blocks_come_first() {
    with_code(
        "
/mob/foo()
/mob/proc/foo()
/sound/foo()
/sound/proc/foo()
/obj/var/mob_foo = /mob::foo()
/obj/var/sound_foo = /sound::foo()
",
        |context, tree| {
            assert_no_errors(&context);
            assert_eq!(folded(&tree, "mob_foo").as_deref(), Some("/mob/proc/foo"));
            assert_eq!(folded(&tree, "sound_foo").as_deref(), Some("/sound/foo"));
        },
    );
}

#[test]
fn verbs_resolve_to_an_override() {
    with_code(
        "
/mob/verb/v2()
/mob/v2()
/mob/sub
/obj/var/verb_override = /mob::v2()
/obj/var/inherited_verb_override = /mob/sub::v2()
",
        |context, tree| {
            assert_no_errors(&context);
            assert_eq!(folded(&tree, "verb_override").as_deref(), Some("/mob/v2"));
            assert_eq!(
                folded(&tree, "inherited_verb_override").as_deref(),
                Some("/mob/v2")
            );
        },
    );
}

#[test]
fn verb_without_override_is_an_error() {
    with_code(
        "
/mob/verb/v1()
/obj/var/no_override = /mob::v1()
",
        |context, tree| {
            let errors = context.errors();
            let errors: Vec<_> = errors.iter().map(|e| e.description()).collect();
            assert_eq!(
                errors,
                ["bad proc reference: v1 is a verb with no override on /mob"]
            );
            assert_eq!(folded(&tree, "no_override"), None);
        },
    );
}

#[test]
fn a_later_override_is_left_unfolded() {
    with_code(
        "
/datum/proc/foo()
/datum/foo()
/datum/foo()
/obj/var/reference = /datum::foo()
/obj/var/in_list = list(/datum::foo())
/mob/var/read = /obj::reference
",
        |context, tree| {
            assert_no_errors(&context);
            for (ty, var) in [("/obj", "reference"), ("/obj", "in_list"), ("/mob", "read")] {
                let value = tree.find(ty).unwrap().get_value(var).unwrap();
                assert_eq!(value.constant, None, "{var} folded");
                assert!(value.evaluation_failed, "{var} not marked as failed");
            }
            let hints: Vec<_> = context
                .errors()
                .iter()
                .filter(|e| e.severity() == Severity::Hint)
                .map(|e| e.location().line)
                .collect();
            // Only the vars that name the proc report it, not their readers.
            assert_eq!(hints, [4, 5]);
        },
    );
}

#[test]
fn folded_reference_propagates_through_type_vars() {
    with_code(
        "
/datum/proc/foo()
/datum/a/foo()
/datum/a/b
/area/var/const/reference = /datum/a/b::foo()
/obj/var/read = /area::reference
",
        |context, tree| {
            assert_no_errors(&context);
            assert_eq!(folded(&tree, "read").as_deref(), Some("/datum/a/foo"));
        },
    );
}

#[test]
fn built_in_procs_need_an_override() {
    with_code(
        "
/mob/Login()
/obj/var/overridden = /mob::Login()
/obj/var/not_overridden = /mob::Logout()
/obj/var/inherited = /turf::Click()
",
        |context, tree| {
            let errors = context.errors();
            let errors: Vec<_> = errors.iter().map(|e| e.description()).collect();
            assert_eq!(
                errors,
                [
                    "bad proc reference: Logout is a built-in proc with no override on /mob",
                    "bad proc reference: Click is a built-in proc with no override on /atom",
                ]
            );
            assert_eq!(folded(&tree, "overridden").as_deref(), Some("/mob/Login"));
            assert_eq!(folded(&tree, "not_overridden"), None);
            assert_eq!(folded(&tree, "inherited"), None);
        },
    );
}

#[test]
fn a_verb_needs_an_override_on_the_type_that_defines_it() {
    with_code(
        "
/mob/verb/vp()
/mob/sub/vp()
/mob/verb/vq()
/mob/other
/obj/var/subtype_override = /mob/sub::vp()
/obj/var/parent_without_override = /mob::vp()
/obj/var/inherited_without_override = /mob/other::vq()
",
        |context, tree| {
            let errors = context.errors();
            let errors: Vec<_> = errors.iter().map(|e| e.description()).collect();
            assert_eq!(
                errors,
                [
                    "bad proc reference: vp is a verb with no override on /mob",
                    "bad proc reference: vq is a verb with no override on /mob",
                ]
            );
            assert_eq!(
                folded(&tree, "subtype_override").as_deref(),
                Some("/mob/sub/vp")
            );
        },
    );
}

#[test]
fn only_declarations_of_the_same_kind_move_a_declaration() {
    // An earlier `verb` declaration does not move a `proc` declaration.
    with_code(
        "
/datum/e/verb/first()
/datum/e/qux()
/datum/e/proc/qux()
/obj/var/qux = /datum/e::qux()
",
        |context, tree| {
            assert_no_errors(&context);
            assert_eq!(folded(&tree, "qux").as_deref(), Some("/datum/e/proc/qux"));
        },
    );
}

#[test]
fn stddef_proc_blocks_with_the_declaration_first() {
    with_code(
        "
/sound/proc/bar()
/sound/bar()
/icon/baz()
/icon/proc/baz()
/obj/var/sound_bar = /sound::bar()
/obj/var/icon_baz = /icon::baz()
",
        |context, tree| {
            assert_no_errors(&context);
            assert_eq!(folded(&tree, "sound_bar").as_deref(), Some("/sound/bar"));
            assert_eq!(folded(&tree, "icon_baz").as_deref(), Some("/icon/baz"));
        },
    );
}

#[test]
fn order_follows_includes() {
    // The declaration comes first in parse order, although the file that
    // includes it has the lower file ID.
    let context = Context::default();
    let mut pp = Preprocessor::from_buffer(
        &context,
        "world.dme".into(),
        "/datum/t/foo()\n/obj/var/foo = /datum/t::foo()\n",
    );
    pp.push_file("b.dm".into(), std::io::Cursor::new("/datum/t/proc/foo()\n"))
        .unwrap();
    let mut parser = Parser::new(&context, pp);
    parser.enable_procs();
    let tree = parser.parse_object_tree();
    assert_no_errors(&context);
    assert_eq!(folded(&tree, "foo").as_deref(), Some("/datum/t/foo"));
}
