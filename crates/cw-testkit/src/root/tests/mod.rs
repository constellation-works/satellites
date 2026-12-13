//! Parent ownership and mode policy.

use super::trusted_parent;

#[test]
fn ownership_is_required_even_for_private_and_sticky_parents() {
    for mode in [0o700, 0o755, 0o1777] {
        assert!(!trusted_parent(42, mode, 0));
        assert!(!trusted_parent(42, mode, 43));
        assert!(trusted_parent(42, mode, 42));
        assert!(trusted_parent(0, mode, 42));
    }
    for owner in [0, 42] {
        assert!(!trusted_parent(owner, 0o770, 42));
        assert!(!trusted_parent(owner, 0o777, 42));
    }
}
