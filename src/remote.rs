//! Exchanging events between replicas, which number events differently.
//! Events are identified globally by (agent name, seq).

use crate::causalgraph::{Frontier, LV};
use crate::oplog::{OpKind, OpLog, char_to_byte};
use std::ops::Range;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteRun {
    pub agent: String,
    pub seq: usize,
    pub parents: Vec<(String, usize)>,
    pub kind: OpKind,
    pub pos: usize,
    pub fwd: bool,
    pub len: usize,
    pub content: String,
}

impl OpLog {
    pub fn lv_to_remote(&self, lv: LV) -> (String, usize) {
        let (a, s) = self.agents.lv_to_agent(lv);
        (self.agents.agents[a as usize].name.clone(), s)
    }

    pub fn remote_to_lv(&self, name: &str, seq: usize) -> Option<LV> {
        let a = self.agents.find(name)?;
        self.agents.agent_seq_to_lv(a, seq)
    }

    /// Split the given LV ranges into runs that are uniform in parents
    /// (a chain), agent and op kind, expressed with global ids.
    pub fn export_runs(&self, ranges: &[Range<LV>]) -> Vec<RemoteRun> {
        let mut out = Vec::new();
        for r in ranges {
            let mut cur = r.start;
            while cur < r.end {
                let e = self.graph.entry(cur);
                let span = self.agents.span_at(cur);
                let oi = self.op_idx(cur);
                let end = r.end.min(e.end).min(cur + span.len).min(self.ops[oi].end());
                let op = self.slice_op(oi, cur..end);
                let parents = self.graph.parents_of(cur).iter().map(|&p| self.lv_to_remote(p)).collect();
                out.push(RemoteRun {
                    agent: self.agents.agents[span.agent as usize].name.clone(),
                    seq: span.seq,
                    parents,
                    kind: op.kind,
                    pos: op.pos,
                    fwd: op.fwd || op.len == 1,
                    len: op.len,
                    content: op.content.to_string(),
                });
                cur = end;
            }
        }
        out
    }

    /// Can this run be imported now (all parents known)?
    pub fn can_import(&self, run: &RemoteRun) -> bool {
        run.parents.iter().all(|(n, s)| self.remote_to_lv(n, *s).is_some())
    }

    /// Import a run. Already-known prefixes are skipped. Returns the new LVs.
    pub fn import_run(&mut self, run: &RemoteRun) -> Result<Range<LV>, String> {
        let agent = self.get_or_create_agent(&run.agent);
        let next = self.agents.agents[agent as usize].next_seq();
        if run.seq + run.len <= next {
            let l = self.len();
            return Ok(l..l);
        }
        if run.seq > next {
            return Err(format!("missing events for {} before seq {}", run.agent, run.seq));
        }
        let skip = next - run.seq;
        let mut parents: Frontier = Frontier::new();
        if skip > 0 {
            parents.push(self.agents.agent_seq_to_lv(agent, next - 1).unwrap());
        } else {
            for (n, s) in &run.parents {
                parents.push(self.remote_to_lv(n, *s).ok_or_else(|| format!("unknown parent {n}:{s}"))?);
            }
            parents.sort_unstable();
        }
        let pos = match (run.kind, run.fwd) {
            (OpKind::Ins, _) => run.pos + skip,
            (OpKind::Del, true) => run.pos,
            (OpKind::Del, false) => run.pos - skip,
        };
        let content = if run.kind == OpKind::Ins { &run.content[char_to_byte(&run.content, skip)..] } else { "" };
        Ok(self.push_raw(agent, &parents, run.kind, pos, run.fwd, run.len - skip, content))
    }

    /// Import a batch of runs in order.
    pub fn import_runs(&mut self, runs: &[RemoteRun]) -> Result<(), String> {
        for r in runs {
            self.import_run(r)?;
        }
        Ok(())
    }
}
