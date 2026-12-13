//! Compact binary file format for an oplog (+ optional cached final text).
//!
//! ```text
//! "MRGW" u8:version varint:flags            flags: 1 = cached text, 2 = deflate body
//! body:
//!   varint n_agents, { varint len, utf8 name }*
//!   varint n_runs,  { run }*
//!   varint content_bytes, utf8 content       (all inserted text, in LV order)
//!   [varint text_bytes, utf8 text]           (if cached text)
//! run:
//!   varint header = kind | fwd<<1 | parents_mode<<2 | new_agent<<4
//!       parents_mode: 0 = previous event, 1 = root, 2 = explicit list
//!   [varint agent]                           (if new_agent)
//!   varint len
//!   varint zigzag(pos - predicted_pos)
//!   [varint n, { varint (start - parent) }*] (if explicit parents)
//! ```
//! Sequence numbers are implicit: each agent's events appear in LV order.

use crate::branch::Branch;
use crate::causalgraph::{Frontier, LV};
use crate::oplog::{OpKind, OpLog};
use crate::rope::Rope;
use std::io::{Read, Write};

const MAGIC: &[u8; 4] = b"MRGW";
const VERSION: u8 = 1;
pub const FLAG_TEXT: u64 = 1;
pub const FLAG_DEFLATE: u64 = 2;

pub fn put_varint(out: &mut Vec<u8>, mut v: u64) {
    while v >= 0x80 {
        out.push((v as u8) | 0x80);
        v >>= 7;
    }
    out.push(v as u8);
}

pub fn zigzag(v: i64) -> u64 {
    ((v << 1) ^ (v >> 63)) as u64
}

pub fn unzigzag(v: u64) -> i64 {
    ((v >> 1) as i64) ^ -((v & 1) as i64)
}

pub struct Reader<'a> {
    pub buf: &'a [u8],
    pub pos: usize,
}

impl<'a> Reader<'a> {
    pub fn new(buf: &'a [u8]) -> Self {
        Reader { buf, pos: 0 }
    }

    pub fn varint(&mut self) -> Result<u64, String> {
        let mut v = 0u64;
        let mut shift = 0;
        loop {
            let b = *self.buf.get(self.pos).ok_or("unexpected end of input")?;
            self.pos += 1;
            if shift >= 64 {
                return Err("varint overflow".into());
            }
            v |= ((b & 0x7f) as u64) << shift;
            if b & 0x80 == 0 {
                return Ok(v);
            }
            shift += 7;
        }
    }

    pub fn usize(&mut self) -> Result<usize, String> {
        let v = self.varint()?;
        usize::try_from(v).ok().filter(|&v| v < (1 << 48)).ok_or_else(|| "value too large".to_string())
    }

    pub fn bytes(&mut self, n: usize) -> Result<&'a [u8], String> {
        let end = self.pos.checked_add(n).filter(|&e| e <= self.buf.len()).ok_or("unexpected end of input")?;
        let s = &self.buf[self.pos..end];
        self.pos = end;
        Ok(s)
    }

    pub fn str(&mut self) -> Result<&'a str, String> {
        let n = self.usize()?;
        std::str::from_utf8(self.bytes(n)?).map_err(|e| e.to_string())
    }

    pub fn done(&self) -> bool {
        self.pos == self.buf.len()
    }
}

pub fn put_str(out: &mut Vec<u8>, s: &str) {
    put_varint(out, s.len() as u64);
    out.extend_from_slice(s.as_bytes());
}

type Prev = Option<(OpKind, usize, bool, usize)>;

fn predicted_pos(prev: Prev) -> i64 {
    match prev {
        None => 0,
        Some((OpKind::Ins, pos, _, len)) => (pos + len) as i64,
        Some((OpKind::Del, pos, true, _)) => pos as i64,
        Some((OpKind::Del, pos, false, len)) => pos as i64 - len as i64,
    }
}

