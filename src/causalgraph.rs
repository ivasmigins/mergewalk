//! The event graph: run-length encoded causal history plus agent/sequence ids.
//!
//! Every event (one inserted or deleted character) gets a *local version* (LV):
//! its index in this replica's topologically sorted log. Runs of events in which
//! each event's only parent is the previous LV are stored as a single
//! [`GraphEntry`], so a purely sequential history of a million keystrokes is one
//! entry.

use smallvec::SmallVec;
use std::cmp::Ordering;
use std::collections::BinaryHeap;
use std::ops::Range;

/// Local version: index of an event in this replica's log.
pub type LV = usize;

/// A version, named by the set of its maximal events. Always sorted, never
/// contains an event that is an ancestor of another member.
pub type Frontier = SmallVec<[LV; 2]>;

/// A run of events `start..end`. Event `start` has `parents`; every other event
/// in the run has the previous event as its only parent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GraphEntry {
    pub start: LV,
    pub end: LV,
    pub parents: Frontier,
}

/// Which side(s) of a two-version comparison an event belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Flag {
    OnlyA,
    OnlyB,
    Shared,
}

thread_local! {
    static DIFF_HEAP: std::cell::RefCell<BinaryHeap<(LV, Flag)>> = const { std::cell::RefCell::new(BinaryHeap::new()) };
}

