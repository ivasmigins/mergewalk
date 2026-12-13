//! The naive reference CRDT used as the fuzzing oracle.
//!
//! It keeps *every* item ever inserted (a tombstone CRDT), and for each event
//! recomputes the full set of ancestors from scratch to decide which items were
//! visible to the author of that event. This is O(n^2) and deliberately shares
//! no code with the Eg-walker implementation except the oplog it reads.
//!
//! Ordering semantics (YjsMod / FugueMax, as used by diamond-types):
//! an insert at visible position `p` in its parent version gets
//! `origin_left` = the visible item at `p - 1`, and `origin_right` = the first
//! item after `origin_left` that exists in the parent version (deleted or not).
//! Concurrent inserts between those origins are ordered by the YjsMod rule, with
//! ties broken by (agent name, seq).

use crate::causalgraph::LV;
use crate::oplog::{OpKind, OpLog};

#[derive(Clone, Debug)]
struct Item {
    id: LV,
    origin_left: Option<LV>,
    origin_right: Option<LV>,
    ch: char,
}

/// Replay `oplog` with the reference CRDT and return the final document.
pub fn reference_replay(oplog: &OpLog) -> String {
    let n = oplog.len();
    let mut items: Vec<Item> = Vec::new();
    // target item id of each delete event (usize::MAX for inserts)
    let mut del_target: Vec<LV> = vec![usize::MAX; n];

    for lv in 0..n {
        // Ancestor set of this event's parents, computed from scratch.
        let parents = oplog.graph.parents_of(lv);
        let anc = ancestors(oplog, &parents, n);
        let exists = |id: LV| anc[id];
        let mut deleted_in = vec![false; n];
        for d in 0..lv {
            if anc[d] && del_target[d] != usize::MAX {
                deleted_in[del_target[d]] = true;
            }
        }
        let visible: Vec<usize> = (0..items.len()).filter(|&i| exists(items[i].id) && !deleted_in[items[i].id]).collect();

        let op = oplog.ops_in(lv..lv + 1).next().unwrap();
        match op.kind {
            OpKind::Ins => {
                let ch = op.content.chars().next().unwrap();
                let p = op.pos;
                let left_idx: Option<usize> = if p == 0 { None } else { Some(visible[p - 1]) };
                let start = left_idx.map_or(0, |i| i + 1);
                let right_idx = (start..items.len()).find(|&i| exists(items[i].id));
                let item = Item {
                    id: lv,
                    origin_left: left_idx.map(|i| items[i].id),
                    origin_right: right_idx.map(|i| items[i].id),
                    ch,
                };
                let dest = integrate(oplog, &items, &item, left_idx, right_idx, start);
                items.insert(dest, item);
            }
            OpKind::Del => {
                del_target[lv] = items[visible[op.pos]].id;
            }
        }
    }
    let deleted: std::collections::HashSet<LV> = del_target.iter().copied().filter(|&t| t != usize::MAX).collect();
    items.iter().filter(|i| !deleted.contains(&i.id)).map(|i| i.ch).collect()
}

fn ancestors(oplog: &OpLog, frontier: &[LV], n: usize) -> Vec<bool> {
    let mut seen = vec![false; n];
    let mut stack: Vec<LV> = frontier.to_vec();
    while let Some(v) = stack.pop() {
        if seen[v] {
            continue;
        }
        seen[v] = true;
        stack.extend(oplog.graph.parents_of(v));
    }
    seen
}

fn integrate(oplog: &OpLog, items: &[Item], item: &Item, left_idx: Option<usize>, right_idx: Option<usize>, start: usize) -> usize {
    let pos_of = |id: Option<LV>, none: isize| -> isize {
        match id {
            None => none,
            Some(id) => items.iter().position(|it| it.id == id).unwrap() as isize,
        }
    };
    let left = left_idx.map_or(-1, |i| i as isize);
    let right = right_idx.map_or(items.len() as isize, |i| i as isize);
    let mut scanning = false;
    let mut dest = start;
    let mut i = start;
    loop {
        if !scanning {
            dest = i;
        }
        if i as isize == right || i == items.len() {
            break;
        }
        let other = &items[i];
        let oleft = pos_of(other.origin_left, -1);
        if oleft < left {
            break;
        }
        if oleft == left {
            let oright = pos_of(other.origin_right, items.len() as isize);
            if oright == right {
                if oplog.agents.tie_break_before(item.id, other.id) {
                    break;
                }
                scanning = false;
            } else if oright < right {
                scanning = true;
            } else {
                scanning = false;
            }
        }
        i += 1;
    }
    dest
}

/// Apply the oplog's operations to a plain string in LV order, ignoring
/// concurrency. Only valid for purely sequential histories.
pub fn linear_replay(oplog: &OpLog) -> String {
    let mut doc: Vec<char> = Vec::new();
    for o in oplog.ops_in(0..oplog.len()) {
        match o.kind {
            OpKind::Ins => {
                doc.splice(o.pos..o.pos, o.content.chars());
            }
            OpKind::Del => {
                doc.drain(o.del_range());
            }
        }
    }
    doc.into_iter().collect()
}
