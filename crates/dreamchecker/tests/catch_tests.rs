use dreamchecker::test_helpers::*;

#[test]
fn catch_parameters() {
    let code = r##"
/datum/var/n
/proc/test(datum/a)
    try
    catch(var/e = nosuch)
    try
    catch(a.n)
    try
    catch(undeclared)
"##
    .trim();
    #[rustfmt::skip]
    check_errors_match(code, &[
        (4, 19, "undefined var: \"nosuch\""),
        (8, 11, "undefined var: \"undeclared\""),
    ]);
}
