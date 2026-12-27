//! Checks that the read-only migration guidance keeps the two refusal cases distinct.

#[test]
fn read_only_migration_guidance_distinguishes_the_two_refusals() {
    let readme = include_str!("../README.md");
    assert!(
        readme.contains("A writer can return")
            && readme.contains("`ReadOnly` while both sidecars are still usable;"),
        "README must explain strict reads after writer refusal when sidecars remain usable"
    );
    assert!(
        readme.contains("read_snapshot` returned `ReadOnly` because a sidecar is")
            && readme.contains("read_strict` refuses it too."),
        "README must explain strict-read refusal for a missing-sidecar snapshot refusal"
    );
}
