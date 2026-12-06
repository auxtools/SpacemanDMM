extern crate dreammaker as dm;

use dm::Preprocessor;
use dm::objtree::ObjectTree;
use dm::*;

fn parse(context: &Context, pp: Preprocessor) -> ObjectTree {
    let mut parser = Parser::new(context, pp);
    parser.enable_procs();
    parser.parse_object_tree()
}

fn first_named(tree: &ObjectTree, path: &str) -> Option<u32> {
    tree.find(path).unwrap().get().first_named
}

#[test]
fn definitions_name_types_in_order() {
    let context = Context::default();
    let pp = Preprocessor::from_buffer(
        &context,
        "test.dm".into(),
        "
/proc/mentions()
    var/obj/typed = new /zz
    return typed
/datum/var/mob/typed_var
/zb/sub/var/x
/obj/var/y
/za
/zz
"
        .trim(),
    );
    let tree = parse(&context, pp);
    // Mentions in code and var types name no type.
    assert_eq!(first_named(&tree, "/mob"), None);
    // A path names each type along it, built-in or not.
    assert_eq!(first_named(&tree, "/datum"), Some(0));
    assert_eq!(first_named(&tree, "/zb"), Some(1));
    assert_eq!(first_named(&tree, "/zb/sub"), Some(2));
    assert_eq!(first_named(&tree, "/obj"), Some(3));
    assert_eq!(first_named(&tree, "/za"), Some(4));
    assert_eq!(first_named(&tree, "/zz"), Some(5));
    assert_eq!(first_named(&tree, "/atom"), None);
}

#[test]
fn order_follows_includes() {
    // The included file's definitions come first in parse order, although
    // it has the higher file ID.
    let context = Context::default();
    let mut pp = Preprocessor::from_buffer(&context, "world.dme".into(), "/za\n");
    pp.push_file("b.dm".into(), std::io::Cursor::new("/zb\n"))
        .unwrap();
    let tree = parse(&context, pp);
    assert_eq!(first_named(&tree, "/zb"), Some(0));
    assert_eq!(first_named(&tree, "/za"), Some(1));
}
