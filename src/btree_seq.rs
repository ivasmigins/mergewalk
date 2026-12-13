//! Order-statistic B-tree for the transient Eg-walker CRDT.
//!
//! Leaves hold run-length encoded items (runs of consecutively-typed chars that
//! share prepare/effect state). Internal nodes cache three counts per child:
//! raw items, items visible in the prepare version, and items visible in the
//! effect version, so positions in any of the three spaces are O(log n).
//! A side index (`marker`) maps item-id ranges to the leaf holding them, and
//! leaves keep parent pointers, so "where is item X" is also O(log n).

use crate::causalgraph::LV;
use crate::walker::{DelPiece, NONE, PH_BASE, Seq};
use std::cmp::Ordering;
use std::collections::BTreeMap;

const LEAF_MAX: usize = 32;
const NODE_MAX: usize = 16;
const NIL: u32 = u32::MAX;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Run {
    id: LV,
    len: usize,
    /// origin-left of the first item; item k > 0 has origin-left `id + k - 1`.
    ol: LV,
    or: LV,
    /// 0 = not inserted yet, 1 = inserted, 1 + k = deleted k times (prepare version)
    state: u32,
    /// deleted in the effect version
    del: bool,
}

impl Run {
    #[inline]
    fn counts(&self) -> Counts {
        let l = self.len as isize;
        Counts { raw: l, prep: if self.state == 1 { l } else { 0 }, eff: if self.del { 0 } else { l } }
    }

