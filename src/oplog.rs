//! The operation log: event graph + run-length encoded text operations.
//!
//! This is the *only* persistent state of an Eg-walker document (besides an
//! optional cached copy of the current text). There is no CRDT metadata at rest.

use crate::causalgraph::{AgentAssignment, Frontier, Graph, LV};
use std::ops::Range;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum OpKind {
    Ins,
    Del,
}

/// A run of single-character operations performed by consecutive LVs.
///
/// * `Ins`: event `lv + k` inserts the k-th char of the content at `pos + k`.
/// * `Del`, `fwd`: every event deletes the char at `pos` (the delete key).
/// * `Del`, `!fwd`: event `lv + k` deletes the char at `pos - k` (backspace).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OpRun {
    pub lv: LV,
    pub len: usize,
    pub kind: OpKind,
    pub pos: usize,
    pub fwd: bool,
    /// Byte range into [`OpLog::content`] (inserts only).
    pub content: (u32, u32),
}

impl OpRun {
    pub fn end(&self) -> LV {
        self.lv + self.len
    }

    /// Position touched by the event at offset `k` within this run.
    pub fn pos_at(&self, k: usize) -> usize {
        match (self.kind, self.fwd) {
            (OpKind::Ins, _) => self.pos + k,
            (OpKind::Del, true) => self.pos,
            (OpKind::Del, false) => self.pos - k,
        }
    }
}

/// A borrowed slice of an [`OpRun`].
#[derive(Clone, Copy, Debug)]
pub struct OpSlice<'a> {
    pub lv: LV,
    pub len: usize,
    pub kind: OpKind,
    /// Position of the first event.
    pub pos: usize,
    pub fwd: bool,
    pub content: &'a str,
}

