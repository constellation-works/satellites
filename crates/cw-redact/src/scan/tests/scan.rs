//! Retained live findings follow disjoint runs, however long each run is.

use crate::scan::{peak_retained, reset_peak_retained};

#[test]
fn retained_live_findings_follow_disjoint_runs() {
    let filter = crate::Redactor::builder()
        .value("pair", "gg")
        .value("triple", "ggg")
        .build()
        .unwrap();
    for unit in ["g", "%67"] {
        for length in [16, 512] {
            let block = unit.repeat(length);
            let input = format!("{block}!{block}");
            reset_peak_retained();
            assert_eq!(filter.scan(&input).len(), 2);
            assert_eq!(peak_retained(), 2);
        }
    }
}
