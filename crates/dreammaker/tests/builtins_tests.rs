extern crate dreammaker as dm;

use dm::ast::{Expression, Statement, Term};
use dm::{Context, Parser, Preprocessor};
use dm::{objtree::ObjectTree, preprocessor::DefineMap};

fn with_code<F: FnOnce(Context, ObjectTree)>(code: &'static str, f: F) {
    let context = Context::default();
    let path = std::path::PathBuf::from(r"test.dm");
    let pp = Preprocessor::from_buffer(&context, path, code.trim());
    let mut parser = Parser::new(&context, pp);
    parser.enable_procs();
    let tree = parser.parse_object_tree();
    f(context, tree)
}

#[test]
fn check_builtin_types() {
    let ot = ObjectTree::with_builtins();
    assert!(ot.iter_types().count() >= 28);
    for each in ot.iter_types() {
        eprintln!("{:?}", each);
    }
}

#[test]
fn check_builtin_macros() {
    let ot = DefineMap::with_builtins();
    assert!(ot.len() >= 100);
}

#[test]
fn exception_macro_passes_file_and_line() {
    with_code(
        r#"
/proc/test()
    throw EXCEPTION("oops")
"#,
        |context, tree| {
            context.assert_success();
            let proc = tree.root().get_proc("test").unwrap();
            let code = proc.get().code.as_ref().unwrap();
            let Statement::Throw(Expression::Base { term, .. }) = &code[0].elem else {
                panic!("expected throw, got {:?}", code[0].elem);
            };
            let Term::NewPrefab {
                prefab,
                args: Some(args),
            } = &term.elem
            else {
                panic!("expected new /exception(...), got {:?}", term.elem);
            };
            assert_eq!(prefab.path.to_string(), "/exception");
            let args: Vec<_> = args
                .iter()
                .map(|arg| match arg {
                    Expression::Base { term, .. } => term.elem.clone(),
                    other => panic!("unexpected argument {other:?}"),
                })
                .collect();
            assert_eq!(
                args,
                [
                    Term::String("oops".into()),
                    Term::String("test.dm".into()),
                    Term::Int(2),
                ]
            );
        },
    );
}

#[test]
fn types_of_byond_516_declare_their_constant_vars() {
    let tree = ObjectTree::with_builtins();
    for (ty, name) in [("/alist", "vars"), ("/pixloc", "type"), ("/vector", "type")] {
        let decl = tree.find(ty).unwrap().get_var_declaration(name).unwrap();
        assert!(decl.var_type.flags.is_const(), "{ty}/var/{name}");
    }
}

#[test]
fn callee_vars_dreammaker_refuses_to_change_are_constant() {
    let tree = ObjectTree::with_builtins();
    let callee = tree.find("/callee").unwrap();
    for name in ["caller", "category", "desc", "file", "name", "line", "type"] {
        let decl = callee.get_var_declaration(name).unwrap();
        assert!(decl.var_type.flags.is_const(), "/callee/var/{name}");
    }
    for name in ["args", "proc", "src", "usr"] {
        let decl = callee.get_var_declaration(name).unwrap();
        assert!(!decl.var_type.flags.is_const(), "/callee/var/{name}");
    }
}

#[test]
fn world_and_client_vars_dreammaker_refuses_to_change_are_constant() {
    let tree = ObjectTree::with_builtins();
    let constant = |ty: &str, name: &str| {
        let decl = tree.find(ty).unwrap().get_var_declaration(name).unwrap();
        decl.var_type.flags.is_const()
    };
    for name in [
        "area",
        "byond_build",
        "byond_version",
        "cache_lifespan",
        "contents",
        "cpu",
        "host",
        "icon_size",
        "map_cpu",
        "map_format",
        "movement_mode",
        "port",
        "process",
        "reachable",
        "realtime",
        "system_type",
        "tick_usage",
        "timeofday",
        "timezone",
        "turf",
        "url",
        "view",
    ] {
        assert!(constant("/world", name), "/world/var/{name}");
    }
    for name in [
        "address", "fps", "log", "maxx", "name", "status", "tick_lag",
    ] {
        assert!(!constant("/world", name), "/world/var/{name}");
    }
    for name in [
        "address",
        "authenticate",
        "bound_height",
        "bound_width",
        "bound_x",
        "bound_y",
        "bounds",
        "byond_build",
        "byond_version",
        "computer_id",
        "connection",
        "gender",
        "inactivity",
        "timezone",
    ] {
        assert!(constant("/client", name), "/client/var/{name}");
    }
    for name in ["dir", "eye", "mob", "view", "pixel_x", "statpanel"] {
        assert!(!constant("/client", name), "/client/var/{name}");
    }
}

#[test]
fn position_vars_are_constant_on_atoms_but_not_on_movables() {
    with_code("", |_, tree| position_vars_are_constant_in(&tree));
}

fn position_vars_are_constant_in(tree: &ObjectTree) {
    let constant = |ty: &str, name: &str| {
        let decl = tree.find(ty).unwrap().get_var_declaration(name).unwrap();
        decl.var_type.flags.is_const()
    };
    for name in ["loc", "x", "y", "z", "pixloc"] {
        for ty in ["/atom", "/turf", "/area"] {
            assert!(constant(ty, name), "{ty}/var/{name}");
        }
        for ty in ["/atom/movable", "/obj", "/mob"] {
            assert!(!constant(ty, name), "{ty}/var/{name}");
        }
    }
    for ty in ["/atom/movable", "/obj", "/mob"] {
        assert!(constant(ty, "locs"), "{ty}/var/locs");
    }
    let movable = tree.find("/atom/movable").unwrap();
    let atom = tree.find("/atom").unwrap();
    for name in ["loc", "x", "y", "z", "pixloc"] {
        let below = movable.get_var_declaration(name).unwrap();
        let above = atom.get_var_declaration(name).unwrap();
        assert_eq!(below.var_type.type_path, above.var_type.type_path, "{name}");
        assert_eq!(
            below.var_type.flags.is_tmp(),
            above.var_type.flags.is_tmp(),
            "{name}"
        );
    }
}

#[test]
fn constant_builtin_vars_can_still_be_set_on_their_types() {
    with_code(
        r#"
/world
    view = 7
    icon_size = 64
    cache_lifespan = 0
    movement_mode = TILE_MOVEMENT_MODE
    map_format = SIDE_MAP
    turf = /turf/floor
    area = /area/space
/client
    bounds = "16,16"
    bound_x = 4
/turf/floor
/area/space
/obj/thing
    bound_x = 2
"#,
        |context, tree| {
            context.assert_success();
            let world = tree.find("/world").unwrap();
            assert_eq!(
                world.get_value("view").unwrap().constant,
                Some(dm::constants::Constant::Float(7.0))
            );
            assert_eq!(
                tree.find("/client")
                    .unwrap()
                    .get_value("bound_x")
                    .unwrap()
                    .constant,
                Some(dm::constants::Constant::Float(4.0))
            );
        },
    );
}

#[test]
fn icon_size_depends_on_stddef() {
    for older in [false, true] {
        let ctx = Context::default();
        ctx.set_without_icon_size(older);
        let pp = Preprocessor::from_buffer(&ctx, "test.dm".into(), "");
        let tree = Parser::new(&ctx, pp).parse_object_tree();
        let icon = tree.expect("/icon");
        assert_eq!(icon.get_proc("Size").is_some(), !older);
        assert!(icon.get_proc("Width").is_some());
    }
}
