//! A checked-out document: text plus the version it reflects.

use crate::btree_seq::BTreeSeq;
use crate::causalgraph::{Frontier, LV};
use crate::oplog::OpLog;
use crate::rope::Rope;
use crate::walker::{self, Seq, WalkOpts, WalkStats};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Branch {
    pub text: Rope,
    pub version: Frontier,
}

impl Branch {
    pub fn new() -> Self {
        Self::default()
    }

    /// Replay the whole oplog from scratch (the paper's "load from events").
    pub fn checkout(oplog: &OpLog) -> Self {
        Self::checkout_with::<BTreeSeq>(oplog, WalkOpts::default()).0
    }

    pub fn checkout_with<S: Seq>(oplog: &OpLog, opts: WalkOpts) -> (Self, WalkStats) {
        let mut b = Branch::new();
        let stats = b.merge_with::<S>(oplog, &oplog.frontier.clone(), opts);
        (b, stats)
    }

    /// Bring this branch up to `target` (typically `oplog.frontier`), replaying
    /// only the concurrent region since the last common critical version.
    pub fn merge(&mut self, oplog: &OpLog, target: &[LV]) -> WalkStats {
        self.merge_with::<BTreeSeq>(oplog, target, WalkOpts::default())
    }

    pub fn merge_with<S: Seq>(&mut self, oplog: &OpLog, target: &[LV], opts: WalkOpts) -> WalkStats {
        walker::merge::<S>(oplog, &mut self.text, &mut self.version, target, opts)
    }

    /// Local edit: insert at `pos` in this branch's current version.
    pub fn insert(&mut self, oplog: &mut OpLog, agent: u32, pos: usize, s: &str) -> std::ops::Range<LV> {
        let r = oplog.add_insert_at(agent, &self.version.clone(), pos, s);
        self.text.insert(pos, s);
        self.version = smallvec::smallvec![r.end - 1];
        r
    }

    /// Local edit: delete `len` chars at `pos`.
    pub fn delete(&mut self, oplog: &mut OpLog, agent: u32, pos: usize, len: usize) -> std::ops::Range<LV> {
        let r = oplog.add_delete_at(agent, &self.version.clone(), pos, len);
        self.text.remove(pos, len);
        self.version = smallvec::smallvec![r.end - 1];
        r
    }
}
