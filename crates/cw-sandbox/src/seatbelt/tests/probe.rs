use crate::seatbelt::Probe;
use crate::seatbelt::probe::{Applied, classify};

/// A refusal cannot be made on demand, so each ending is injected.
///
/// The exit-71 plus `sandbox_apply` stderr check is covered by the narrow
/// `STD-02@16 §R10` waiver in `canon.toml` and
/// `docs/design/process-sandbox/4_decisions.md`.
#[test]
fn only_exit_71_with_sandbox_apply_is_a_refusal() {
    let marker = "sandbox-exec: sandbox_apply: Operation not permitted";
    let ended = |success, exit_code, stderr: &str| {
        Some(Ok(Applied {
            success,
            exit_code,
            stderr: stderr.to_owned(),
        }))
    };
    let cases = [
        (ended(true, Some(0), ""), "applied"),
        (ended(false, Some(71), marker), "refused"),
        (None, "absent"),
        (ended(false, Some(71), "invalid profile"), "failed"),
        (ended(false, Some(71), ""), "failed"),
        (ended(false, Some(1), marker), "failed"),
        (ended(false, None, marker), "failed"),
        (
            Some(Err("the probe's deadline passed".to_owned())),
            "failed",
        ),
    ];
    for (result, expected) in cases {
        let outcome = classify(result);
        let kind = match &outcome {
            Probe::Applied => "applied",
            Probe::Refused(_) => "refused",
            Probe::Absent(_) => "absent",
            Probe::Failed(_) => "failed",
            Probe::NotMacos => "not macos",
        };
        assert_eq!(kind, expected, "{outcome:?}");
        assert_eq!(outcome.available(), expected == "applied");
    }
}
