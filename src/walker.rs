//! The Eg-walker merge algorithm (Gentle & Kleppmann, EuroSys 2025).
//!
//! To merge a set of events into a document, we walk the events in a
//! topological order. For each event we move a transient CRDT's *prepare
//! version* to the event's parents (retreating / advancing other events), apply
//! the event to the CRDT, and read off the transformed operation's position in
//! the *effect version*, which is applied to the real text.
//!
//! The CRDT state only ever covers the region of the graph that is actually
//! concurrent: at *critical versions* (every event is either before or after
//! them) the state is discarded and events are applied to the text verbatim.
//! When concurrency resumes, the CRDT is rebuilt starting from a single
//! placeholder item that stands for the whole document at that version.

use crate::causalgraph::{Flag, Frontier, LV};
use crate::oplog::{OpKind, OpLog};
use crate::rope::Rope;
use std::collections::BTreeMap;
use std::ops::Range;

/// IDs >= this denote placeholder items (characters that existed at the last
/// critical version, whose real identity we never need to know).
pub const PH_BASE: LV = 1 << 60;
pub const NONE: LV = usize::MAX;

/// One contiguous piece of a delete, as seen by the CRDT sequence.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DelPiece {
    /// First item id deleted (ids are contiguous and ascending within a piece).
    pub target: LV,
    pub len: usize,
    /// Position in the effect version (the text) to delete `len` chars at, or
    /// `None` if these items were already deleted by a concurrent event.
    pub effect: Option<usize>,
}

/// The internal CRDT sequence used during a walk.
///
/// Every item has a *prepare state* (counter: 0 = not inserted yet, 1 =
/// inserted, 1+k = deleted by k events) and an *effect state* (ever deleted?).
pub trait Seq: Sized {
    /// A sequence holding `len` placeholder items (all inserted).
    fn with_placeholder(len: usize) -> Self;
    /// Insert items `id..id+len` at prepare-visible position `pos`. Returns the
    /// position in the effect version.
    fn insert(&mut self, id: LV, len: usize, pos: usize, before: &dyn Fn(LV, LV) -> bool) -> usize;
    /// Delete `len` prepare-visible items starting at `pos`. Pushes pieces in
    /// document order; each piece's effect position accounts for the pieces
    /// before it having been applied.
    fn delete(&mut self, pos: usize, len: usize, out: &mut Vec<DelPiece>);
    /// Add `delta` (+1 advance, -1 retreat) to the prepare state of items `id..id+len`.
    fn adjust(&mut self, id: LV, len: usize, delta: i32);
    /// Heap bytes in use (for memory accounting).
    fn heap_size(&self) -> usize;
}

/// RLE map: delete event LV -> the item it deleted.
#[derive(Default, Debug)]
struct DelTargets {
    /// lv_start -> (len, target_start, reversed)
    m: BTreeMap<LV, (usize, LV, bool)>,
}

impl DelTargets {
    fn add(&mut self, lv: LV, len: usize, target: LV, rev: bool) {
        if let Some((&k, v)) = self.m.range_mut(..lv).next_back()
            && k + v.0 == lv
            && v.2 == rev
        {
            if !rev && v.1 + v.0 == target {
                v.0 += len;
                return;
            }
            if rev && target + len == v.1 {
                v.0 += len;
                v.1 = target;
                return;
            }
        }
        self.m.insert(lv, (len, target, rev));
    }