fn merge_flag(a: Flag, b: Flag) -> Flag {
    if a == b { a } else { Flag::Shared }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Graph {
    pub entries: Vec<GraphEntry>,
}

impl Graph {
    /// Number of events.
    pub fn len(&self) -> usize {
        self.entries.last().map_or(0, |e| e.end)
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Index of the entry containing `lv`.
    pub fn entry_idx(&self, lv: LV) -> usize {
        let i = self.entries.partition_point(|e| e.end <= lv);
        debug_assert!(i < self.entries.len() && self.entries[i].start <= lv);
        i
    }

    pub fn entry(&self, lv: LV) -> &GraphEntry {
        &self.entries[self.entry_idx(lv)]
    }

    /// Parents of a single event.
    pub fn parents_of(&self, lv: LV) -> Frontier {
        let e = self.entry(lv);
        if lv == e.start { e.parents.clone() } else { smallvec::smallvec![lv - 1] }
    }

    /// Append events `start..end` whose first event has `parents`.
    pub fn push(&mut self, parents: &[LV], start: LV, end: LV) {
        debug_assert_eq!(start, self.len());
        debug_assert!(end > start);
        if let Some(last) = self.entries.last_mut()
            && start > 0
            && parents.len() == 1
            && parents[0] == start - 1
            && last.end == start
        {
            last.end = end;
            return;
        }
        self.entries.push(GraphEntry { start, end, parents: parents.iter().copied().collect() });
    }

    /// Events in the history of `a` but not `b`, and vice versa. Both results
    /// are sorted, non-overlapping ascending LV ranges.
    pub fn diff(&self, a: &[LV], b: &[LV]) -> (Vec<Range<LV>>, Vec<Range<LV>>) {
        let (mut only_a, mut only_b) = (Vec::new(), Vec::new());
        self.diff_into(a, b, &mut only_a, &mut only_b);
        (only_a, only_b)
    }

    /// Allocation-free version of [`Graph::diff`]: clears and fills the given vectors.
    pub fn diff_into(&self, a: &[LV], b: &[LV], only_a: &mut Vec<Range<LV>>, only_b: &mut Vec<Range<LV>>) {
        only_a.clear();
        only_b.clear();
        if a == b {
            return;
        }
        // Fast path: both single and on one chain (very common).
        if a.len() == 1 && b.len() == 1 {
            let (x, y) = (a[0], b[0]);
            let e = self.entry(x.max(y));
            if x.min(y) >= e.start {
                if x < y {
                    only_b.push(x + 1..y + 1);
                } else {
                    only_a.push(y + 1..x + 1);
                }
                return;
            }
        }
        DIFF_HEAP.with(|h| {
            let mut heap = h.borrow_mut();
            heap.clear();
            self.diff_slow(&mut heap, a, b, only_a, only_b);
        });
        only_a.reverse();
        only_b.reverse();
    }

    fn diff_slow(
        &self,
        heap: &mut BinaryHeap<(LV, Flag)>,
        a: &[LV],
        b: &[LV],
        only_a: &mut Vec<Range<LV>>,
        only_b: &mut Vec<Range<LV>>,
    ) {
        let mut num_shared = 0usize;
        for &v in a {
            heap.push((v, Flag::OnlyA));
        }
        for &v in b {
            heap.push((v, Flag::OnlyB));
        }
        let mut mark = |r: Range<LV>, f: Flag| {
            if r.is_empty() {
                return;
            }
            let out = match f {
                Flag::OnlyA => &mut *only_a,
                Flag::OnlyB => &mut *only_b,
                Flag::Shared => return,
            };
            // Ranges are produced in descending order; coalesce.
            if let Some(last) = out.last_mut()
                && last.start == r.end
            {
                last.start = r.start;
                return;
            }
            out.push(r);
        };

        loop {
            if heap.len() == num_shared {
                break;
            }
            let (lv, mut flag) = heap.pop().unwrap();
            if flag == Flag::Shared {
                num_shared -= 1;
            }
            while let Some(&(lv2, f2)) = heap.peek() {
                if lv2 != lv {
                    break;
                }
                heap.pop();
                if f2 == Flag::Shared {
                    num_shared -= 1;
                }
                flag = merge_flag(flag, f2);
            }
            let e = self.entry(lv);
            if let Some(&(lv2, _)) = heap.peek()
                && lv2 >= e.start
            {
                // Another walker is inside this run; split at it.
                mark(lv2 + 1..lv + 1, flag);
                heap.push((lv2, flag));
                if flag == Flag::Shared {
                    num_shared += 1;
                }
                continue;
            }
            mark(e.start..lv + 1, flag);
            for &p in &e.parents {
                heap.push((p, flag));
                if flag == Flag::Shared {
                    num_shared += 1;
                }
            }
        }
    }

    /// Is `lv` in the history of (or equal to a member of) `frontier`?
    pub fn contains(&self, frontier: &[LV], lv: LV) -> bool {
        if frontier.contains(&lv) {
            return true;
        }
        if frontier.iter().all(|&f| f < lv) {
            return false;
        }
        let (_, only_b) = self.diff(frontier, &[lv]);
        only_b.is_empty()
    }

    /// Does the history of `a` include the entire history of `b`?
    pub fn dominates(&self, a: &[LV], b: &[LV]) -> bool {
        b.iter().all(|&v| self.contains(a, v))
    }

    /// The version containing exactly the union of the histories of `a` and `b`.
    pub fn union(&self, a: &[LV], b: &[LV]) -> Frontier {
        let mut cands: Vec<LV> = a.iter().chain(b.iter()).copied().collect();
        cands.sort_unstable();
        cands.dedup();
        let mut out = Frontier::new();
        for (i, &c) in cands.iter().enumerate() {
            let dominated = cands.iter().enumerate().any(|(j, &d)| i != j && d > c && self.contains(&[d], c));
            if !dominated {
                out.push(c);
            }
        }
        out
    }

    /// Find the most recent common version `base` of `a` and `b` such that every
    /// event in the histories of `a` and `b` is either in the history of `base`
    /// or is a descendant of `base`. Returns `base` and all visited events
    /// (those after `base`), flagged by which side they belong to.
    ///
    /// This is the region an Eg-walker merge must replay.
    pub fn find_conflicting(&self, a: &[LV], b: &[LV]) -> (Frontier, Vec<(Range<LV>, Flag)>) {
        // Heap keys are lv + 1 so that 0 can stand for the root version.
        let mut heap: BinaryHeap<(usize, Flag)> = BinaryHeap::new();
        for &v in a {
            heap.push((v + 1, Flag::OnlyA));
        }
        for &v in b {
            heap.push((v + 1, Flag::OnlyB));
        }
        if a.is_empty() {
            heap.push((0, Flag::OnlyA));
        }
        if b.is_empty() {
            heap.push((0, Flag::OnlyB));
        }
        let mut visited: Vec<(Range<LV>, Flag)> = Vec::new();
        loop {
            let Some((key, mut flag)) = heap.pop() else {
                return (Frontier::new(), visited);
            };
            while let Some(&(k2, f2)) = heap.peek() {
                if k2 != key {
                    break;
                }
                heap.pop();
                flag = merge_flag(flag, f2);
            }
            if heap.is_empty() && flag == Flag::Shared {
                let base = if key == 0 { Frontier::new() } else { smallvec::smallvec![key - 1] };
                return (base, visited);
            }
            if key == 0 {
                // Root is the minimum; nothing else can remain.
                debug_assert!(heap.is_empty());
                return (Frontier::new(), visited);
            }
            let lv = key - 1;
            let e = self.entry(lv);
            if let Some(&(k2, _)) = heap.peek()
                && k2 >= 1
                && k2 > e.start
            {
                visited.push((k2..lv + 1, flag));
                heap.push((k2, flag));
                continue;
            }
            visited.push((e.start..lv + 1, flag));
            if e.parents.is_empty() {
                heap.push((0, flag));
            } else {
                for &p in &e.parents {
                    heap.push((p + 1, flag));
                }
            }
        }
    }

    /// Apply the effect of adding events `start..end` (first with `parents`) to a frontier.
    pub fn advance_frontier(frontier: &mut Frontier, parents: &[LV], last: LV) {
        frontier.retain(|f| !parents.contains(f));
        let idx = frontier.partition_point(|&f| f < last);
        frontier.insert(idx, last);
    }
}

/// A run of LVs that were created by one agent with consecutive sequence numbers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AgentSpan {
    pub lv: LV,
    pub agent: u32,
    pub seq: usize,
    pub len: usize,
}

/// Per-agent mapping from sequence numbers to local versions.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AgentInfo {
    pub name: String,
    /// (seq_start, lv_start, len), sorted by seq. Seqs are contiguous from 0.
    pub runs: Vec<(usize, LV, usize)>,
}

