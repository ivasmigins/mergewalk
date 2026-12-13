//! Convergence fuzzing against the reference CRDT.

use mergewalk::fuzz::{FuzzConfig, fuzz_case};

#[test]
fn fuzz_small() {
    let mut merges = 0;
    for seed in 0..300 {
        let cfg = FuzzConfig {
            replicas: 3 + (seed as usize % 3),
            steps: 40,
            oracle_prob: 0.2,
            naive_incremental: seed % 2 == 0,
        };
        let r = fuzz_case(seed, cfg).unwrap_or_else(|e| panic!("{e}"));
        merges += r.merges;
    }
    eprintln!("300 cases, {merges} merges");
}

#[test]
fn fuzz_report_sanity() {
    for seed in 0..5 {
        let r = fuzz_case(seed, FuzzConfig::default()).unwrap();
        eprintln!("{r:?}");
    }
}
