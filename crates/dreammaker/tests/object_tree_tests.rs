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

fn loop_lines(code: &'static str, pre_1685: bool) -> Vec<u32> {
    let context = Context::default();
    context.set_pre_1685_type_defaults(pre_1685);
    let (context, _) = parse_with(context, code);
    let mut lines: Vec<u32> = context
        .errors()
        .iter()
        .filter(|e| e.description().contains("cross-reference loop"))
        .map(|e| e.location().line)
        .collect();
    lines.sort();
    lines
}

/// Each case with the lines DreamMaker 516.1689 and 515.1637 report.
const CROSS_REFERENCES: &[(&str, &[u32], &[u32])] = &[
    (
        "/datum/b\n    var/w = 1\n    var/v = /datum/b::w",
        &[3],
        &[3],
    ),
    (
        "/datum/b\n    var/v = /datum/b::w\n    var/w = 1",
        &[2],
        &[2],
    ),
    (
        "/datum/b\n    var/w = list(1)\n    var/static/v = list(2, /datum/b::w)",
        &[3],
        &[3],
    ),
    (
        "/datum/b\n    var/w = 1\n    var/global/v = type::w",
        &[3],
        &[3],
    ),
    ("/obj/b\n    var/v = /obj/b::name", &[2], &[2]),
    (
        "/datum/b\n    var/v = /datum/b::f()\n/datum/b/proc/f()",
        &[2],
        &[2],
    ),
    (
        "/datum/a\n    var/w = 1\n/datum/a/b\n    w = 2\n    var/v = /datum/a/b::w",
        &[5],
        &[5],
    ),
    (
        "/datum/a\n    var/w = /datum/b::x\n    var/k = 1\n/datum/b\n    var/x = 1\n    var/v = /datum/a::k",
        &[2, 6],
        &[2, 6],
    ),
    (
        "/datum/a\n    var/v = /datum/b::x\n    var/z = 3\n/datum/b\n    var/x = /datum/c::y\n/datum/c\n    var/y = 1\n    var/q = /datum/a::z",
        &[2, 5, 8],
        &[2, 5, 8],
    ),
    (
        "/datum/b\n    var/w = 1\nvar/const/g = /datum/b::w\n/datum/b/var/v = g",
        &[3, 4],
        &[3, 4],
    ),
    (
        "/datum/b\n    var/w = 1\n    var/static/s = global.g\nvar/g = /datum/b::w",
        &[3, 4],
        &[3, 4],
    ),
    (
        "/datum/a\n    var/v = /datum/a/b::w\n/datum/a/b\n    var/w = 1",
        &[2],
        &[],
    ),
    (
        "/datum/a\n    var/v = /datum/a/b/c::q\n/datum/a/b/c\n    var/q = 1",
        &[2],
        &[],
    ),
    (
        "/datum/x\n    parent_type = /datum/a\n    var/w = 1\n/datum/a\n    var/v = /datum/x::w",
        &[5],
        &[],
    ),
    (
        "/datum/a\n    var/v = /datum/c::w\n/datum/c\n    var/w = /datum/a/b::q\n/datum/a/b\n    var/q = 1",
        &[2, 4],
        &[],
    ),
    (
        "/datum/a\n    var/w = 1\n/datum/a/b\n    var/v = /datum/a::w",
        &[],
        &[],
    ),
    (
        "/datum/a\n    var/w = 1\n/datum/a/b\n    var/v = parent_type::w",
        &[],
        &[],
    ),
    (
        "/datum/a/b\n    var/w = 1\n/datum/a/c\n    var/v = /datum/a/b::w",
        &[],
        &[],
    ),
    (
        "/datum/a/b\n    parent_type = /datum/c\n    var/w = 1\n/datum/a\n    var/v = /datum/a/b::w\n/datum/c",
        &[],
        &[],
    ),
    (
        "/datum/a\n    var/v = /datum/c::w\n    var/k = 1\n/datum/c\n    var/w = 1\n/datum/c/d\n    var/z = /datum/a::k",
        &[],
        &[],
    ),
    ("/datum/b\n    var/w = 1\nvar/g = /datum/b::w", &[], &[]),
    (
        "/datum/g\n    var/const/K = 5\n    var/v = G.K\nvar/datum/g/G",
        &[],
        &[],
    ),
    (
        "/datum/b\n    var/w = 1\n/datum/b/proc/f(x = /datum/b::w)\n    var/static/s = /datum/b::w",
        &[],
        &[],
    ),
    (
        "var/a = /datum/b::w\n/datum/b\n    var/w = 1\n    var/v = list(a = 2)",
        &[],
        &[],
    ),
];