    fn can_append(&self, b: &Run) -> bool {
        self.id + self.len == b.id
            && b.ol == self.id + self.len - 1
            && self.or == b.or
            && self.state == b.state
            && self.del == b.del
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Counts {
    raw: isize,
    prep: isize,
    eff: isize,
}

impl std::ops::AddAssign for Counts {
    fn add_assign(&mut self, o: Counts) {
        self.raw += o.raw;
        self.prep += o.prep;
        self.eff += o.eff;
    }
}
impl std::ops::SubAssign for Counts {
    fn sub_assign(&mut self, o: Counts) {
        self.raw -= o.raw;
        self.prep -= o.prep;
        self.eff -= o.eff;
    }
}

#[derive(Clone, Debug)]
struct Leaf {
    parent: u32,
    next: u32,
    runs: Vec<Run>,
}

#[derive(Clone, Debug)]
struct Node {
    parent: u32,
    leaf_children: bool,
    children: Vec<u32>,
    counts: Vec<Counts>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Cur {
    leaf: u32,
    idx: usize,
    off: usize,
}

#[derive(Clone, Debug)]
pub struct BTreeSeq {
    leaves: Vec<Leaf>,
    nodes: Vec<Node>,
    root: u32,
    height: u32,
    first_leaf: u32,
    total: Counts,
    /// id range start -> (end, leaf)
    marker: BTreeMap<LV, (LV, u32)>,
}

fn new_leaf(parent: u32) -> Leaf {
    Leaf { parent, next: NIL, runs: Vec::with_capacity(LEAF_MAX + 4) }
}

impl BTreeSeq {
    fn bump(&mut self, leaf: u32, d: Counts) {
        if d == Counts::default() {
            return;
        }
        self.total += d;
        let mut child = leaf;
        let mut parent = self.leaves[leaf as usize].parent;
        while parent != NIL {
            let n = &mut self.nodes[parent as usize];
            let i = n.children.iter().position(|&c| c == child).unwrap();
            n.counts[i] += d;
            child = parent;
            parent = n.parent;
        }
    }

    /// Counts of everything before (leaf, idx, off).
    fn pos_before(&self, c: Cur) -> Counts {
        let l = &self.leaves[c.leaf as usize];
        let mut out = Counts::default();
        for r in &l.runs[..c.idx] {
            out += r.counts();
        }
        if c.off > 0 {
            let r = &l.runs[c.idx];
            let o = c.off as isize;
            out.raw += o;
            if r.state == 1 {
                out.prep += o;
            }
            if !r.del {
                out.eff += o;
            }
        }
        let mut child = c.leaf;
        let mut parent = l.parent;
        while parent != NIL {
            let n = &self.nodes[parent as usize];
            for (j, &ch) in n.children.iter().enumerate() {
                if ch == child {
                    break;
                }
                out += n.counts[j];
            }
            child = parent;
            parent = n.parent;
        }
        out
    }

    fn marker_get(&self, id: LV) -> u32 {
        let (_, &(e, leaf)) = self.marker.range(..=id).next_back().expect("id not in marker");
        debug_assert!(id < e, "id {id} not covered");
        leaf
    }

    fn marker_set(&mut self, start: LV, end: LV, leaf: u32) {
        let mut reinsert: Option<(LV, (LV, u32))> = None;
        if let Some((&k, &(e, l))) = self.marker.range(..start).next_back()
            && e > start
        {
            self.marker.insert(k, (start, l));
            if e > end {
                reinsert = Some((end, (e, l)));
            }
        }
        while let Some((&k, &(e, l))) = self.marker.range(start..end).next() {
            self.marker.remove(&k);
            if e > end {
                reinsert = Some((end, (e, l)));
            }
        }
        self.marker.insert(start, (end, leaf));
        if let Some((k, v)) = reinsert {
            self.marker.insert(k, v);
        }
    }

    /// Record that ids `start..end` were just inserted into `leaf`; coalesce.
    fn marker_add(&mut self, start: LV, end: LV, leaf: u32) {
        if let Some((_, v)) = self.marker.range_mut(..start).next_back()
            && v.0 == start
            && v.1 == leaf
        {
            v.0 = end;
            return;
        }
        self.marker.insert(start, (end, leaf));
    }

    fn find_run(&self, leaf: u32, id: LV) -> usize {
        self.leaves[leaf as usize].runs.iter().position(|r| r.id <= id && id < r.id + r.len).expect("id not in leaf")
    }

    fn find_prep(&self, pos: usize) -> Cur {
        let mut pos = pos as isize;
        let mut node = self.root;
        for _ in 0..self.height {
            let n = &self.nodes[node as usize];
            let mut i = 0;
            while pos >= n.counts[i].prep {
                pos -= n.counts[i].prep;
                i += 1;
            }
            node = n.children[i];
        }
        for (idx, r) in self.leaves[node as usize].runs.iter().enumerate() {
            let p = if r.state == 1 { r.len as isize } else { 0 };
            if pos < p {
                return Cur { leaf: node, idx, off: pos as usize };
            }
            pos -= p;
        }
        panic!("prepare position out of range");
    }

    fn normalize(&self, mut c: Cur) -> Cur {
        loop {
            let l = &self.leaves[c.leaf as usize];
            if c.idx < l.runs.len() {
                if c.off < l.runs[c.idx].len {
                    return c;
                }
                c.idx += 1;
                c.off = 0;
                continue;
            }
            if l.next == NIL {
                return c;
            }
            c = Cur { leaf: l.next, idx: 0, off: 0 };
        }
    }

    fn run_at(&self, c: Cur) -> Option<&Run> {
        self.leaves[c.leaf as usize].runs.get(c.idx)
    }

    fn split_run(&mut self, leaf: u32, idx: usize, off: usize) {
        let runs = &mut self.leaves[leaf as usize].runs;
        let r = &mut runs[idx];
        debug_assert!(off > 0 && off < r.len);
        let tail = Run { id: r.id + off, len: r.len - off, ol: r.id + off - 1, or: r.or, state: r.state, del: r.del };
        r.len = off;
        runs.insert(idx + 1, tail);
    }

    /// Merge run idx with its neighbours where possible.
    fn try_merge(&mut self, leaf: u32, idx: usize) {
        let runs = &mut self.leaves[leaf as usize].runs;
        if idx + 1 < runs.len() && runs[idx].can_append(&runs[idx + 1]) {
            runs[idx].len += runs[idx + 1].len;
            runs.remove(idx + 1);
        }
        if idx > 0 && runs[idx - 1].can_append(&runs[idx]) {
            runs[idx - 1].len += runs[idx].len;
            runs.remove(idx);
        }
    }

    fn set_parent(&mut self, child: u32, is_leaf: bool, parent: u32) {
        if is_leaf {
            self.leaves[child as usize].parent = parent;
        } else {
            self.nodes[child as usize].parent = parent;
        }
    }

    fn node_total(&self, child: u32, is_leaf: bool) -> Counts {
        let mut c = Counts::default();
        if is_leaf {
            for r in &self.leaves[child as usize].runs {
                c += r.counts();
            }
        } else {
            for x in &self.nodes[child as usize].counts {
                c += *x;
            }
        }
        c
    }

    fn insert_child(&mut self, parent: u32, after: u32, new_child: u32, new_counts: Counts, is_leaf: bool) {
        if parent == NIL {
            let old_counts = self.node_total(after, is_leaf);
            let id = self.nodes.len() as u32;
            self.nodes.push(Node {
                parent: NIL,
                leaf_children: is_leaf,
                children: vec![after, new_child],
                counts: vec![old_counts, new_counts],
            });
            self.set_parent(after, is_leaf, id);
            self.set_parent(new_child, is_leaf, id);
            self.root = id;
            self.height += 1;
            return;
        }
        let n = &mut self.nodes[parent as usize];
        let i = n.children.iter().position(|&c| c == after).unwrap();
        n.counts[i] -= new_counts;
        n.children.insert(i + 1, new_child);
        n.counts.insert(i + 1, new_counts);
        let over = n.children.len() > NODE_MAX;
        self.set_parent(new_child, is_leaf, parent);
        if over {
            self.split_node(parent);
        }
    }

    fn split_node(&mut self, node: u32) {
        let id = self.nodes.len() as u32;
        let n = &mut self.nodes[node as usize];
        let half = n.children.len() / 2;
        let children = n.children.split_off(half);
        let counts = n.counts.split_off(half);
        let leaf_children = n.leaf_children;
        let parent = n.parent;
        let mut total = Counts::default();
        for c in &counts {
            total += *c;
        }
        for &c in &children {
            self.set_parent(c, leaf_children, id);
        }
        self.nodes.push(Node { parent, leaf_children, children, counts });
        self.insert_child(parent, node, id, total, false);
    }

    fn maybe_split_leaf(&mut self, leaf: u32) {
        if self.leaves[leaf as usize].runs.len() <= LEAF_MAX {
            return;
        }
        let id = self.leaves.len() as u32;
        let l = &mut self.leaves[leaf as usize];
        let half = l.runs.len() / 2;
        let mut moved = Vec::with_capacity(LEAF_MAX + 4);
        moved.extend(l.runs.drain(half..));
        let parent = l.parent;
        let next = l.next;
        l.next = id;
        let mut total = Counts::default();
        for r in &moved {
            total += r.counts();
        }
        let ranges: Vec<(LV, LV)> = moved.iter().map(|r| (r.id, r.id + r.len)).collect();
        self.leaves.push(Leaf { parent, next, runs: moved });
        for (s, e) in ranges {
            self.marker_set(s, e, id);
        }
        self.insert_child(parent, leaf, id, total, true);
    }

    /// Debug view: (id, prepare state, effect-deleted) for every item, in order.
    pub fn items(&self) -> Vec<(LV, u32, bool)> {
        let mut out = Vec::new();
        let mut leaf = self.first_leaf;
        while leaf != NIL {
            for r in &self.leaves[leaf as usize].runs {
                for k in 0..r.len {
                    out.push((r.id + k, r.state, r.del));
                }
            }
            leaf = self.leaves[leaf as usize].next;
        }
        out
    }

    /// Number of RLE runs (for statistics).
    pub fn num_runs(&self) -> usize {
        self.leaves.iter().map(|l| l.runs.len()).sum()
    }

    /// Check all structural invariants (used by tests).
    pub fn check(&self) {
        let mut total = Counts::default();
        let mut leaf = self.first_leaf;
        let mut nleaves = 0;
        while leaf != NIL {
            nleaves += 1;
            let l = &self.leaves[leaf as usize];
            for r in &l.runs {
                total += r.counts();
                assert!(r.len > 0);
                assert_eq!(self.marker_get(r.id), leaf, "marker wrong for {}", r.id);
                assert_eq!(self.marker_get(r.id + r.len - 1), leaf, "marker wrong for {}", r.id + r.len - 1);
            }
            leaf = l.next;
        }
        assert_eq!(nleaves, self.leaves.len());
        assert_eq!(total, self.total);
        for (i, n) in self.nodes.iter().enumerate() {
            for (j, &c) in n.children.iter().enumerate() {
                assert_eq!(self.node_total(c, n.leaf_children), n.counts[j]);
                let p = if n.leaf_children { self.leaves[c as usize].parent } else { self.nodes[c as usize].parent };
                assert_eq!(p, i as u32);
            }
        }
    }
}

impl Seq for BTreeSeq {
    fn with_placeholder(len: usize) -> Self {
        let mut leaf = new_leaf(NIL);
        let mut marker = BTreeMap::new();
        if len > 0 {
            leaf.runs.push(Run { id: PH_BASE, len, ol: NONE, or: NONE, state: 1, del: false });
            marker.insert(PH_BASE, (PH_BASE + len, 0));
        }
        let total = Counts { raw: len as isize, prep: len as isize, eff: len as isize };
        BTreeSeq { leaves: vec![leaf], nodes: Vec::new(), root: 0, height: 0, first_leaf: 0, total, marker }
    }

    fn insert(&mut self, id: LV, len: usize, pos: usize, before: &dyn Fn(LV, LV) -> bool) -> usize {
        let (ol, start) = if pos == 0 {
            (NONE, self.normalize(Cur { leaf: self.first_leaf, idx: 0, off: 0 }))
        } else {
            let c = self.find_prep(pos - 1);
            let r = &self.leaves[c.leaf as usize].runs[c.idx];
            (r.id + c.off, self.normalize(Cur { off: c.off + 1, ..c }))
        };
        // origin_right: first item at or after `start` that exists in the prepare
        // version. The runs skipped on the way (all not-yet-inserted, i.e.
        // concurrent with this insert) form the region we must integrate into.
        let mut c = start;
        let mut region: Vec<(LV, LV, usize)> = Vec::new(); // (id_start, id_end, order)
        let or = loop {
            match self.run_at(c) {
                None => break NONE,
                Some(r) if r.state != 0 => break r.id + c.off,
                Some(r) => {
                    region.push((r.id, r.id + r.len, region.len()));
                    c = self.normalize(Cur { idx: c.idx + 1, off: 0, ..c });
                }
            }
        };

        // Integrate (YjsMod / FugueMax) among the concurrent items between the origins.
        //
        // Every item compared lies strictly between `ol` and `or`, so its origins can
        // be ordered against ours without touching the tree: an origin-left that was
        // already scanned is to the right of `ol` (Greater); any other origin-left is
        // left of `ol` (Less). An origin-right still ahead in the region is left of
        // `or` (Less); any other is right of it (Greater).
        let mut dest = start;
        if !region.is_empty() {
            let order = region.clone();
            region.sort_unstable_by_key(|x| x.0);
            let region_idx = |id: LV| -> Option<usize> {
                if id == NONE {
                    return None;
                }
                let i = region.partition_point(|x| x.0 <= id);
                (i > 0 && id < region[i - 1].1).then(|| region[i - 1].2)
            };
            let mut scanning = false;
            let mut c = start;
            for (i, &(rid, _, _)) in order.iter().enumerate() {
                if !scanning {
                    dest = c;
                }
                let r = *self.run_at(c).unwrap();
                debug_assert_eq!(r.id, rid);
                debug_assert_eq!(c.off, 0);
                let oleft = if r.ol == ol {
                    Ordering::Equal
                } else if region_idx(r.ol).is_some_and(|k| k < i) {
                    Ordering::Greater
                } else {
                    Ordering::Less
                };
                match oleft {
                    Ordering::Less => break,
                    Ordering::Greater => {}
                    Ordering::Equal => {
                        let oright = if r.or == or {
                            Ordering::Equal
                        } else if region_idx(r.or).is_some_and(|k| k > i) {
                            Ordering::Less
                        } else {
                            Ordering::Greater
                        };
                        match oright {
                            Ordering::Equal => {
                                if before(id, r.id) {
                                    break;
                                }
                                scanning = false;
                            }
                            Ordering::Less => scanning = true,
                            Ordering::Greater => scanning = false,
                        }
                    }
                }
                c = self.normalize(Cur { idx: c.idx + 1, off: 0, ..c });
                if i + 1 == order.len() && !scanning {
                    dest = c;
                }
            }
        }

        // Insert the new run at `dest`.
        let leaf = dest.leaf;
        let mut idx = dest.idx;
        if dest.off > 0 {
            self.split_run(leaf, idx, dest.off);
            idx += 1;
        }
        let run = Run { id, len, ol, or, state: 1, del: false };
        let runs = &mut self.leaves[leaf as usize].runs;
        let at = if idx > 0 && runs[idx - 1].can_append(&run) {
            let prev = &mut runs[idx - 1];
            let off = prev.len;
            prev.len += len;
            Cur { leaf, idx: idx - 1, off }
        } else {
            runs.insert(idx, run);
            Cur { leaf, idx, off: 0 }
        };
        self.marker_add(id, id + len, leaf);
        let l = len as isize;
        self.bump(leaf, Counts { raw: l, prep: l, eff: l });
        let eff = self.pos_before(at).eff as usize;
        self.maybe_split_leaf(leaf);
        eff
    }

    fn delete(&mut self, pos: usize, len: usize, out: &mut Vec<DelPiece>) {
        let mut remaining = len;
        while remaining > 0 {
            let c = self.find_prep(pos);
            let leaf = c.leaf;
            let mut idx = c.idx;
            let k = remaining.min(self.leaves[leaf as usize].runs[idx].len - c.off);
            if c.off > 0 {
                self.split_run(leaf, idx, c.off);
                idx += 1;
            }
            if k < self.leaves[leaf as usize].runs[idx].len {
                self.split_run(leaf, idx, k);
            }
            let r = self.leaves[leaf as usize].runs[idx];
            debug_assert_eq!(r.state, 1);
            let effect = if r.del { None } else { Some(self.pos_before(Cur { leaf, idx, off: 0 }).eff as usize) };
            let rr = &mut self.leaves[leaf as usize].runs[idx];
            rr.state += 1;
            rr.del = true;
            let ki = k as isize;
            self.bump(leaf, Counts { raw: 0, prep: -ki, eff: if r.del { 0 } else { -ki } });
            out.push(DelPiece { target: r.id, len: k, effect });
            self.try_merge(leaf, idx);
            self.maybe_split_leaf(leaf);
            remaining -= k;
        }
    }

    fn adjust(&mut self, id: LV, len: usize, delta: i32) {
        let end = id + len;
        let mut cur = id;
        while cur < end {
            let leaf = self.marker_get(cur);
            let mut idx = self.find_run(leaf, cur);
            let mut dprep = 0isize;
            // Walk consecutive runs in this leaf while their ids continue the range
            // (common: one typed run fragmented by deletes), bumping counts once.
            loop {
                let r = self.leaves[leaf as usize].runs[idx];
                let off = cur - r.id;
                let k = (end - cur).min(r.len - off);
                if off > 0 {
                    self.split_run(leaf, idx, off);
                    idx += 1;
                }
                if k < self.leaves[leaf as usize].runs[idx].len {
                    self.split_run(leaf, idx, k);
                }
                let rr = &mut self.leaves[leaf as usize].runs[idx];
                let before = rr.counts().prep;
                let s = rr.state as i32 + delta;
                debug_assert!(s >= 0);
                rr.state = s as u32;
                dprep += rr.counts().prep - before;
                cur += k;
                let runs = &self.leaves[leaf as usize].runs;
                if cur >= end || idx + 1 >= runs.len() || runs[idx + 1].id != cur {
                    break;
                }
                idx += 1;
            }
            self.bump(leaf, Counts { raw: 0, prep: dprep, eff: 0 });
            self.leaves[leaf as usize].runs.dedup_by(|later, earlier| {
                if earlier.can_append(later) {
                    earlier.len += later.len;
                    true
                } else {
                    false
                }
            });
            self.maybe_split_leaf(leaf);
        }
    }

    fn heap_size(&self) -> usize {
        use std::mem::size_of;
        self.leaves.len() * (size_of::<Leaf>() + (LEAF_MAX + 4) * size_of::<Run>())
            + self.nodes.len() * (size_of::<Node>() + (NODE_MAX + 1) * (4 + size_of::<Counts>()))
            + self.marker.len() * 40
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::naive_seq::NaiveSeq;
    use proptest::prelude::*;

    #[derive(Clone, Debug)]
    enum Op {
        Ins(usize, usize),
        Del(usize, usize),
        Toggle(usize),
    }

    fn op() -> impl Strategy<Value = Op> {
        prop_oneof![
            4 => (0usize..1000, 1usize..6).prop_map(|(p, l)| Op::Ins(p, l)),
            2 => (0usize..1000, 1usize..5).prop_map(|(p, l)| Op::Del(p, l)),
            2 => (0usize..1000).prop_map(Op::Toggle),
        ]
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(400))]
        /// The B-tree and the naive Vec must agree on item order, states and
        /// every returned position, under random inserts, deletes, retreats and advances.
        #[test]
        fn btree_matches_naive(ph in 0usize..20, ops in prop::collection::vec(op(), 1..300)) {
            let mut a = BTreeSeq::with_placeholder(ph);
            let mut b = NaiveSeq::with_placeholder(ph);
            let before = |x: LV, y: LV| x % 7 < y % 7 || (x % 7 == y % 7 && x < y);
            let mut next_id = 0usize;
            let mut inserted: Vec<(LV, usize, bool)> = Vec::new(); // (id, len, currently retreated)
            let mut prep_len = ph;
            for o in ops {
                match o {
                    Op::Ins(p, l) => {
                        let p = p % (prep_len + 1);
                        let ea = a.insert(next_id, l, p, &before);
                        let eb = b.insert(next_id, l, p, &before);
                        prop_assert_eq!(ea, eb);
                        inserted.push((next_id, l, false));
                        next_id += l;
                        prep_len += l;
                    }
                    Op::Del(p, l) => {
                        if prep_len == 0 { continue; }
                        let p = p % prep_len;
                        let l = l.min(prep_len - p);
                        let (mut pa, mut pb) = (vec![], vec![]);
                        a.delete(p, l, &mut pa);
                        b.delete(p, l, &mut pb);
                        let expand = |v: &Vec<DelPiece>| v.iter().flat_map(|d| (0..d.len).map(move |k| (d.target + k, d.effect.is_some()))).collect::<Vec<_>>();
                        prop_assert_eq!(expand(&pa), expand(&pb));
                        let eff = |v: &Vec<DelPiece>| v.iter().filter_map(|d| d.effect.map(|e| (e, d.len))).fold(Vec::<(usize, usize)>::new(), |mut acc, (e, l)| { for _ in 0..l { acc.push((e, 1)); } acc });
                        prop_assert_eq!(eff(&pa), eff(&pb));
                        prep_len -= l;
                    }
                    Op::Toggle(i) => {
                        // Retreat or re-advance a whole insert whose items are all
                        // plainly inserted (or all not-yet-inserted).
                        if inserted.is_empty() { continue; }
                        let i = i % inserted.len();
                        let (id, l, retreated) = inserted[i];
                        let items = a.items();
                        let want = if retreated { 0 } else { 1 };
                        if !(id..id + l).all(|x| items.iter().any(|&(y, s, _)| y == x && s == want)) { continue; }
                        let d = if retreated { 1 } else { -1 };
                        a.adjust(id, l, d);
                        b.adjust(id, l, d);
                        inserted[i].2 = !retreated;
                        if retreated { prep_len += l } else { prep_len -= l }
                    }
                }
                a.check();
            }
            prop_assert_eq!(a.items(), b.items());
        }
    }
}