/// Encode the whole oplog. `text`, if given, is stored as a cache of the
/// document at `oplog.frontier` so loading needs no replay.
pub fn encode(oplog: &OpLog, text: Option<&str>, compress: bool) -> Vec<u8> {
    let mut body = Vec::new();
    put_varint(&mut body, oplog.agents.agents.len() as u64);
    for a in &oplog.agents.agents {
        put_str(&mut body, &a.name);
    }

    let mut runs = Vec::new();
    let mut n_runs = 0u64;
    let mut cur = 0;
    let n = oplog.len();
    let mut prev_agent = u32::MAX;
    let mut prev: Prev = None;
    while cur < n {
        let e = oplog.graph.entry(cur);
        let span = oplog.agents.span_at(cur);
        let oi = oplog.op_idx(cur);
        let end = e.end.min(cur + span.len).min(oplog.ops[oi].end());
        let op = oplog.slice_op(oi, cur..end);
        let fwd = op.fwd || op.len == 1;
        let parents = oplog.graph.parents_of(cur);
        let pmode: u64 = if parents.len() == 1 && parents[0] + 1 == cur {
            0
        } else if parents.is_empty() {
            1
        } else {
            2
        };
        let new_agent = span.agent != prev_agent;
        let kind_bit: u64 = if op.kind == OpKind::Del { 1 } else { 0 };
        put_varint(&mut runs, kind_bit | (fwd as u64) << 1 | pmode << 2 | (new_agent as u64) << 4);
        if new_agent {
            put_varint(&mut runs, span.agent as u64);
            prev_agent = span.agent;
        }
        put_varint(&mut runs, op.len as u64);
        put_varint(&mut runs, zigzag(op.pos as i64 - predicted_pos(prev)));
        if pmode == 2 {
            put_varint(&mut runs, parents.len() as u64);
            for &p in &parents {
                put_varint(&mut runs, (cur - p) as u64);
            }
        }
        prev = Some((op.kind, op.pos, fwd, op.len));
        n_runs += 1;
        cur = end;
    }
    put_varint(&mut body, n_runs);
    body.extend_from_slice(&runs);
    put_str(&mut body, &oplog.content);
    let mut flags = 0;
    if let Some(t) = text {
        flags |= FLAG_TEXT;
        put_str(&mut body, t);
    }
    let body = if compress {
        flags |= FLAG_DEFLATE;
        let mut enc = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
        enc.write_all(&body).unwrap();
        enc.finish().unwrap()
    } else {
        body
    };
    let mut out = Vec::with_capacity(body.len() + 8);
    out.extend_from_slice(MAGIC);
    out.push(VERSION);
    put_varint(&mut out, flags);
    out.extend_from_slice(&body);
    out
}

struct RawRun {
    kind: OpKind,
    fwd: bool,
    agent: u32,
    len: usize,
    pos: usize,
    parents: Frontier,
}

