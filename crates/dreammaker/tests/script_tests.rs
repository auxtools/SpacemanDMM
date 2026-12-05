extern crate dreammaker as dm;

use std::path::PathBuf;

use dm::Preprocessor;

#[test]
fn scripts_in_include_order() {
    let context = dm::Context::default();
    let mut preprocessor = Preprocessor::from_buffer(
        &context,
        "tests/root.dme".into(),
        "#include \"scripts/a.dms\"\n#if 0\n#include \"scripts/c.dms\"\n#endif\n#include \"scripts/b.dms\"\n",
    );
    preprocessor.by_ref().count();
    context.assert_success();
    assert_eq!(
        preprocessor.scripts(),
        [
            PathBuf::from("tests/scripts/a.dms"),
            PathBuf::from("tests/scripts/b.dms"),
        ],
    );
}