#[test]
fn reads_in_defaults_that_need_each_other_first_are_errors() {
    for &(code, from_1685, before_1685) in CROSS_REFERENCES {
        assert_eq!(
            loop_lines(code, false),
            from_1685,
            "516.1685 and later:\n{code}"
        );
        assert_eq!(
            loop_lines(code, true),
            before_1685,
            "before 516.1685:\n{code}"
        );
    }
}

fn context_for_build(
    pre_516: bool,
    legacy_movable_image: bool,
    image_derived_ma: bool,
    ma_no_procs: bool,
) -> Context {
    let context = Context::default();
    context.set_pre_516_builtins(pre_516);
    context.set_legacy_movable_image_builtins(legacy_movable_image);
    context.set_image_derived_mutable_appearance(image_derived_ma);
    context.set_mutable_appearance_without_builtin_procs(ma_no_procs);
    context
}

#[test]
fn build_independent_and_516_builtins_match_dreammaker() {
    let (_, tree_516) = parse("");
    let (_, tree_515) = parse_pre_516("");

    for tree in [&tree_516, &tree_515] {
        let image = tree.expect("/image");
        assert!(image.get_var_declaration("vis_flags").is_none());
        assert!(image.get_var_declaration("vis_locs").is_none());
        assert!(image.get_var_declaration("contents").is_some());
        assert_eq!(
            image
                .get_var_declaration("verbs")
                .unwrap()
                .var_type
                .type_path
                .to_string(),
            "/list"
        );
        assert!(image.get_proc("Bump").is_some());
        assert!(image.get_proc("Move").is_some());

        let dm_filter = tree.expect("/dm_filter");
        for missing in ["blend_mode", "density", "factor", "threshold", "transform"] {
            assert!(
                dm_filter.get_var_declaration(missing).is_none(),
                "/dm_filter/{missing}"
            );
        }
        for present in [
            "x",
            "y",
            "icon",
            "render_source",
            "flags",
            "size",
            "offset",
            "alpha",
            "color",
            "space",
            "repeat",
            "radius",
            "falloff",
        ] {
            assert!(
                dm_filter.get_var_declaration(present).is_some(),
                "/dm_filter/{present}"
            );
        }

        assert!(
            tree.expect("/client")
                .get_var_declaration("pixel_step_size")
                .is_some()
        );
        assert!(
            tree.expect("/world")
                .get_var_declaration("channel")
                .is_some()
        );
    }

    assert!(tree_516.expect("/alist").get_proc("RemoveAll").is_some());
    for proc_name in ["Copy", "Interpolate", "Normalize"] {
        assert!(
            tree_516.expect("/pixloc").get_proc(proc_name).is_some(),
            "/pixloc/{proc_name}"
        );
    }
    assert!(tree_516.expect("/vector").get_proc("Copy").is_some());
    let invis = tree_516
        .expect("/callee")
        .get_var_declaration("invisibility")
        .expect("/callee/invisibility");
    assert!(invis.var_type.flags.is_const());
}

