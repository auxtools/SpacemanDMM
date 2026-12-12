use dreamchecker::test_helpers::*;

#[test]
fn var_redec() {
    let code = r##"
/mob
    var/foo

/mob/subtype
    var/foo
"##
    .trim();
    #[rustfmt::skip]
    check_errors_match(code, &[
        (5, 5, "duplicate definition of var/foo"),
    ]);
}

#[rustfmt::skip]
const VAR_FINAL_ERRORS: &[(u32, u16, &str)] = &[
    (5, 9, "/mob/subtype overrides final var \"foo\""),
];

#[test]
fn var_spaceman_final() {
    let code = r##"
/mob
    var/SpacemanDMM_final/foo = 0

/mob/subtype
    foo = 1
"##
    .trim();
    check_errors_match(code, VAR_FINAL_ERRORS);
}

#[test]
fn var_final() {
    let code = r##"
/mob
    var/final/foo = 0

/mob/subtype
    foo = 1
"##
    .trim();
    check_errors_match(code, VAR_FINAL_ERRORS);
}

#[test]
fn var_undecl() {
    let code = r##"
/mob
    var/foo = 0

/mob/proc/test()
    foo++
    bar++
"##
    .trim();
    #[rustfmt::skip]
    check_errors_match(code, &[
        (6, 5, "undefined var: \"bar\""),
    ]);
}

#[test]
fn constant_builtin_vars_raise_no_errors() {
    let code = r##"
/world
    view = 7
    icon_size = 64

/client
    bound_x = 4

/obj/thing
    bound_x = 2

/obj/thing/proc/step()
    x = 1
    loc = null
    src.y = 2
    var/atom/movable/M = src
    M.z = 3
    var/turf/T = loc
    return T.x + world.view + world.cpu
"##
    .trim();
    check_errors_match(code, &[]);
}

#[test]
fn var_redec_builtin() {
    let code = r##"
/obj/subtype
    var/name
"##
    .trim();
    #[rustfmt::skip]
    check_errors_match(code, &[
        (2, 5, "/obj/subtype redeclares var \"name\""),
    ]);
}

#[test]
fn mutable_appearance_may_declare_hidden_image_builtins() {
    let code = r##"
/mutable_appearance
    var/loc = 1
/mutable_appearance/sub
    var/x = 2
"##
    .trim();
    check_errors_match(code, &[]);

    let sub_loc = r##"
/mutable_appearance/sub
    var/loc = 1
    var/alpha = 2
"##
    .trim();
    #[rustfmt::skip]
    check_errors_match(sub_loc, &[
        (3, 15, "/mutable_appearance/sub redeclares var \"alpha\""),
    ]);
}
