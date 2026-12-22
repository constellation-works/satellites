//! What a `Run` shows of itself, through the public API.

use cw_supervise::{Cap, Run};
use std::process::Command;
use std::time::Duration;

#[test]
fn debug_output_holds_no_argument_variable_value_or_input() {
    let mut command = Command::new("the-program");
    command
        .arg("--token=argument-text")
        .env("SET_NAME", "variable-value")
        .env_remove("REMOVED_NAME");
    let input = b"input-bytes";
    let run = Run::new(command, Duration::from_secs(73))
        .grace(Duration::from_millis(250))
        .stdin(input)
        .combined(Cap::kill(4096));

    for shown in [format!("{run:?}"), format!("{run:#?}")] {
        for hidden in ["argument-text", "--token", "variable-value", "input-bytes"] {
            assert!(!shown.contains(hidden), "{hidden} in {shown}");
        }
        // Bytes show as numbers under a derived `Debug`.
        assert!(!shown.contains("105, 110"), "{shown}");
        for held in [
            "the-program",
            "SET_NAME",
            "REMOVED_NAME",
            "73s",
            "250ms",
            "Combined",
            "4096",
            "11",
        ] {
            assert!(shown.contains(held), "{held} not in {shown}");
        }
    }
}
