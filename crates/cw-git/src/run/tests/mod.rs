//! Properties of the reading of Git's diagnostic text.

use cw_supervise::Captured;
use proptest::collection::vec;
use proptest::strategy::Strategy;
use proptest::{prop_assert, prop_assert_eq, prop_oneof};

use super::{STDERR_CAP, diagnostic};
use crate::property::check;

#[test]
fn a_diagnostic_is_bounded_text_for_arbitrary_bytes() {
    let bytes = prop_oneof![
        8 => vec(proptest::num::u8::ANY, 0..256),
        // Long enough that the text passes the cap, above all once each
        // invalid byte becomes a three-byte replacement character.
        1 => (proptest::num::u8::ANY, STDERR_CAP / 3 - 4..STDERR_CAP / 3 + 4)
            .prop_map(|(byte, length)| vec![byte; length]),
    ];
    let input = (bytes, proptest::bool::ANY, proptest::bool::ANY);
    check(&input, |(bytes, truncated, complete)| {
        let whole = !truncated && complete && String::from_utf8_lossy(&bytes).len() <= STDERR_CAP;
        let plain = String::from_utf8_lossy(&bytes).into_owned();
        let text = diagnostic(Captured {
            bytes,
            truncated,
            complete,
        });
        prop_assert!(text.len() <= STDERR_CAP);
        if whole {
            prop_assert_eq!(text, plain);
        }
        Ok(())
    });
}