    /// Call `f(target_start, len)` for the targets of delete events in `range`.
    fn for_targets(&self, range: Range<LV>, mut f: impl FnMut(LV, usize)) {
        let start_key = self.m.range(..=range.start).next_back().map_or(range.start, |(&k, _)| k);
        for (&k, &(len, t, rev)) in self.m.range(start_key..range.end) {
            let u = range.start.max(k);
            let v = range.end.min(k + len);
            if u >= v {
                continue;
            }
            let (a, b) = (u - k, v - k);
            if rev { f(t + len - b, b - a) } else { f(t + a, b - a) }
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct WalkOpts {
    /// Use the critical-version optimisation (clear state, apply directly).
    pub fast_path: bool,
    /// Walk in a branch-following (DFS) topological order instead of LV order,
    /// so the prepare version rarely has to jump between branches.
    pub branch_order: bool,
}

impl Default for WalkOpts {
    fn default() -> Self {
        WalkOpts { fast_path: true, branch_order: true }
    }
}

/// Reorder `steps` (sorted by LV, all from one phase) into a depth-first
/// topological order: after a step, continue with its chain successor if
/// possible, and only backtrack to another branch when blocked. Switching
/// branches costs a retreat + advance of everything since the fork, so this
/// keeps the walk from ping-ponging between interleaved concurrent branches.
fn order_steps(graph: &crate::causalgraph::Graph, steps: &mut [Step]) {
    let n = steps.len();
    if n <= 1 {
        return;
    }
    let find = |lv: LV| -> Option<usize> {
        let i = steps.partition_point(|s| s.lv.end <= lv);
        (i < n && steps[i].lv.start <= lv).then_some(i)
    };
    // Pure chain (e.g. a sequential trace): LV order is already ideal.
    if steps.windows(2).all(|w| {
        let e = graph.entry(w[1].lv.start);
        w[0].lv.end == w[1].lv.start && (e.start < w[1].lv.start || e.parents.as_slice() == [w[1].lv.start - 1])
    }) {
        return;
    }
    let mut indeg = vec![0u32; n];
    let mut edges: Vec<(usize, usize)> = Vec::new();
    for (i, s) in steps.iter().enumerate() {
        if i > 0 && s.lv.start == steps[i - 1].lv.end && graph.entry(s.lv.start).start < s.lv.start {
            // Chain continuation inside one graph entry (split only by op runs).
            edges.push((i - 1, i));
            indeg[i] += 1;
            continue;
        }
        let mut preds: smallvec::SmallVec<[usize; 2]> =
            graph.parents_of(s.lv.start).iter().filter_map(|&p| find(p)).collect();
        preds.sort_unstable();
        preds.dedup();
        for p in preds {
            edges.push((p, i));
            indeg[i] += 1;
        }
    }
    // Children pushed in this order; the last pushed is visited first, so the
    // chain successor (child starting right where the parent ends) goes last.
    edges.sort_unstable_by_key(|&(p, c)| (p, steps[c].lv.start == steps[p].lv.end, std::cmp::Reverse(c)));
    let mut start = vec![0usize; n + 1];
    for &(p, _) in &edges {
        start[p + 1] += 1;
    }
    for i in 0..n {
        start[i + 1] += start[i];
    }
    let mut stack: Vec<usize> = (0..n).rev().filter(|&i| indeg[i] == 0).collect();
    let mut order: Vec<usize> = Vec::with_capacity(n);
    while let Some(s) = stack.pop() {
        order.push(s);
        for &(_, c) in &edges[start[s]..start[s + 1]] {
            indeg[c] -= 1;
            if indeg[c] == 0 {
                stack.push(c);
            }
        }
    }
    debug_assert_eq!(order.len(), n);
    let old: Vec<Step> = steps.to_vec();
    for (k, &i) in order.iter().enumerate() {
        steps[k] = old[i].clone();
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WalkStats {
    /// Events visited by the walk.
    pub walked: usize,
    /// Events applied directly to the text without touching the CRDT.
    pub fast: usize,
    /// Events processed through the CRDT.
    pub slow: usize,
    /// Number of times the CRDT state was (re)built from a placeholder.
    pub resets: usize,
    /// Peak heap bytes used by the transient CRDT state.
    pub peak_state_bytes: usize,
}

#[derive(Clone)]
struct Step {
    lv: Range<LV>,
    /// walk index of the first event
    w: usize,
    new: bool,
    op_idx: usize,
}

/// Merge `target` into a document whose current text is `text` at `version`.
pub fn merge<S: Seq>(
    oplog: &OpLog,
    text: &mut Rope,
    version: &mut Frontier,
    target: &[LV],
    opts: WalkOpts,
) -> WalkStats {
    let mut stats = WalkStats::default();
    let graph = &oplog.graph;
    if graph.dominates(version, target) {
        return stats;
    }
    let (base, visited) = if version.is_empty() && target == oplog.frontier.as_slice() {
        // Full checkout: everything is new; no need to search for the conflict zone.
        (Frontier::new(), vec![(0..graph.len(), Flag::OnlyB)])
    } else {
        graph.find_conflicting(version, target)
    };

    // Phase 1: events already reflected in `text` (processed into the CRDT only).
    // Phase 2: new events (their transformed effects are applied to `text`).
    let mut p1: Vec<Range<LV>> = Vec::new();
    let mut p2: Vec<Range<LV>> = Vec::new();
    for (r, f) in visited {
        if f == Flag::OnlyB { p2.push(r) } else { p1.push(r) }
    }
    p1.sort_by_key(|r| r.start);
    p2.sort_by_key(|r| r.start);

    // Build steps: maximal chains within one graph entry and one op run.
    let mut steps: Vec<Step> = Vec::new();
    let mut p1_dels = 0usize;
    for (new, ranges) in [(false, &p1), (true, &p2)] {
        let first = steps.len();
        let (mut ei, mut oi) = (0usize, 0usize);
        for r in ranges.iter() {
            let mut cur = r.start;
            while cur < r.end {
                // Cursors only move forward within a phase; re-seek when they fall behind.
                if ei >= graph.entries.len() || graph.entries[ei].end <= cur || graph.entries[ei].start > cur {
                    ei = graph.entry_idx(cur);
                }
                if oi >= oplog.ops.len() || oplog.ops[oi].end() <= cur || oplog.ops[oi].lv > cur {
                    oi = oplog.op_idx(cur);
                }
                let end = r.end.min(graph.entries[ei].end).min(oplog.ops[oi].end());
                if !new && oplog.ops[oi].kind == OpKind::Del {
                    p1_dels += end - cur;
                }
                steps.push(Step { lv: cur..end, w: 0, new, op_idx: oi });
                cur = end;
            }
        }
        if opts.branch_order {
            order_steps(graph, &mut steps[first..]);
        }
    }
    let mut index: Vec<(Range<LV>, usize)> = Vec::with_capacity(steps.len()); // lv range -> walk index
    let mut w = 0usize;
    for st in steps.iter_mut() {
        st.w = w;
        index.push((st.lv.clone(), w));
        w += st.lv.len();
    }
    index.sort_unstable_by_key(|(r, _)| r.start);
    let walk_idx = |lv: LV| -> isize {
        let i = index.partition_point(|(r, _)| r.end <= lv);
        match index.get(i) {
            Some((r, w0)) if r.start <= lv => (w0 + (lv - r.start)) as isize,
            _ => -1,
        }
    };

    // Criticality analysis.
    let n = steps.len();
    let mut first_minp: Vec<isize> = Vec::with_capacity(n);
    let mut fsize_before: Vec<usize> = Vec::with_capacity(n);
    let mut fsize_after: Vec<usize> = Vec::with_capacity(n);
    let mut running: Frontier = base.clone();
    for st in &steps {
        let parents = graph.parents_of(st.lv.start);
        let mp = parents.iter().map(|&p| walk_idx(p)).min().unwrap_or(-1);
        first_minp.push(mp);
        fsize_before.push(running.len());
        crate::causalgraph::Graph::advance_frontier(&mut running, &parents, st.lv.end - 1);
        fsize_after.push(running.len());
    }
    let final_single = running.len() <= 1;
    let mut smf: Vec<isize> = vec![isize::MAX; n + 1];
    for s in (0..n).rev() {
        smf[s] = smf[s + 1].min(first_minp[s]);
    }
    let crit_start = |s: usize| -> bool { fsize_before[s] <= 1 && smf[s] >= steps[s].w as isize - 1 };

    let before = |a: LV, b: LV| oplog.agents.tie_break_before(a, b);
    let mut state: Option<S> = None;
    let mut dels = DelTargets::default();
    let mut prep: Frontier = base.clone();
    let mut prev_lv: Option<LV> = None;
    let mut pieces: Vec<DelPiece> = Vec::new();
    let (mut ret, mut adv): (Vec<Range<LV>>, Vec<Range<LV>>) = (Vec::new(), Vec::new());

    for s in 0..n {
        let st = &steps[s];
        let len = st.lv.len();
        let (f0, f1) = if opts.fast_path {
            let crit_end = if s + 1 < n { crit_start(s + 1) } else { final_single };
            let inner_max: isize = if fsize_after[s] == 1 {
                if smf[s + 1] == isize::MAX { isize::MAX } else { smf[s + 1] - st.w as isize + 1 }
            } else {
                0
            };
            let k_max = inner_max.clamp(0, len as isize - 1) as usize;
            let fast0 = crit_start(s) && if len == 1 { crit_end } else { k_max >= 1 };
            let lo = if fast0 { 0 } else { 1 };
            let hi = if k_max == len - 1 && crit_end { len } else { k_max };
            if lo < hi { (lo, hi) } else { (len, len) }
        } else {
            (len, len)
        };
        let segs = [(0, f0, false), (f0, f1, true), (f1, len, false)];
        for (a, b, fast) in segs {
            if a >= b {
                continue;
            }
            let lvs = st.lv.start + a..st.lv.start + b;
            let op = oplog.slice_op(st.op_idx, lvs.clone());
            stats.walked += b - a;
            if fast {
                stats.fast += b - a;
                state = None;
                if st.new {
                    match op.kind {
                        OpKind::Ins => text.insert(op.pos, op.content),
                        OpKind::Del => {
                            let r = op.del_range();
                            text.remove(r.start, r.len());
                        }
                    }
                }
            } else {
                stats.slow += b - a;
                if state.is_none() {
                    stats.resets += 1;
                    state = Some(S::with_placeholder(text.len_chars() + p1_dels));
                    dels = DelTargets::default();
                    prep = match prev_lv {
                        None => base.clone(),
                        Some(p) => smallvec::smallvec![p],
                    };
                }
                let seq = state.as_mut().unwrap();
                let parents = if a == 0 { graph.parents_of(lvs.start) } else { smallvec::smallvec![lvs.start - 1] };
                graph.diff_into(&prep, &parents, &mut ret, &mut adv);
                for (ranges, delta) in [(&ret, -1i32), (&adv, 1i32)] {
                    for r in ranges.iter() {
                        for o in oplog.ops_in(r.clone()) {
                            match o.kind {
                                OpKind::Ins => seq.adjust(o.lv, o.len, delta),
                                OpKind::Del => dels.for_targets(o.lv..o.lv + o.len, |t, l| seq.adjust(t, l, delta)),
                            }
                        }
                    }
                }
                match op.kind {
                    OpKind::Ins => {
                        let eff = seq.insert(lvs.start, op.len, op.pos, &before);
                        if st.new {
                            text.insert(eff, op.content);
                        }
                    }
                    OpKind::Del => {
                        let r = op.del_range();
                        pieces.clear();
                        seq.delete(r.start, r.len(), &mut pieces);
                        let mut cur = lvs.start;
                        if op.fwd {
                            for p in &pieces {
                                dels.add(cur, p.len, p.target, false);
                                cur += p.len;
                            }
                        } else {
                            for p in pieces.iter().rev() {
                                dels.add(cur, p.len, p.target, true);
                                cur += p.len;
                            }
                        }
                        if st.new {
                            for p in &pieces {
                                if let Some(e) = p.effect {
                                    text.remove(e, p.len);
                                }
                            }
                        }
                    }
                }
                prep = smallvec::smallvec![lvs.end - 1];
                let hs = seq.heap_size();
                if hs > stats.peak_state_bytes {
                    stats.peak_state_bytes = hs;
                }
            }
            prev_lv = Some(lvs.end - 1);
        }
        if !st.new && oplog.ops[st.op_idx].kind == OpKind::Del {
            p1_dels -= len;
        }
    }
    *version = graph.union(version, target);
    stats
}
