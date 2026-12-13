//! Synthetic high-concurrency traces, emitted in the editing-traces txn format
//! so every implementation replays exactly the same history.
//!
//! `agents` typists share one event graph. Each step, a random agent either
//! types a burst at its own cursor (with locality, occasional jumps and
//! backspaces) or merges another agent's current version into its own.
//! Lower `sync_prob` means longer-lived concurrent branches.

use mergewalk::causalgraph::{Frontier, LV};
use mergewalk::oplog::OpKind;
use mergewalk::rng::Rng;
use mergewalk::trace::{Patch, TraceData, Txn, agent_name};
use mergewalk::{Branch, OpLog};
use std::collections::HashMap;

const TYPING: &[char] = &['e', 't', 'a', 'o', 'i', 'n', ' ', 's', 'h', 'r', 'd', 'l', 'u', 'c', 'é', '\n'];

pub fn generate(name: &str, agents: usize, target_events: usize, sync_prob: f64, seed: u64) -> TraceData {
    let mut rng = Rng::new(seed);
    let mut oplog = OpLog::new();
    let ids: Vec<u32> = (0..agents).map(|i| oplog.get_or_create_agent(&agent_name(i))).collect();
    let mut branches: Vec<Branch> = (0..agents).map(|_| Branch::new()).collect();
    let mut cursors = vec![0usize; agents];

    while oplog.len() < target_events {
        let a = rng.below(agents);
        if agents > 1 && rng.chance(sync_prob) {
            let mut b = rng.below(agents - 1);
            if b >= a {
                b += 1;
            }
            let target = oplog.graph.union(&branches[a].version, &branches[b].version);
            branches[a].merge(&oplog, &target);
            continue;
        }
        let br = &mut branches[a];
        let len = br.text.len_chars();
        if rng.chance(0.1) || cursors[a] > len {
            cursors[a] = rng.below(len + 1);
        }
        let burst = 1 + rng.below(12);
        for _ in 0..burst {
            let len = br.text.len_chars();
            if cursors[a] > 0 && len > 0 && rng.chance(0.2) {
                br.delete(&mut oplog, ids[a], cursors[a] - 1, 1);
                cursors[a] -= 1;
            } else {
                let c = TYPING[rng.below(TYPING.len())];
                br.insert(&mut oplog, ids[a], cursors[a], c.encode_utf8(&mut [0; 4]));
                cursors[a] += 1;
            }
        }
    }
    // Final merge of everything into agent 0 so the trace has a single tip.
    let all = oplog.frontier.clone();
    branches[0].merge(&oplog, &all);
    let end_content = branches[0].text.to_string();
    oplog_to_trace(name, &oplog, agents, end_content)
}

/// Convert an oplog to txns: one txn per run of a single op, split so that every
/// event referenced as a parent ends a txn.
pub fn oplog_to_trace(name: &str, oplog: &OpLog, num_agents: usize, end_content: String) -> TraceData {
    let n = oplog.len();
    let mut cut = vec![false; n + 1];
    for e in &oplog.graph.entries {
        for &p in &e.parents {
            cut[p + 1] = true;
        }
    }
    for &f in &oplog.frontier {
        cut[f + 1] = true;
    }
    let mut txns: Vec<Txn> = Vec::new();
    let mut txn_of_last: HashMap<LV, usize> = HashMap::new();
    let mut cur = 0;
    while cur < n {
        let e = oplog.graph.entry(cur);
        let span = oplog.agents.span_at(cur);
        let oi = oplog.op_idx(cur);
        let mut end = e.end.min(cur + span.len).min(oplog.ops[oi].end());
        if let Some(k) = (cur + 1..end).find(|&k| cut[k]) {
            end = k;
        }
        let parents_lv: Frontier = oplog.graph.parents_of(cur);
        let parents: Vec<usize> = parents_lv.iter().map(|p| txn_of_last[p]).collect();
        let op = oplog.slice_op(oi, cur..end);
        let patch = match op.kind {
            OpKind::Ins => Patch { pos: op.pos, del: 0, ins: op.content.to_string() },
            OpKind::Del => {
                let r = op.del_range();
                Patch { pos: r.start, del: r.len(), ins: String::new() }
            }
        };
        let agent: usize = oplog.agents.agents[span.agent as usize].name.trim_start_matches("agent").parse().unwrap();
        txns.push(Txn { parents, agent, patches: vec![patch] });
        txn_of_last.insert(end - 1, txns.len() - 1);
        cur = end;
    }
    TraceData { name: name.to_string(), concurrent: true, num_agents, txns, end_content }
}