impl AgentInfo {
    pub fn next_seq(&self) -> usize {
        self.runs.last().map_or(0, |&(s, _, l)| s + l)
    }
}

/// Maps between local versions and globally unique (agent, seq) ids.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AgentAssignment {
    pub agents: Vec<AgentInfo>,
    /// Sorted by lv, contiguous.
    pub spans: Vec<AgentSpan>,
}

impl AgentAssignment {
    pub fn get_or_create(&mut self, name: &str) -> u32 {
        if let Some(i) = self.agents.iter().position(|a| a.name == name) {
            return i as u32;
        }
        self.agents.push(AgentInfo { name: name.to_string(), runs: Vec::new() });
        (self.agents.len() - 1) as u32
    }

    pub fn find(&self, name: &str) -> Option<u32> {
        self.agents.iter().position(|a| a.name == name).map(|i| i as u32)
    }

    /// Record that LVs `lv..lv+len` belong to `agent` starting at its next seq.
    pub fn assign(&mut self, agent: u32, lv: LV, len: usize) -> usize {
        let a = &mut self.agents[agent as usize];
        let seq = a.next_seq();
        match a.runs.last_mut() {
            Some(last) if last.1 + last.2 == lv => last.2 += len,
            _ => a.runs.push((seq, lv, len)),
        }
        match self.spans.last_mut() {
            Some(s) if s.agent == agent && s.lv + s.len == lv && s.seq + s.len == seq => s.len += len,
            _ => self.spans.push(AgentSpan { lv, agent, seq, len }),
        }
        seq
    }

    pub fn lv_to_agent(&self, lv: LV) -> (u32, usize) {
        let i = self.spans.partition_point(|s| s.lv + s.len <= lv);
        let s = &self.spans[i];
        (s.agent, s.seq + (lv - s.lv))
    }

    /// Longest run starting at `lv` with the same agent and consecutive seqs.
    pub fn span_at(&self, lv: LV) -> AgentSpan {
        let i = self.spans.partition_point(|s| s.lv + s.len <= lv);
        let s = self.spans[i];
        let off = lv - s.lv;
        AgentSpan { lv, agent: s.agent, seq: s.seq + off, len: s.len - off }
    }

    pub fn agent_seq_to_lv(&self, agent: u32, seq: usize) -> Option<LV> {
        let a = &self.agents[agent as usize];
        let i = a.runs.partition_point(|&(s, _, l)| s + l <= seq);
        let &(s, lv, l) = a.runs.get(i)?;
        (seq >= s && seq < s + l).then_some(lv + (seq - s))
    }

    /// Tie-break order for concurrent inserts at the same position: by agent
    /// name, then sequence number. Returns true if `a` sorts before `b`.
    pub fn tie_break_before(&self, a: LV, b: LV) -> bool {
        let (aa, aseq) = self.lv_to_agent(a);
        let (ba, bseq) = self.lv_to_agent(b);
        match self.agents[aa as usize].name.cmp(&self.agents[ba as usize].name) {
            Ordering::Less => true,
            Ordering::Greater => false,
            Ordering::Equal => aseq < bseq,
        }
    }
}

#[cfg(test)]
#[allow(clippy::single_range_in_vec_init)]
mod tests {
    use super::*;

    fn g(entries: &[(usize, usize, &[usize])]) -> Graph {
        let mut g = Graph::default();
        for &(s, e, p) in entries {
            g.push(p, s, e);
        }
        g
    }