#[test]
fn image_and_mutable_appearance_builtins_vary_by_build() {
    let legacy_vars = [
        "bounds",
        "bound_x",
        "bound_y",
        "bound_width",
        "bound_height",
        "locs",
        "step_size",
        "step_x",
        "step_y",
    ];
    let legacy_procs = [
        "Click",
        "Cross",
        "Crossed",
        "DblClick",
        "Enter",
        "Entered",
        "Exit",
        "Exited",
        "MouseDown",
        "MouseDrag",
        "MouseDrop",
        "MouseEntered",
        "MouseExited",
        "MouseMove",
        "MouseUp",
        "MouseWheel",
        "Stat",
        "Uncross",
        "Uncrossed",
    ];
    let image_only_vars = ["contents", "loc", "x", "y", "z"];
    let ma_procs = ["New", "Del", "Read", "Topic", "Write", "Bump", "Move"];

    let (_, tree_1637) = parse_with(context_for_build(true, true, true, false), "");
    let (_, tree_1638) = parse_with(context_for_build(true, false, true, false), "");
    let (_, tree_1643) = parse_with(context_for_build(true, false, false, true), "");
    let (_, tree_1644) = parse_with(context_for_build(true, false, false, false), "");
    let (_, tree_516) = parse_with(context_for_build(false, false, false, false), "");

    for (label, tree) in [
        ("1637", &tree_1637),
        ("1638", &tree_1638),
        ("1643", &tree_1643),
        ("1644", &tree_1644),
        ("516", &tree_516),
    ] {
        assert_eq!(parent(tree, "/mutable_appearance"), "/image", "{label}");
        assert!(
            tree.expect("/image")
                .get_var_declaration("vis_flags")
                .is_none(),
            "{label}"
        );
    }

    // 515.1637: legacy movable vars and atom procs on /image and /mutable_appearance
    for ty in ["/image", "/mutable_appearance"] {
        let t = tree_1637.expect(ty);
        for var in legacy_vars {
            assert!(t.get_var_declaration(var).is_some(), "1637 {ty}/{var}");
        }
        assert!(
            t.get_var_declaration("locs")
                .unwrap()
                .var_type
                .flags
                .is_const()
        );
        for proc_name in legacy_procs {
            assert!(t.get_proc(proc_name).is_some(), "1637 {ty}/{proc_name}");
        }
    }
    for (label, tree) in [
        ("1638", &tree_1638),
        ("1643", &tree_1643),
        ("1644", &tree_1644),
        ("516", &tree_516),
    ] {
        for ty in ["/image", "/mutable_appearance"] {
            let t = tree.expect(ty);
            for var in legacy_vars {
                assert!(t.get_var_declaration(var).is_none(), "{label} {ty}/{var}");
            }
            for proc_name in legacy_procs {
                assert!(t.get_proc(proc_name).is_none(), "{label} {ty}/{proc_name}");
            }
        }
    }

    // 515.1637..=1642: /mutable_appearance inherits /image's loc/x/y/z/contents, no vis_flags/vis_locs
    for (label, tree) in [("1637", &tree_1637), ("1638", &tree_1638)] {
        let ma = tree.expect("/mutable_appearance");
        for var in image_only_vars {
            assert!(ma.get_var_declaration(var).is_some(), "{label} ma/{var}");
        }
        for var in ["vis_flags", "vis_locs", "pixloc"] {
            assert!(ma.get_var_declaration(var).is_none(), "{label} ma/{var}");
        }
        for proc_name in ma_procs {
            assert!(ma.get_proc(proc_name).is_some(), "{label} ma/{proc_name}");
        }
    }

    // 515.1643+: /mutable_appearance drops loc/x/y/z/contents and gains vis_flags/vis_locs
    for (label, tree) in [
        ("1643", &tree_1643),
        ("1644", &tree_1644),
        ("516", &tree_516),
    ] {
        let ma = tree.expect("/mutable_appearance");
        for var in image_only_vars {
            assert!(ma.get_var_declaration(var).is_none(), "{label} ma/{var}");
        }
        assert!(ma.get_var_declaration("vis_flags").is_some(), "{label}");
        assert_eq!(
            ma.get_var_declaration("vis_locs")
                .unwrap()
                .var_type
                .type_path
                .to_string(),
            "/list",
            "{label}"
        );
        assert!(ma.get_var_declaration("alpha").is_some(), "{label}");
    }

    // 515.1643 omits built-in procs on /mutable_appearance; 515.1644+ restores them
    for proc_name in ma_procs {
        assert!(
            tree_1643
                .expect("/mutable_appearance")
                .get_proc(proc_name)
                .is_none(),
            "1643 ma/{proc_name}"
        );
        assert!(
            tree_1644
                .expect("/mutable_appearance")
                .get_proc(proc_name)
                .is_some(),
            "1644 ma/{proc_name}"
        );
        assert!(
            tree_516
                .expect("/mutable_appearance")
                .get_proc(proc_name)
                .is_some(),
            "516 ma/{proc_name}"
        );
    }

    // pixloc on /mutable_appearance is 516-only and writable
    assert!(
        tree_1644
            .expect("/mutable_appearance")
            .get_var_declaration("pixloc")
            .is_none()
    );
    let ma_pixloc = tree_516
        .expect("/mutable_appearance")
        .get_var_declaration("pixloc")
        .expect("516 ma/pixloc");
    assert!(!ma_pixloc.var_type.flags.is_const());
    assert_eq!(ma_pixloc.var_type.type_path.to_string(), "/pixloc");
    assert!(
        tree_516
            .expect("/image")
            .get_var_declaration("pixloc")
            .is_none()
    );
}

