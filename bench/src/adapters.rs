//! One small adapter per implementation: build a document from a trace (untimed
//! setup), serialise it to the implementation's native format, and load it back.

use mergewalk::trace::{TraceData, agent_name};

pub const IMPLS: &[&str] = &["egwalker", "diamond-types", "automerge", "yrs"];

/// For each txn, the txns (ancestors of its parents) that a per-agent replica
/// must merge before applying it. Returns them in ascending (topological) order.
struct AncestorTracker {
    /// in_doc[agent][txn]
    in_doc: Vec<Vec<bool>>,
}

impl AncestorTracker {
    fn new(agents: usize, txns: usize) -> Self {
        AncestorTracker { in_doc: vec![vec![false; txns]; agents] }
    }

    fn missing(&mut self, t: &TraceData, agent: usize, parents: &[usize]) -> Vec<usize> {
        let have = &mut self.in_doc[agent];
        let mut out = Vec::new();
        let mut stack: Vec<usize> = parents.to_vec();
        while let Some(x) = stack.pop() {
            if have[x] {
                continue;
            }
            have[x] = true;
            out.push(x);
            stack.extend(t.txns[x].parents.iter().copied());
        }
        out.sort_unstable();
        out
    }

    fn mark(&mut self, agent: usize, txn: usize) {
        self.in_doc[agent][txn] = true;
    }
}

// ---------------------------------------------------------------- eg-walker

pub mod egwalker {
    use super::*;
    use mergewalk::encoding;

    pub fn build(t: &TraceData) -> Vec<u8> {
        encoding::encode(&t.to_oplog(), None, false)
    }

    pub fn load(bytes: &[u8]) -> (mergewalk::OpLog, mergewalk::Branch) {
        encoding::load(bytes).unwrap()
    }

    /// Apply the trace as local edits (sequential traces only).
    pub fn local(t: &TraceData) -> String {
        let mut o = mergewalk::OpLog::new();
        let a = o.get_or_create_agent("agent0");
        let mut b = mergewalk::Branch::new();
        for txn in &t.txns {
            for p in &txn.patches {
                if p.del > 0 {
                    b.delete(&mut o, a, p.pos, p.del);
                }
                if !p.ins.is_empty() {
                    b.insert(&mut o, a, p.pos, &p.ins);
                }
            }
        }
        b.text.to_string()
    }
}

// ------------------------------------------------------------ diamond-types

pub mod dt {
    use super::*;
    use diamond_types::list::ListOpLog;
    use diamond_types::list::encoding::ENCODE_FULL;

    pub fn build_oplog(t: &TraceData) -> ListOpLog {
        let mut o = ListOpLog::new();
        let agents: Vec<_> = (0..t.num_agents).map(|i| o.get_or_create_agent_id(&agent_name(i))).collect();
        let mut txn_version: Vec<Vec<usize>> = Vec::with_capacity(t.txns.len());
        for txn in &t.txns {
            let mut cur: Vec<usize> = txn.parents.iter().flat_map(|&p| txn_version[p].iter().copied()).collect();
            cur.sort_unstable();
            cur.dedup();
            let a = agents[txn.agent];
            for p in &txn.patches {
                if p.del > 0 {
                    let lv = o.add_delete_at(a, &cur, p.pos..p.pos + p.del);
                    cur = vec![lv];
                }
                if !p.ins.is_empty() {
                    let lv = o.add_insert_at(a, &cur, p.pos, &p.ins);
                    cur = vec![lv];
                }
            }
            txn_version.push(cur);
        }
        o
    }

    pub fn build(t: &TraceData) -> Vec<u8> {
        build_oplog(t).encode(&ENCODE_FULL)
    }

    pub fn load(bytes: &[u8]) -> (ListOpLog, String) {
        let o = ListOpLog::load_from(bytes).unwrap();
        let b = o.checkout_tip();
        let s = b.content().to_string();
        (o, s)
    }

    pub fn local(t: &TraceData) -> String {
        let mut o = ListOpLog::new();
        let a = o.get_or_create_agent_id("agent0");
        let mut b = diamond_types::list::ListBranch::new();
        for txn in &t.txns {
            for p in &txn.patches {
                if p.del > 0 {
                    b.delete(&mut o, a, p.pos..p.pos + p.del);
                }
                if !p.ins.is_empty() {
                    b.insert(&mut o, a, p.pos, &p.ins);
                }
            }
        }
        b.content().to_string()
    }
}

// ---------------------------------------------------------------- automerge

pub mod am {
    use super::*;
    use automerge::transaction::Transactable;
    use automerge::{ActorId, AutoCommit, Change, ObjType, ROOT, ReadDoc};

    fn text_obj(d: &AutoCommit) -> automerge::ObjId {
        d.get(ROOT, "text").unwrap().unwrap().1
    }

