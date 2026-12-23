//! The fixed-seed runner for the crate's own property tests.

use proptest::strategy::Strategy;
use proptest::test_runner::{Config, RngSeed, TestCaseResult, TestRunner};

const SEED: u64 = 0x39108;

const CASES: u32 = 1024;

/// Run `test` over cases drawn from `strategy`, naming the seed on failure.
pub(crate) fn check<S: Strategy>(strategy: &S, test: impl Fn(S::Value) -> TestCaseResult) {
    let mut runner = TestRunner::new(Config {
        cases: CASES,
        rng_seed: RngSeed::Fixed(SEED),
        failure_persistence: None,
        ..Config::default()
    });
    if let Err(error) = runner.run(strategy, test) {
        panic!("property failed with seed {SEED:#x}: {error}");
    }
}