#[test]
fn mutable_appearance_keeps_user_inheritance_from_image_and_datum() {
    let code = "
/datum/var/from_datum = 1
/datum/proc/p_datum()
/image/var/from_image = 2
/image/proc/p_image()
/image/layer = 10
/mutable_appearance/sub
";
    for (label, ctx) in [
        ("1643", context_for_build(true, false, false, true)),
        ("1644", context_for_build(true, false, false, false)),
        ("516", context_for_build(false, false, false, false)),
    ] {
        let (ctx, tree) = parse_with(ctx, code);
        assert_eq!(errors(&ctx), Vec::<String>::new(), "{label}");
        let sub = tree.expect("/mutable_appearance/sub");
        assert!(sub.get_var_declaration("from_datum").is_some(), "{label}");
        assert!(sub.get_var_declaration("from_image").is_some(), "{label}");
        assert!(sub.get_proc("p_datum").is_some(), "{label}");
        assert!(sub.get_proc("p_image").is_some(), "{label}");
        assert!(sub.get_var_declaration("loc").is_none(), "{label}");
        assert_eq!(
            sub.get_value("layer").unwrap().constant,
            Some(dm::constants::Constant::Float(10.0)),
            "{label}"
        );
    }

    // Declaring /mutable_appearance/proc/New is allowed on 515.1643 and an error on 515.1644+.
    let new_code = "/mutable_appearance/proc/New()\n";
    let (ctx_1643, _) = parse_with(context_for_build(true, false, false, true), new_code);
    assert_eq!(errors(&ctx_1643), Vec::<String>::new());
    let (ctx_1644, _) = parse_with(context_for_build(true, false, false, false), new_code);
    assert_eq!(errors(&ctx_1644), ["1: duplicate definition of proc/New"]);

    // Overriding /image/New or /image/Bump does not expose them on /mutable_appearance in 515.1643,
    // while global built-in procs such as abs() remain visible.
    let img_new = "/image/New()\n/image/Bump()\n";
    let (_, tree_1643) = parse_with(context_for_build(true, false, false, true), img_new);
    let ma_1643 = tree_1643.expect("/mutable_appearance");
    assert!(ma_1643.get_proc("New").is_none());
    assert!(ma_1643.get_proc("Bump").is_none());
    assert!(ma_1643.get_proc("abs").is_some_and(|p| p.ty().is_root()));
    assert!(ma_1643.get_proc_declaration("abs").is_some());
}

#[test]
fn hidden_builtins_do_not_leak_into_constant_evaluation() {
    let code = "
var/const/x = 42
/datum/var/const/custom = 1
/image
    x = 5
    custom = 2
/mutable_appearance
    var/from_global = x
    var/from_user = custom
/mutable_appearance/sub
    var/sub_global = x
    var/sub_user = custom
";
    let (ctx, tree) = parse(code);
    assert_eq!(errors(&ctx), Vec::<String>::new());
    let ma = tree.expect("/mutable_appearance");
    let sub = tree.expect("/mutable_appearance/sub");
    assert_eq!(
        ma.get_value("from_global").unwrap().constant,
        Some(dm::constants::Constant::Float(42.0))
    );
    assert_eq!(
        sub.get_value("sub_global").unwrap().constant,
        Some(dm::constants::Constant::Float(42.0))
    );
    assert_eq!(
        ma.get_value("from_user").unwrap().constant,
        Some(dm::constants::Constant::Float(2.0))
    );
    assert_eq!(
        sub.get_value("sub_user").unwrap().constant,
        Some(dm::constants::Constant::Float(2.0))
    );
    assert_eq!(
        ma.get_value("x").unwrap().constant,
        Some(dm::constants::Constant::Float(42.0))
    );
    assert_eq!(
        ma.get_value("custom").unwrap().constant,
        Some(dm::constants::Constant::Float(2.0))
    );

    let no_global = "
/image
    x = 5
/mutable_appearance
    var/v = x
";
    let (ctx, tree) = parse(no_global);
    assert_eq!(errors(&ctx), ["4: unknown variable: x"]);
    assert!(tree.expect("/mutable_appearance").get_value("x").is_none());
}
