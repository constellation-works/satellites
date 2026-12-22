//! What a ruleset does with a grant whose path has gone.

#![expect(
    clippy::disallowed_methods,
    reason = "ruleset fixture: makes and removes the directory a grant names"
)]

use std::io::Write as _;

use crate::landlock::{MINIMUM_ABI, PathGrant, Ruleset, Scope, abi, probe};

/// Makes a kernel without the rights a failure rather than a skip.
const REQUIRE: &str = "CW_SANDBOX_REQUIRE_LANDLOCK";

/// A sibling another owner removes between the walk that found it and the
/// ruleset open must not fail the spawn: it grants nothing.
#[test]
fn a_vanished_enumerated_grant_is_skipped_and_reported() {
    let answered = abi();
    if answered < MINIMUM_ABI {
        let detail = format!("a ruleset needs Landlock: {}", probe().detail);
        assert!(
            std::env::var_os(REQUIRE).is_none_or(|value| value != "1"),
            "{REQUIRE}=1: {detail}"
        );
        let _written = writeln!(std::io::stderr(), "SKIP: {detail}");
        return;
    }
    let dir = tempfile::tempdir().expect("temporary root");
    let sibling = dir.path().join(".tmpSibling");
    std::fs::create_dir(&sibling).expect("sibling dir");
    let enumerated = PathGrant::read_tree(sibling.clone()).enumerated();
    std::fs::remove_dir(&sibling).expect("remove the sibling before the ruleset opens");
    let reads = Scope {
        confine_writes: false,
        deny_tcp: false,
    };

    let ruleset = Ruleset::new(&[enumerated], reads)
        .expect("a vanished enumerated grant grants nothing and must be skipped");

    assert_eq!(ruleset.vanished(), [sibling]);
}