impl OpSlice<'_> {
    /// For a delete slice, the range of (pre-delete) positions removed.
    pub fn del_range(&self) -> Range<usize> {
        if self.fwd { self.pos..self.pos + self.len } else { self.pos + 1 - self.len..self.pos + 1 }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OpLog {
    pub graph: Graph,
    pub agents: AgentAssignment,
    pub ops: Vec<OpRun>,
    /// Concatenated content of all inserts, in LV order.
    pub content: String,
    /// Current version (all events).
    pub frontier: Frontier,
    /// Set once any non-ASCII content is inserted (ASCII allows O(1) slicing).
    pub non_ascii: bool,
}

/// Byte offset of the `n`-th char of `s`.
#[inline]
pub fn char_to_byte(s: &str, n: usize) -> usize {
    if s.len() == s.chars().count() {
        return n;
    }
    s.char_indices().nth(n).map_or(s.len(), |(i, _)| i)
}

impl OpLog {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.graph.len()
    }

    pub fn is_empty(&self) -> bool {
        self.graph.is_empty()
    }

    pub fn get_or_create_agent(&mut self, name: &str) -> u32 {
        self.agents.get_or_create(name)
    }

    fn push_op(&mut self, lv: LV, len: usize, kind: OpKind, pos: usize, content: &str) {
        let c0 = self.content.len() as u32;
        self.content.push_str(content);
        let c1 = self.content.len() as u32;
        if !content.is_ascii() {
            self.non_ascii = true;
        }
        if let Some(last) = self.ops.last_mut()
            && last.end() == lv
            && last.kind == kind
        {
            match kind {
                OpKind::Ins if last.pos + last.len == pos && last.content.1 == c0 => {
                    last.len += len;
                    last.content.1 = c1;
                    return;
                }
                OpKind::Del if (last.fwd || last.len == 1) && last.pos == pos => {
                    last.fwd = true;
                    last.len += len;
                    return;
                }
                OpKind::Del
                    if len == 1
                        && (!last.fwd || last.len == 1)
                        && last.pos >= last.len
                        && last.pos - last.len == pos =>
                {
                    last.fwd = false;
                    last.len += 1;
                    return;
                }
                _ => {}
            }
        }
        self.ops.push(OpRun { lv, len, kind, pos, fwd: true, content: (c0, c1) });
    }

    /// Append `len` new events by `agent` whose first event has `parents`.
    fn push_events(&mut self, agent: u32, parents: &[LV], len: usize) -> Range<LV> {
        let start = self.len();
        let end = start + len;
        self.graph.push(parents, start, end);
        self.agents.assign(agent, start, len);
        Graph::advance_frontier(&mut self.frontier, parents, end - 1);
        start..end
    }

    /// Insert `text` at `pos` in the document at version `parents`.
    pub fn add_insert_at(&mut self, agent: u32, parents: &[LV], pos: usize, text: &str) -> Range<LV> {
        let len = text.chars().count();
        assert!(len > 0);
        let r = self.push_events(agent, parents, len);
        self.push_op(r.start, len, OpKind::Ins, pos, text);
        r
    }

    /// Delete `len` chars starting at `pos` in the document at version `parents`.
    pub fn add_delete_at(&mut self, agent: u32, parents: &[LV], pos: usize, len: usize) -> Range<LV> {
        assert!(len > 0);
        let r = self.push_events(agent, parents, len);
        self.push_op(r.start, len, OpKind::Del, pos, "");
        r
    }

    pub fn add_insert(&mut self, agent: u32, pos: usize, text: &str) -> Range<LV> {
        let f = self.frontier.clone();
        self.add_insert_at(agent, &f, pos, text)
    }

    pub fn add_delete(&mut self, agent: u32, pos: usize, len: usize) -> Range<LV> {
        let f = self.frontier.clone();
        self.add_delete_at(agent, &f, pos, len)
    }

    /// Append a pre-built run of events (used by decoding and sync). The run
    /// must be new to this oplog. `op.fwd` / `op.len` are taken as given.
    #[allow(clippy::too_many_arguments)]
    pub fn push_raw(
        &mut self,
        agent: u32,
        parents: &[LV],
        kind: OpKind,
        pos: usize,
        fwd: bool,
        len: usize,
        content: &str,
    ) -> Range<LV> {
        let r = self.push_events(agent, parents, len);
        match (kind, fwd) {
            (OpKind::Ins, _) => self.push_op(r.start, len, kind, pos, content),
            (OpKind::Del, true) => self.push_op(r.start, len, kind, pos, ""),
            (OpKind::Del, false) => {
                for k in 0..len {
                    self.push_op(r.start + k, 1, OpKind::Del, pos - k, "");
                }
            }
        }
        r
    }

    /// Index of the op run containing `lv`.
    pub fn op_idx(&self, lv: LV) -> usize {
        self.ops.partition_point(|o| o.end() <= lv)
    }

    /// Slice of the op run at index `i`, restricted to `range`.
    pub fn slice_op(&self, i: usize, range: Range<LV>) -> OpSlice<'_> {
        let o = &self.ops[i];
        let start = range.start.max(o.lv);
        let end = range.end.min(o.end());
        let off = start - o.lv;
        let len = end - start;
        let content = if o.kind == OpKind::Ins && !self.non_ascii {
            let b0 = o.content.0 as usize + off;
            &self.content[b0..b0 + len]
        } else if o.kind == OpKind::Ins {
            let full = &self.content[o.content.0 as usize..o.content.1 as usize];
            let b0 = char_to_byte(full, off);
            let rest = &full[b0..];
            let b1 = char_to_byte(rest, len);
            &rest[..b1]
        } else {
            ""
        };
        OpSlice { lv: start, len, kind: o.kind, pos: o.pos_at(off), fwd: o.fwd, content }
    }

    /// Iterate the op slices covering `range` (ascending).
    pub fn ops_in(&self, range: Range<LV>) -> impl Iterator<Item = OpSlice<'_>> + '_ {
        let mut i = self.op_idx(range.start);
        std::iter::from_fn(move || {
            if i >= self.ops.len() || self.ops[i].lv >= range.end {
                return None;
            }
            let s = self.slice_op(i, range.clone());
            i += 1;
            Some(s)
        })
    }

    /// Per-agent "next sequence number": a version vector.
    pub fn version_vector(&self) -> Vec<(String, usize)> {
        self.agents.agents.iter().map(|a| (a.name.clone(), a.next_seq())).collect()
    }

    /// LV ranges (ascending, coalesced) that are not covered by a remote version vector.
    pub fn missing_from(&self, vv: &[(String, usize)]) -> Vec<Range<LV>> {
        let mut out: Vec<Range<LV>> = Vec::new();
        for (ai, a) in self.agents.agents.iter().enumerate() {
            let have = vv.iter().find(|(n, _)| *n == a.name).map_or(0, |&(_, s)| s);
            let next = a.next_seq();
            if have >= next {
                continue;
            }
            for &(s, lv, l) in &a.runs {
                if s + l <= have {
                    continue;
                }
                let skip = have.saturating_sub(s);
                out.push(lv + skip..lv + l);
            }
            let _ = ai;
        }
        out.sort_by_key(|r| r.start);
        let mut merged: Vec<Range<LV>> = Vec::new();
        for r in out {
            match merged.last_mut() {
                Some(l) if l.end == r.start => l.end = r.end,
                _ => merged.push(r),
            }
        }
        merged
    }

    /// Approximate heap bytes held by this oplog.
    pub fn heap_size(&self) -> usize {
        use std::mem::size_of;
        let g: usize = self.graph.entries.capacity() * size_of::<crate::causalgraph::GraphEntry>()
            + self
                .graph
                .entries
                .iter()
                .map(|e| if e.parents.spilled() { e.parents.capacity() * 8 } else { 0 })
                .sum::<usize>();
        let a: usize = self.agents.spans.capacity() * size_of::<crate::causalgraph::AgentSpan>()
            + self.agents.agents.iter().map(|a| a.name.capacity() + a.runs.capacity() * 24).sum::<usize>();
        g + a + self.ops.capacity() * size_of::<OpRun>() + self.content.capacity()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rle_typing_and_backspace() {
        let mut o = OpLog::new();
        let a = o.get_or_create_agent("a");
        o.add_insert(a, 0, "h");
        o.add_insert(a, 1, "e");
        o.add_insert(a, 2, "llo");
        assert_eq!(o.ops.len(), 1);
        o.add_delete(a, 4, 1);
        o.add_delete(a, 3, 1);
        o.add_delete(a, 2, 1);
        assert_eq!(o.ops.len(), 2);
        assert!(!o.ops[1].fwd);
        o.add_delete(a, 0, 1);
        o.add_delete(a, 0, 1);
        assert_eq!(o.ops.len(), 3);
        assert_eq!(o.graph.entries.len(), 1);
        let s: Vec<_> = o.ops_in(1..4).collect();
        assert_eq!(s[0].content, "ell");
        assert_eq!(s[0].pos, 1);
    }

    proptest::proptest! {
        #![proptest_config(proptest::prelude::ProptestConfig::with_cases(300))]
        /// Random local editing with typing/backspace bias: RLE ops must replay to
        /// the same text as a plain Vec<char>, and slicing any LV range must agree
        /// with per-event expansion.
        #[test]
        fn rle_ops_replay_and_slice(seed in 0u64..u64::MAX, n in 1usize..300) {
            let mut rng = crate::rng::Rng::new(seed);
            let mut o = OpLog::new();
            let a = o.get_or_create_agent("a");
            let mut doc: Vec<char> = Vec::new();
            let mut cursor = 0usize;
            let alphabet = ['a', 'b', 'é', '😀', ' '];
            for _ in 0..n {
                if rng.chance(0.2) { cursor = rng.below(doc.len() + 1); }
                cursor = cursor.min(doc.len());
                if doc.is_empty() || rng.chance(0.65) {
                    let len = 1 + rng.below(3);
                    let s: String = (0..len).map(|_| alphabet[rng.below(alphabet.len())]).collect();
                    o.add_insert(a, cursor, &s);
                    for (k, c) in s.chars().enumerate() { doc.insert(cursor + k, c); }
                    cursor += len;
                } else if rng.chance(0.5) && cursor > 0 {
                    o.add_delete(a, cursor - 1, 1); // backspace
                    doc.remove(cursor - 1);
                    cursor -= 1;
                } else {
                    let p = cursor.min(doc.len() - 1);
                    let len = (1 + rng.below(3)).min(doc.len() - p);
                    o.add_delete(a, p, len);
                    doc.drain(p..p + len);
                }
            }
            let expect: String = doc.iter().collect();
            proptest::prop_assert_eq!(crate::reference::linear_replay(&o), expect);
            proptest::prop_assert!(o.ops.len() <= n);
            // Per-event expansion vs slicing an arbitrary range.
            let total = o.len();
            let s = rng.below(total);
            let e = s + 1 + rng.below(total - s);
            let sliced: usize = o.ops_in(s..e).map(|op| op.len).sum();
            proptest::prop_assert_eq!(sliced, e - s);
            let mut ins_chars = String::new();
            for v in s..e {
                for op in o.ops_in(v..v + 1) {
                    if op.kind == OpKind::Ins { ins_chars.push_str(op.content); }
                }
            }
            let joined: String = o.ops_in(s..e).filter(|op| op.kind == OpKind::Ins).map(|op| op.content.to_string()).collect();
            proptest::prop_assert_eq!(joined, ins_chars);
        }
    }
}