    #[test]
    fn diff_basic() {
        // 0..3 chain, 3..5 branch from 1, 5..6 merges 2 and 4
        let gr = g(&[(0, 3, &[]), (3, 5, &[1]), (5, 6, &[2, 4])]);
        assert_eq!(gr.entries.len(), 3);
        assert_eq!(gr.diff(&[2], &[4]), (vec![2..3], vec![3..5]));
        assert_eq!(gr.diff(&[5], &[4]), (vec![2..3, 5..6], vec![]));
        assert_eq!(gr.diff(&[], &[1]), (vec![], vec![0..2]));
        assert!(gr.contains(&[5], 3));
        assert!(!gr.contains(&[2], 3));
        assert_eq!(gr.union(&[2], &[4]).as_slice(), &[2, 4]);
        assert_eq!(gr.union(&[5], &[4]).as_slice(), &[5]);
        let (base, visited) = gr.find_conflicting(&[2], &[4]);
        assert_eq!(base.as_slice(), &[1]);
        assert_eq!(visited.len(), 2);
        let (base, _) = gr.find_conflicting(&[], &[5]);
        assert!(base.is_empty());
    }

    #[test]
    fn find_conflicting_root_concurrency() {
        // Two independent roots.
        let gr = g(&[(0, 2, &[]), (2, 4, &[])]);
        let (base, visited) = gr.find_conflicting(&[1], &[1, 3]);
        assert!(base.is_empty());
        let total: usize = visited.iter().map(|(r, _)| r.len()).sum();
        assert_eq!(total, 4);
    }

    /// Brute-force ancestor set of a frontier (inclusive).
    fn ancestors(g: &Graph, f: &[LV]) -> std::collections::BTreeSet<LV> {
        let mut out = std::collections::BTreeSet::new();
        let mut stack: Vec<LV> = f.to_vec();
        while let Some(v) = stack.pop() {
            if out.insert(v) {
                stack.extend(g.parents_of(v));
            }
        }
        out
    }

    fn expand(r: &[Range<LV>]) -> std::collections::BTreeSet<LV> {
        r.iter().flat_map(|r| r.clone()).collect()
    }

    /// Random DAG: each new run picks 0-2 random existing parents (as a frontier).
    fn random_graph(seed: u64, runs: usize) -> Graph {
        let mut rng = crate::rng::Rng::new(seed);
        let mut g = Graph::default();
        let mut next = 0;
        for _ in 0..runs {
            let len = 1 + rng.below(4);
            let mut parents: Vec<LV> = Vec::new();
            if next > 0 {
                for _ in 0..1 + rng.below(2) {
                    parents.push(rng.below(next));
                }
            }
            // Reduce to a proper frontier (drop parents dominated by others).
            parents.sort_unstable();
            parents.dedup();
            let p2: Vec<LV> = parents
                .iter()
                .copied()
                .filter(|&p| !parents.iter().any(|&q| q != p && ancestors(&g, &[q]).contains(&p)))
                .collect();
            g.push(&p2, next, next + len);
            next += len;
        }
        g
    }

    fn random_frontier(g: &Graph, rng: &mut crate::rng::Rng) -> Vec<LV> {
        let n = g.len();
        let mut f: Vec<LV> = (0..rng.below(3)).map(|_| rng.below(n)).collect();
        f.sort_unstable();
        f.dedup();
        f.iter().copied().filter(|&p| !f.iter().any(|&q| q != p && ancestors(g, &[q]).contains(&p))).collect()
    }

    proptest::proptest! {
        #![proptest_config(proptest::prelude::ProptestConfig::with_cases(300))]
        #[test]
        fn graph_queries_match_brute_force(seed in 0u64..u64::MAX, runs in 1usize..40) {
            let g = random_graph(seed, runs);
            let mut rng = crate::rng::Rng::new(seed ^ 0x9e37);
            for _ in 0..8 {
                let a = random_frontier(&g, &mut rng);
                let b = random_frontier(&g, &mut rng);
                let (aa, bb) = (ancestors(&g, &a), ancestors(&g, &b));
                let (oa, ob) = g.diff(&a, &b);
                proptest::prop_assert_eq!(expand(&oa), aa.difference(&bb).copied().collect());
                proptest::prop_assert_eq!(expand(&ob), bb.difference(&aa).copied().collect());
                proptest::prop_assert_eq!(g.dominates(&a, &b), bb.is_subset(&aa));
                for v in 0..g.len() {
                    proptest::prop_assert_eq!(g.contains(&a, v), aa.contains(&v));
                }
                let u = g.union(&a, &b);
                let uu: std::collections::BTreeSet<LV> = aa.union(&bb).copied().collect();
                proptest::prop_assert_eq!(ancestors(&g, &u), uu.clone());
                // find_conflicting: everything outside the common base must be visited.
                let (base, visited) = g.find_conflicting(&a, &b);
                let bset = ancestors(&g, &base);
                proptest::prop_assert!(bset.is_subset(&aa) && bset.is_subset(&bb));
                let vis = expand(&visited.iter().map(|(r, _)| r.clone()).collect::<Vec<_>>());
                for v in uu.difference(&bset) {
                    proptest::prop_assert!(vis.contains(v));
                }
            }
        }
    }
}