/// Decode an oplog and the cached text (if present). Malformed input returns
/// an error; it never panics.
pub fn decode(bytes: &[u8]) -> Result<(OpLog, Option<String>), String> {
    if bytes.len() < 5 || &bytes[..4] != MAGIC {
        return Err("bad magic".into());
    }
    if bytes[4] != VERSION {
        return Err(format!("unsupported version {}", bytes[4]));
    }
    let mut hr = Reader::new(&bytes[5..]);
    let flags = hr.varint()?;
    let raw = &bytes[5 + hr.pos..];
    let inflated;
    let body: &[u8] = if flags & FLAG_DEFLATE != 0 {
        let mut v = Vec::new();
        flate2::read::DeflateDecoder::new(raw).read_to_end(&mut v).map_err(|e| e.to_string())?;
        inflated = v;
        &inflated
    } else {
        raw
    };
    let mut r = Reader::new(body);
    let mut oplog = OpLog::new();
    let n_agents = r.usize()?;
    for _ in 0..n_agents {
        let name = r.str()?;
        oplog.get_or_create_agent(name);
    }
    let n_runs = r.usize()?;
    let mut raw_runs = Vec::with_capacity(n_runs.min(1 << 20));
    let mut agent = u32::MAX;
    let mut prev: Prev = None;
    let mut cur: LV = 0;
    for _ in 0..n_runs {
        let h = r.varint()?;
        let kind = if h & 1 != 0 { OpKind::Del } else { OpKind::Ins };
        let fwd = h & 2 != 0;
        let pmode = (h >> 2) & 3;
        if h & 16 != 0 {
            agent = r.usize()? as u32;
        }
        if agent as usize >= n_agents {
            return Err("bad agent".into());
        }
        let len = r.usize()?;
        if len == 0 {
            return Err("empty run".into());
        }
        let pos =
            predicted_pos(prev).checked_add(unzigzag(r.varint()?)).filter(|&p| p >= 0).ok_or("bad position")? as usize;
        let parents: Frontier = match pmode {
            0 if cur > 0 => smallvec::smallvec![cur - 1],
            1 => Frontier::new(),
            2 => {
                let k = r.usize()?;
                let mut ps = Frontier::new();
                for _ in 0..k {
                    let d = r.usize()?;
                    if d == 0 || d > cur {
                        return Err("bad parent".into());
                    }
                    ps.push(cur - d);
                }
                ps.sort_unstable();
                ps.dedup();
                ps
            }
            _ => return Err("bad parents mode".into()),
        };
        if kind == OpKind::Del && !fwd && pos + 1 < len {
            return Err("bad backspace run".into());
        }
        raw_runs.push(RawRun { kind, fwd, agent, len, pos, parents });
        prev = Some((kind, pos, fwd, len));
        cur += len;
    }
    let content = r.str()?;
    let mut cpos = 0usize;
    for rr in &raw_runs {
        let c = if rr.kind == OpKind::Ins {
            let rest = &content[cpos..];
            let b = match rest.char_indices().nth(rr.len) {
                Some((i, _)) => i,
                None if rest.chars().count() == rr.len => rest.len(),
                None => return Err("content too short".into()),
            };
            cpos += b;
            &rest[..b]
        } else {
            ""
        };
        oplog.push_raw(rr.agent, &rr.parents, rr.kind, rr.pos, rr.fwd, rr.len, c);
    }
    let text = if flags & FLAG_TEXT != 0 { Some(r.str()?.to_string()) } else { None };
    if !r.done() {
        return Err("trailing bytes".into());
    }
    Ok((oplog, text))
}

/// Load a document: use the cached text if present, otherwise replay.
pub fn load(bytes: &[u8]) -> Result<(OpLog, Branch), String> {
    let (oplog, text) = decode(bytes)?;
    let branch = match text {
        Some(t) => Branch { text: Rope::from(t.as_str()), version: oplog.frontier.clone() },
        None => Branch::checkout(&oplog),
    };
    Ok((oplog, branch))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fuzz::{FuzzConfig, simulate};

    #[test]
    fn varint_roundtrip() {
        for v in [0u64, 1, 127, 128, 300, u32::MAX as u64, u64::MAX] {
            let mut b = Vec::new();
            put_varint(&mut b, v);
            assert_eq!(Reader::new(&b).varint().unwrap(), v);
        }
        for v in [0i64, -1, 1, -1000, i64::MAX, i64::MIN] {
            assert_eq!(unzigzag(zigzag(v)), v);
        }
    }

    #[test]
    fn truncated_and_corrupted_input_is_rejected_without_panicking() {
        let (_, reps) = simulate(7, FuzzConfig::default()).unwrap();
        let enc = encode(&reps[0].oplog, Some(&reps[0].branch.text.to_string()), false);
        for cut in 0..enc.len() {
            let _ = decode(&enc[..cut]);
        }
        let mut rng = crate::rng::Rng::new(1);
        for _ in 0..2000 {
            let mut e = enc.clone();
            let i = 5 + rng.below(e.len() - 5);
            e[i] = rng.next_u64() as u8;
            let _ = decode(&e);
        }
    }

    #[test]
    fn roundtrip_concurrent_oplogs() {
        for seed in 0..100 {
            let (_, reps) = simulate(seed, FuzzConfig { steps: 40, oracle_prob: 0.0, ..Default::default() }).unwrap();
            for r in &reps {
                let text = r.branch.text.to_string();
                for compress in [false, true] {
                    let enc = encode(&r.oplog, Some(&text), compress);
                    let (o2, t2) = decode(&enc).unwrap();
                    assert_eq!(o2, r.oplog, "seed {seed}");
                    assert_eq!(t2.as_deref(), Some(text.as_str()));
                    let enc2 = encode(&r.oplog, None, compress);
                    let (_, b) = load(&enc2).unwrap();
                    assert_eq!(b.text.to_string(), text);
                }
            }
        }
    }
}