    pub fn build(t: &TraceData) -> Vec<u8> {
        let mut base = AutoCommit::new().with_actor(ActorId::from(vec![0xffu8]));
        base.put_object(ROOT, "text", ObjType::Text).unwrap();
        base.commit();
        let mut docs: Vec<AutoCommit> =
            (0..t.num_agents).map(|i| base.fork().with_actor(ActorId::from(vec![i as u8 + 1]))).collect();
        let obj = text_obj(&base);
        let mut changes: Vec<Option<Change>> = vec![None; t.txns.len()];
        let mut tracker = AncestorTracker::new(t.num_agents, t.txns.len());
        for (i, txn) in t.txns.iter().enumerate() {
            let d = &mut docs[txn.agent];
            if t.concurrent {
                let need = tracker.missing(t, txn.agent, &txn.parents);
                if !need.is_empty() {
                    d.apply_changes(need.iter().map(|&x| changes[x].clone().unwrap())).unwrap();
                }
            }
            for p in &txn.patches {
                d.splice_text(&obj, p.pos, p.del as isize, &p.ins).unwrap();
            }
            if txn.patches.is_empty() {
                continue;
            }
            d.commit();
            if t.concurrent {
                changes[i] = d.get_last_local_change();
                tracker.mark(txn.agent, i);
            }
        }
        let last_agent = t.txns.last().unwrap().agent;
        let mut d = docs.swap_remove(last_agent);
        // Make sure everything is in (the last txn should already contain all).
        if t.concurrent {
            let all: Vec<Change> = changes.iter().flatten().cloned().collect();
            d.apply_changes(all).unwrap();
        }
        d.save()
    }

    pub fn load(bytes: &[u8]) -> (AutoCommit, String) {
        let d = AutoCommit::load(bytes).unwrap();
        let s = d.text(text_obj(&d)).unwrap();
        (d, s)
    }

    pub fn local(t: &TraceData) -> String {
        let mut d = AutoCommit::new();
        let obj = d.put_object(ROOT, "text", ObjType::Text).unwrap();
        for txn in &t.txns {
            for p in &txn.patches {
                d.splice_text(&obj, p.pos, p.del as isize, &p.ins).unwrap();
            }
            d.commit();
        }
        d.text(&obj).unwrap()
    }
}

// ---------------------------------------------------------------------- yrs

pub mod y {
    use super::*;
    use yrs::updates::decoder::Decode;
    use yrs::{Doc, GetString, OffsetKind, Options, ReadTxn, StateVector, Text, Transact, Update};

    fn new_doc(client: u64) -> Doc {
        let mut o = Options::with_client_id(yrs::block::ClientID::new(client));
        o.offset_kind = OffsetKind::Utf16;
        Doc::with_options(o)
    }

    // All traces used here contain only BMP characters, so UTF-16 offsets equal
    // code-point offsets (checked by the final-text comparison).
    pub fn build(t: &TraceData) -> Vec<u8> {
        let docs: Vec<Doc> = (0..t.num_agents).map(|i| new_doc(i as u64 + 1)).collect();
        let mut updates: Vec<Vec<u8>> = vec![Vec::new(); t.txns.len()];
        let mut tracker = AncestorTracker::new(t.num_agents, t.txns.len());
        for (i, txn) in t.txns.iter().enumerate() {
            let d = &docs[txn.agent];
            let text = d.get_or_insert_text("text");
            if t.concurrent {
                let need = tracker.missing(t, txn.agent, &txn.parents);
                if !need.is_empty() {
                    let mut tx = d.transact_mut();
                    for x in need {
                        tx.apply_update(Update::decode_v1(&updates[x]).unwrap()).unwrap();
                    }
                }
            }
            let sv = d.transact().state_vector();
            {
                let mut tx = d.transact_mut();
                for p in &txn.patches {
                    if p.del > 0 {
                        text.remove_range(&mut tx, p.pos as u32, p.del as u32);
                    }
                    if !p.ins.is_empty() {
                        text.insert(&mut tx, p.pos as u32, &p.ins);
                    }
                }
            }
            if t.concurrent {
                updates[i] = d.transact().encode_state_as_update_v1(&sv);
                tracker.mark(txn.agent, i);
            }
        }
        let la = t.txns.last().unwrap().agent;
        let all: Vec<usize> = (0..t.txns.len()).collect();
        let need = tracker.missing(t, la, &all);
        let last = &docs[la];
        if t.concurrent && !need.is_empty() {
            let mut tx = last.transact_mut();
            for x in need {
                tx.apply_update(Update::decode_v1(&updates[x]).unwrap()).unwrap();
            }
        }
        last.transact().encode_state_as_update_v1(&StateVector::default())
    }

    pub fn load(bytes: &[u8]) -> (Doc, String) {
        let d = new_doc(999);
        let text = d.get_or_insert_text("text");
        d.transact_mut().apply_update(Update::decode_v1(bytes).unwrap()).unwrap();
        let s = text.get_string(&d.transact());
        (d, s)
    }

    pub fn local(t: &TraceData) -> String {
        let d = new_doc(1);
        let text = d.get_or_insert_text("text");
        for txn in &t.txns {
            let mut tx = d.transact_mut();
            for p in &txn.patches {
                if p.del > 0 {
                    text.remove_range(&mut tx, p.pos as u32, p.del as u32);
                }
                if !p.ins.is_empty() {
                    text.insert(&mut tx, p.pos as u32, &p.ins);
                }
            }
        }
        text.get_string(&d.transact())
    }
}
