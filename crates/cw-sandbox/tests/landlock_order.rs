//! The order of `tcp_connect_only` and `fd::attach` on one command.
//!
//! This file holds one test, so no other test opens a descriptor while it
//! runs and the ruleset lands on the number it looks up.

#![cfg(target_os = "linux")]
#![expect(
    clippy::expect_used,
    reason = "fixture setup: a failure in a helper is a broken fixture, not the case under test"
)]
#![expect(
    clippy::disallowed_methods,
    clippy::disallowed_types,
    reason = "enforcement fixture: writes the inherited file and reads the variable that turns a \
              skip into a failure"
)]

use cw_sandbox::fd::{self, Inherited};
use cw_sandbox::landlock::{self, NETWORK_ABI, tcp_connect_only};
use std::fs::File;
use std::io::Write as _;
use std::net::TcpListener;
use std::os::fd::{AsRawFd as _, RawFd};
use std::process::{Command, Stdio};
use std::sync::Arc;

/// The number the next descriptor opened will take.
fn lowest_free() -> RawFd {
    File::open("/dev/null").expect("open").as_raw_fd()
}

#[test]
fn tcp_connect_only_goes_before_attach() {
    if landlock::abi() < NETWORK_ABI {
        let required =
            std::env::var_os("CW_SANDBOX_REQUIRE_LANDLOCK").is_some_and(|value| value == "1");
        assert!(!required, "this kernel has no TCP rules in Landlock");
        writeln!(
            std::io::stderr(),
            "SKIP: tcp_connect_only_goes_before_attach"
        )
        .expect("report the skip");
        return;
    }
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(dir.path().join("record"), b"INHERITED").expect("write");
    let record = File::open(dir.path().join("record")).expect("open the record");
    let allowed = TcpListener::bind("127.0.0.1:0").expect("bind the allowed listener");
    let other = TcpListener::bind("127.0.0.1:0").expect("bind the other listener");
    let port = |listener: &TcpListener| listener.local_addr().expect("local addr").port();
    // The number the ruleset takes, and the one the child is handed.
    let target = lowest_free();
    let inherited = [Inherited {
        source: Arc::new(record),
        target,
    }];
    let child = || {
        let mut command = Command::new("/bin/bash");
        command
            .args([
                "-c",
                &format!(
                    "echo read=$(cat /proc/self/fd/{target}); \
                     (exec 9<>/dev/tcp/127.0.0.1/{}) 2>/dev/null; echo allowed=$?; \
                     (exec 9<>/dev/tcp/127.0.0.1/{}) 2>/dev/null; echo other=$?",
                    port(&allowed),
                    port(&other)
                ),
            ])
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .stdin(Stdio::null());
        command
    };

    let mut command = child();
    tcp_connect_only(&mut command, port(&allowed)).expect("attach the ruleset");
    fd::attach(&mut command, &inherited);
    let output = command.output().expect("the documented order launches");
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "read=INHERITED\nallowed=0\nother=1\n"
    );
    // The command holds its ruleset, and with it the number, until now.
    drop(command);

    let mut command = child();
    fd::attach(&mut command, &inherited);
    tcp_connect_only(&mut command, port(&allowed)).expect("attach the ruleset");
    let result = command.output();
    assert!(
        result.is_err(),
        "the other order must not launch: {result:?}"
    );
}
