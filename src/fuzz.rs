//! Convergence fuzzer: random concurrent edits on several replicas, random
//! partial syncs delivered in random topological orders, incremental merges,
//! and a final full sync. Every replica's text must equal every other replica's,
//! a fresh replay with each `Seq` implementation, and the reference CRDT.

use crate::branch::Branch;
use crate::btree_seq::BTreeSeq;
use crate::naive_seq::NaiveSeq;
use crate::oplog::OpLog;
use crate::reference::reference_replay;
use crate::remote::RemoteRun;
use crate::rng::Rng;
use crate::walker::{Seq, WalkOpts};

pub struct Replica {
    pub oplog: OpLog,
    pub branch: Branch,
    pub agent: u32,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct FuzzReport {
    pub merges: usize,
    pub events: usize,
    pub oracle_checks: usize,
    pub concurrent_events: usize,
}

#[derive(Clone, Copy, Debug)]
pub struct FuzzConfig {
    pub replicas: usize,
    pub steps: usize,
    /// Probability of comparing against the O(n^2) oracle after each sync.
    pub oracle_prob: f64,
    /// Use the naive seq for incremental merges instead of the B-tree.
    pub naive_incremental: bool,
}

impl Default for FuzzConfig {
    fn default() -> Self {
        FuzzConfig { replicas: 3, steps: 60, oracle_prob: 0.1, naive_incremental: false }
    }
}

const ALPHABET: &[char] = &['a', 'b', 'c', 'd', 'e', 'f', 'g', 'h', 'i', 'j', 'k', 'é', '😀'];

fn random_edit(rng: &mut Rng, r: &mut Replica) {
    let len = r.branch.text.len_chars();
    if len == 0 || rng.chance(0.6) {
        let pos = rng.below(len + 1);
        let n = if rng.chance(0.1) { 1 + rng.below(12) } else { 1 + rng.below(3) };
        let s: String = (0..n).map(|_| ALPHABET[rng.below(ALPHABET.len())]).collect();
        r.branch.insert(&mut r.oplog, r.agent, pos, &s);
    } else {
        let pos = rng.below(len);
        let n = 1 + rng.below(3.min(len - pos));
        r.branch.delete(&mut r.oplog, r.agent, pos, n);
    }
}

fn merge_branch(r: &mut Replica, naive: bool) {
    let f = r.oplog.frontier.clone();
    if naive {
        r.branch.merge_with::<NaiveSeq>(&r.oplog, &f, WalkOpts::default());
    } else {
        r.branch.merge_with::<BTreeSeq>(&r.oplog, &f, WalkOpts::default());
    }
}

fn check_fresh<S: Seq>(oplog: &OpLog, expected: &str, what: &str) -> Result<(), String> {
    for (fast_path, branch_order) in [(true, true), (false, true), (true, false), (false, false)] {
        let (b, _) = Branch::checkout_with::<S>(oplog, WalkOpts { fast_path, branch_order });
        let got = b.text.to_string();
        if got != expected {
            return Err(format!(
                "{what} (fast_path={fast_path}, branch_order={branch_order}): fresh replay {got:?} != {expected:?}"
            ));
        }
    }
    Ok(())
}

/// Send events `src` has and `dst` lacks, in a random topological order, merging
/// into `dst`'s branch possibly several times along the way.
fn sync(
    rng: &mut Rng,
    reps: &mut [Replica],
    src: usize,
    dst: usize,
    naive: bool,
    partial: bool,
    report: &mut FuzzReport,
) -> Result<(), String> {
    let missing = reps[src].oplog.missing_from(&reps[dst].oplog.version_vector());
    let mut runs: Vec<RemoteRun> = reps[src].oplog.export_runs(&missing);
    let d = &mut reps[dst];
    while !runs.is_empty() {
        let ready: Vec<usize> = (0..runs.len())
            .filter(|&i| {
                let r = &runs[i];
                let next = d.oplog.agents.find(&r.agent).map_or(0, |a| d.oplog.agents.agents[a as usize].next_seq());
                r.seq <= next && d.oplog.can_import(r)
            })
            .collect();
        if ready.is_empty() {
            return Err("no importable run".into());
        }
        let pick = ready[rng.below(ready.len())];
        let run = runs.swap_remove(pick);
        d.oplog.import_run(&run)?;
        if rng.chance(0.15) {
            merge_branch(d, naive);
            report.merges += 1;
        }
        if partial && rng.chance(0.1) {
            break;
        }
    }
    merge_branch(d, naive);
    report.merges += 1;
    Ok(())
}

/// Run one fuzz case; returns the statistics.
pub fn fuzz_case(seed: u64, cfg: FuzzConfig) -> Result<FuzzReport, String> {
    simulate(seed, cfg).map(|(r, _)| r)
}

/// Run one fuzz case and also return the final (fully synced) replicas.
pub fn simulate(seed: u64, cfg: FuzzConfig) -> Result<(FuzzReport, Vec<Replica>), String> {
    let mut rng = Rng::new(seed);
    let mut report = FuzzReport::default();
    let mut reps: Vec<Replica> = (0..cfg.replicas)
        .map(|i| {
            let mut oplog = OpLog::new();
            let agent = oplog.get_or_create_agent(&format!("r{i}"));
            Replica { oplog, branch: Branch::new(), agent }
        })
        .collect();

    for _ in 0..cfg.steps {
        if rng.chance(0.6) {
            let i = rng.below(reps.len());
            let k = 1 + rng.below(3);
            for _ in 0..k {
                random_edit(&mut rng, &mut reps[i]);
            }
        } else {
            let src = rng.below(reps.len());
            let mut dst = rng.below(reps.len() - 1);
            if dst >= src {
                dst += 1;
            }
            sync(&mut rng, &mut reps, src, dst, cfg.naive_incremental, true, &mut report)?;
            let d = &reps[dst];
            let expect = d.branch.text.to_string();
            let (fresh, _) = Branch::checkout_with::<BTreeSeq>(&d.oplog, WalkOpts::default());
            if fresh.text.to_string() != expect {
                return Err(format!(
                    "seed {seed}: incremental merge {expect:?} != fresh replay {:?}",
                    fresh.text.to_string()
                ));
            }
            if rng.chance(cfg.oracle_prob) {
                let r = reference_replay(&d.oplog);
                report.oracle_checks += 1;
                if r != expect {
                    return Err(format!("seed {seed}: mid-run replica {dst} {expect:?} != oracle {r:?}"));
                }
            }
        }
    }

    // Full sync: everyone -> 0, then 0 -> everyone.
    for i in 1..reps.len() {
        sync(&mut rng, &mut reps, i, 0, cfg.naive_incremental, false, &mut report)?;
    }
    for i in 1..reps.len() {
        sync(&mut rng, &mut reps, 0, i, cfg.naive_incremental, false, &mut report)?;
    }

    let expected = reference_replay(&reps[0].oplog);
    report.oracle_checks += 1;
    report.events = reps[0].oplog.len();
    for (i, r) in reps.iter().enumerate() {
        if r.oplog.version_vector().iter().map(|(_, s)| s).sum::<usize>() != report.events {
            return Err(format!("seed {seed}: replica {i} did not receive everything"));
        }
        let t = r.branch.text.to_string();
        if t != expected {
            return Err(format!("seed {seed}: replica {i} text {t:?} != oracle {expected:?}"));
        }
        check_fresh::<BTreeSeq>(&r.oplog, &expected, &format!("seed {seed} replica {i} btree"))?;
        check_fresh::<NaiveSeq>(&r.oplog, &expected, &format!("seed {seed} replica {i} naive"))?;
    }
    // The oracle itself must be independent of each replica's local event order.
    let last = reps.len() - 1;
    let r2 = reference_replay(&reps[last].oplog);
    report.oracle_checks += 1;
    if r2 != expected {
        return Err(format!("seed {seed}: oracle differs between replica orders"));
    }
    // Count events that have a concurrent sibling (rough measure of concurrency).
    report.concurrent_events = reps[0].oplog.graph.entries.iter().filter(|e| e.parents.len() != 1).count();
    Ok((report, reps))
}
