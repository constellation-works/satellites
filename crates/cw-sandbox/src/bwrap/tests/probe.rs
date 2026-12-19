use std::path::Path;

use crate::bwrap::probe::{NO_DESCRIPTOR_BIND, Probe, Shortfall, select};
use crate::bwrap::wrapper::Wrapper;

const CANDIDATE: &str = "/opt/kit/bwrap";

fn never(_: &Path) -> Option<Result<bool, String>> {
    panic!("the candidate must not be looked at when the host's wrapper is selected or failed")
}

#[test]
fn a_host_wrapper_with_descriptor_binds_is_selected_without_looking_further() {
    let selected = select(Some(Ok(true)), Some(Path::new(CANDIDATE)), never);

    assert_eq!(selected, Ok(Wrapper::Host));
}

#[test]
fn a_host_wrapper_that_could_not_be_asked_is_a_failure_not_a_reason_to_go_around_it() {
    let selected = select(
        Some(Err("its deadline passed".to_owned())),
        Some(Path::new(CANDIDATE)),
        never,
    );

    assert_eq!(
        selected,
        Err(Probe::Failed {
            wrapper: Wrapper::Host,
            detail: "its deadline passed".to_owned(),
        })
    );
}

#[test]
fn a_candidate_is_used_only_when_the_host_wrapper_falls_short() {
    let candidate = Path::new(CANDIDATE);
    for host in [None, Some(Ok(false))] {
        let selected = select(host, Some(candidate), |_| Some(Ok(true)));

        assert_eq!(selected, Ok(Wrapper::Candidate(candidate.to_path_buf())));
    }
}

#[test]
fn no_selection_says_what_the_host_lacks_and_why_the_candidate_did_not_do() {
    let candidate = Path::new(CANDIDATE);
    let detail = |selected: Result<Wrapper, Probe>| match selected {
        Err(Probe::Unselected { host, detail }) => (host, detail),
        other => panic!("expected no selection, got {other:?}"),
    };

    let (host, text) = detail(select(None, None, never));
    assert_eq!(host, Shortfall::Missing);
    assert!(text.contains("/usr/bin/bwrap"), "{text}");

    let (host, text) = detail(select(Some(Ok(false)), Some(candidate), |_| None));
    assert_eq!(host, Shortfall::NoDescriptorBind);
    assert!(text.contains(NO_DESCRIPTOR_BIND), "{text}");
    assert!(
        text.contains("no other is installed at /opt/kit/bwrap"),
        "{text}"
    );

    let (host, text) = detail(select(None, Some(candidate), |_| Some(Ok(false))));
    assert_eq!(host, Shortfall::Missing);
    assert!(
        text.contains(&format!(
            "Bubblewrap at /opt/kit/bwrap {NO_DESCRIPTOR_BIND}"
        )),
        "{text}"
    );

    let (_, text) = detail(select(None, Some(candidate), |_| {
        Some(Err(
            "refusing Bubblewrap wrapper: is not owned by root".to_owned()
        ))
    }));
    assert!(text.contains("is not owned by root"), "{text}");
}
