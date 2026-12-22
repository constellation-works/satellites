use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use crate::broker::Request;

#[test]
fn a_requests_debug_output_counts_its_body_and_shows_none_of_it() {
    let request = Request {
        body: b"BODY_SENTINEL".to_vec(),
        peer_pid: 4242,
        cancelled: Arc::new(AtomicBool::new(true)),
    };

    let printed = format!("{request:?}");

    assert_eq!(
        printed,
        "Request { body_len: 13, peer_pid: 4242, cancelled: true, .. }"
    );
}
