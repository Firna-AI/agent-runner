//! Verify that agent processes do not inherit GitHub logins.

use std::ffi::OsStr;

use super::{allowed, assignments, file_environment};

#[test]
fn excludes_github_logins_from_inherited_and_file_environment() {
    let source = "export GH_TOKEN=fixture\nGITHUB_TOKEN='fixture'\n\
                  GH_ENTERPRISE_TOKEN=fixture\nGITHUB_ENTERPRISE_TOKEN=fixture\n\
                  FIXTURE_FLAG=kept\n";
    for (name, _) in assignments(source).take(4) {
        assert!(!allowed(OsStr::new(name)), "{name}");
    }
    assert_eq!(
        file_environment(source, allowed).collect::<Vec<_>>(),
        [("FIXTURE_FLAG", "kept")]
    );
}
