//! Replica sync over TCP: version-vector handshake + missing-event exchange,
//! with an application-level fault injector (message drops, partitions).
//!
//! One sync session (initiator I, responder R):
//! ```text
//! I -> R  Hello{id, vv_I}
//! R -> I  Hello{id, vv_R}, Events{R's events not covered by vv_I}
//! I -> R  Events{I's events not covered by vv_R}
//! ```
//! Each side imports, then runs an Eg-walker merge of only the new region.
//! A dropped message aborts the session (as a lost packet + timeout would);
//! anti-entropy rounds repeat until everyone converges.

use crate::branch::Branch;
use crate::encoding::{Reader, put_str, put_varint};
use crate::oplog::{OpKind, OpLog};
use crate::remote::RemoteRun;
use crate::rng::Rng;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const MSG_HELLO: u8 = 1;
const MSG_EVENTS: u8 = 2;
const MAX_FRAME: usize = 64 << 20;

pub fn encode_vv(out: &mut Vec<u8>, vv: &[(String, usize)]) {
    put_varint(out, vv.len() as u64);
    for (n, s) in vv {
        put_str(out, n);
        put_varint(out, *s as u64);
    }
}

pub fn decode_vv(r: &mut Reader) -> Result<Vec<(String, usize)>, String> {
    let n = r.usize()?;
    let mut v = Vec::with_capacity(n.min(1024));
    for _ in 0..n {
        let name = r.str()?.to_string();
        v.push((name, r.usize()?));
    }
    Ok(v)
}

pub fn encode_runs(out: &mut Vec<u8>, runs: &[RemoteRun]) {
    put_varint(out, runs.len() as u64);
    for run in runs {
        put_str(out, &run.agent);
        put_varint(out, run.seq as u64);
        put_varint(out, run.parents.len() as u64);
        for (n, s) in &run.parents {
            put_str(out, n);
            put_varint(out, *s as u64);
        }
        out.push(if run.kind == OpKind::Del { 1 } else { 0 } | if run.fwd { 2 } else { 0 });
        put_varint(out, run.pos as u64);
        put_varint(out, run.len as u64);
        put_str(out, &run.content);
    }
}

pub fn decode_runs(r: &mut Reader) -> Result<Vec<RemoteRun>, String> {
    let n = r.usize()?;
    let mut out = Vec::with_capacity(n.min(1 << 16));
    for _ in 0..n {
        let agent = r.str()?.to_string();
        let seq = r.usize()?;
        let np = r.usize()?;
        let mut parents = Vec::with_capacity(np.min(64));
        for _ in 0..np {
            let name = r.str()?.to_string();
            parents.push((name, r.usize()?));
        }
        let flags = r.bytes(1)?[0];
        let kind = if flags & 1 != 0 { OpKind::Del } else { OpKind::Ins };
        let pos = r.usize()?;
        let len = r.usize()?;
        let content = r.str()?.to_string();
        if len == 0
            || (kind == OpKind::Ins && content.chars().count() != len)
            || (kind == OpKind::Del && flags & 2 == 0 && pos + 1 < len)
        {
            return Err("malformed run".into());
        }
        out.push(RemoteRun { agent, seq, parents, kind, pos, fwd: flags & 2 != 0, len, content });
    }
    Ok(out)
}

fn write_frame(s: &mut TcpStream, payload: &[u8]) -> std::io::Result<()> {
    s.write_all(&(payload.len() as u32).to_le_bytes())?;
    s.write_all(payload)
}

fn read_frame(s: &mut TcpStream) -> std::io::Result<Vec<u8>> {
    let mut len = [0u8; 4];
    s.read_exact(&mut len)?;
    let n = u32::from_le_bytes(len) as usize;
    if n > MAX_FRAME {
        return Err(std::io::Error::other("frame too large"));
    }
    let mut buf = vec![0u8; n];
    s.read_exact(&mut buf)?;
    Ok(buf)
}

/// A replica: oplog + checked-out text.
pub struct Doc {
    pub oplog: OpLog,
    pub branch: Branch,
    pub agent: u32,
}

impl Doc {
    pub fn new(agent_name: &str) -> Self {
        let mut oplog = OpLog::new();
        let agent = oplog.get_or_create_agent(agent_name);
        Doc { oplog, branch: Branch::new(), agent }
    }

    /// Import remote runs and merge them into the text.
    pub fn apply_remote(&mut self, runs: &[RemoteRun]) -> Result<usize, String> {
        let before = self.oplog.len();
        self.oplog.import_runs(runs)?;
        let f = self.oplog.frontier.clone();
        self.branch.merge(&self.oplog, &f);
        Ok(self.oplog.len() - before)
    }

    pub fn missing_for(&self, vv: &[(String, usize)]) -> Vec<RemoteRun> {
        let ranges = self.oplog.missing_from(vv);
        self.oplog.export_runs(&ranges)
    }
}

pub fn fnv1a(s: &str) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in s.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

/// A network partition active during `[start_ms, end_ms)` (relative to the
/// shared epoch). Nodes in different groups cannot exchange messages.
#[derive(Clone, Debug)]
pub struct Partition {
    pub start_ms: u64,
    pub end_ms: u64,
    pub groups: Vec<Vec<usize>>,
}

impl Partition {
    /// Parse `"500-2000:0,1|2,3,4"`.
    pub fn parse(s: &str) -> Result<Self, String> {
        let (t, g) = s.split_once(':').ok_or("expected START-END:GROUPS")?;
        let (a, b) = t.split_once('-').ok_or("expected START-END")?;
        let groups = g
            .split('|')
            .map(|grp| {
                grp.split(',')
                    .map(|x| x.trim().parse::<usize>().map_err(|e| e.to_string()))
                    .collect::<Result<Vec<_>, _>>()
            })
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Partition {
            start_ms: a.parse().map_err(|_| "bad start")?,
            end_ms: b.parse().map_err(|_| "bad end")?,
            groups,
        })
    }
}

#[derive(Clone, Debug)]
pub struct Faults {
    /// Probability that any single message is dropped (aborting the session).
    pub drop_prob: f64,
    /// Extra latency added before each message, uniformly in `0..=max_delay_ms`.
    pub max_delay_ms: u64,
    pub partitions: Vec<Partition>,
}

impl Default for Faults {
    fn default() -> Self {
        Faults { drop_prob: 0.0, max_delay_ms: 0, partitions: Vec::new() }
    }
}

impl Faults {
    pub fn can_talk(&self, a: usize, b: usize, now_ms: u64) -> bool {
        for p in &self.partitions {
            if now_ms >= p.start_ms && now_ms < p.end_ms {
                let ga = p.groups.iter().position(|g| g.contains(&a));
                let gb = p.groups.iter().position(|g| g.contains(&b));
                if ga != gb {
                    return false;
                }
            }
        }
        true
    }

    pub fn heal_ms(&self) -> u64 {
        self.partitions.iter().map(|p| p.end_ms).max().unwrap_or(0)
    }
}

#[derive(Default, Debug)]
pub struct NodeStats {
    pub sessions_ok: AtomicU64,
    pub sessions_failed: AtomicU64,
    pub blocked_by_partition: AtomicU64,
    pub dropped_msgs: AtomicU64,
    pub bytes_sent: AtomicU64,
    pub events_received: AtomicU64,
    pub local_edits: AtomicU64,
    pub merge_ns: AtomicU64,
}

#[derive(Clone, Debug)]
pub struct NodeConfig {
    pub id: usize,
    pub peers: Vec<(usize, SocketAddr)>,
    /// Local edits happen during `[0, edit_ms)`.
    pub edit_ms: u64,
    pub edits_per_sec: f64,
    pub sync_interval_ms: u64,
    pub faults: Faults,
    pub seed: u64,
}

pub struct Node {
    pub cfg: NodeConfig,
    pub doc: Arc<Mutex<Doc>>,
    pub stats: Arc<NodeStats>,
    pub epoch: Instant,
    stop: Arc<AtomicBool>,
    threads: Vec<std::thread::JoinHandle<()>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Status {
    pub id: usize,
    pub events: usize,
    pub text_hash: u64,
    pub text_len: usize,
}

struct Ctx {
    id: usize,
    doc: Arc<Mutex<Doc>>,
    stats: Arc<NodeStats>,
    faults: Faults,
    epoch: Instant,
    rng: Mutex<Rng>,
}

impl Ctx {
    fn now_ms(&self) -> u64 {
        self.epoch.elapsed().as_millis() as u64
    }

    /// Fault-injected send. Returns Err if the message was "lost".
    fn send(&self, s: &mut TcpStream, payload: &[u8]) -> Result<(), String> {
        let (drop, delay) = {
            let mut rng = self.rng.lock().unwrap();
            let d =
                if self.faults.max_delay_ms > 0 { rng.below(self.faults.max_delay_ms as usize + 1) as u64 } else { 0 };
            (rng.chance(self.faults.drop_prob), d)
        };
        if delay > 0 {
            std::thread::sleep(Duration::from_millis(delay));
        }
        if drop {
            self.stats.dropped_msgs.fetch_add(1, Ordering::Relaxed);
            return Err("dropped".into());
        }
        self.stats.bytes_sent.fetch_add(payload.len() as u64 + 4, Ordering::Relaxed);
        write_frame(s, payload).map_err(|e| e.to_string())
    }

    fn hello(&self) -> Vec<u8> {
        let vv = self.doc.lock().unwrap().oplog.version_vector();
        let mut m = vec![MSG_HELLO];
        put_varint(&mut m, self.id as u64);
        encode_vv(&mut m, &vv);
        m
    }

    fn events_msg(&self, vv: &[(String, usize)]) -> Vec<u8> {
        let runs = self.doc.lock().unwrap().missing_for(vv);
        let mut m = vec![MSG_EVENTS];
        encode_runs(&mut m, &runs);
        m
    }

    fn apply(&self, msg: &[u8]) -> Result<(), String> {
        if msg.first() != Some(&MSG_EVENTS) {
            return Err("expected events".into());
        }
        let runs = decode_runs(&mut Reader::new(&msg[1..]))?;
        if runs.is_empty() {
            return Ok(());
        }
        let t = Instant::now();
        let n = self.doc.lock().unwrap().apply_remote(&runs)?;
        self.stats.merge_ns.fetch_add(t.elapsed().as_nanos() as u64, Ordering::Relaxed);
        self.stats.events_received.fetch_add(n as u64, Ordering::Relaxed);
        Ok(())
    }

    fn parse_hello(msg: &[u8]) -> Result<(usize, Vec<(String, usize)>), String> {
        if msg.first() != Some(&MSG_HELLO) {
            return Err("expected hello".into());
        }
        let mut r = Reader::new(&msg[1..]);
        let id = r.usize()?;
        Ok((id, decode_vv(&mut r)?))
    }

    fn initiate(&self, peer: usize, addr: SocketAddr) -> Result<(), String> {
        if !self.faults.can_talk(self.id, peer, self.now_ms()) {
            self.stats.blocked_by_partition.fetch_add(1, Ordering::Relaxed);
            return Err("partitioned".into());
        }
        let mut s = TcpStream::connect_timeout(&addr, Duration::from_millis(500)).map_err(|e| e.to_string())?;
        s.set_read_timeout(Some(Duration::from_millis(2000))).ok();
        s.set_nodelay(true).ok();
        self.send(&mut s, &self.hello())?;
        let (_, their_vv) = Self::parse_hello(&read_frame(&mut s).map_err(|e| e.to_string())?)?;
        let events = read_frame(&mut s).map_err(|e| e.to_string())?;
        self.apply(&events)?;
        self.send(&mut s, &self.events_msg(&their_vv))?;
        Ok(())
    }

    fn respond(&self, mut s: TcpStream) -> Result<(), String> {
        s.set_read_timeout(Some(Duration::from_millis(2000))).ok();
        s.set_nodelay(true).ok();
        let (peer, their_vv) = Self::parse_hello(&read_frame(&mut s).map_err(|e| e.to_string())?)?;
        if !self.faults.can_talk(self.id, peer, self.now_ms()) {
            self.stats.blocked_by_partition.fetch_add(1, Ordering::Relaxed);
            return Err("partitioned".into());
        }
        self.send(&mut s, &self.hello())?;
        self.send(&mut s, &self.events_msg(&their_vv))?;
        let events = read_frame(&mut s).map_err(|e| e.to_string())?;
        self.apply(&events)
    }
}

const TYPING: &[u8] = b"etaoin shrdlu cmfwyp vbgkqjxz ETAOIN.,\n";

impl Node {
    /// Start a node serving on `listener`. Threads: acceptor, editor, syncer.
    pub fn start(cfg: NodeConfig, listener: TcpListener, epoch: Instant) -> Node {
        let doc = Arc::new(Mutex::new(Doc::new(&format!("node{:02}", cfg.id))));
        let stats = Arc::new(NodeStats::default());
        let stop = Arc::new(AtomicBool::new(false));
        let ctx = Arc::new(Ctx {
            id: cfg.id,
            doc: doc.clone(),
            stats: stats.clone(),
            faults: cfg.faults.clone(),
            epoch,
            rng: Mutex::new(Rng::new(cfg.seed)),
        });
        let mut threads = Vec::new();

        // Acceptor.
        listener.set_nonblocking(true).unwrap();
        {
            let (ctx, stop) = (ctx.clone(), stop.clone());
            threads.push(std::thread::spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    match listener.accept() {
                        Ok((s, _)) => {
                            s.set_nonblocking(false).ok();
                            let ctx = ctx.clone();
                            std::thread::spawn(move || {
                                let ok = ctx.respond(s).is_ok();
                                let c = if ok { &ctx.stats.sessions_ok } else { &ctx.stats.sessions_failed };
                                c.fetch_add(1, Ordering::Relaxed);
                            });
                        }
                        Err(_) => std::thread::sleep(Duration::from_millis(2)),
                    }
                }
            }));
        }

        // Editor: a typist with a moving cursor.
        {
            let (ctx, stop, cfg) = (ctx.clone(), stop.clone(), cfg.clone());
            threads.push(std::thread::spawn(move || {
                let mut rng = Rng::new(cfg.seed.wrapping_mul(31).wrapping_add(7));
                let interval = Duration::from_secs_f64(1.0 / cfg.edits_per_sec.max(0.001));
                let mut cursor = 0usize;
                while !stop.load(Ordering::Relaxed) && ctx.now_ms() < cfg.edit_ms {
                    {
                        let mut d = ctx.doc.lock().unwrap();
                        let Doc { oplog, branch, agent } = &mut *d;
                        let len = branch.text.len_chars();
                        if rng.chance(0.05) || cursor > len {
                            cursor = rng.below(len + 1);
                        }
                        if len > 0 && cursor > 0 && rng.chance(0.15) {
                            branch.delete(oplog, *agent, cursor - 1, 1);
                            cursor -= 1;
                        } else {
                            let ch = TYPING[rng.below(TYPING.len())] as char;
                            branch.insert(oplog, *agent, cursor, ch.encode_utf8(&mut [0; 4]));
                            cursor += 1;
                        }
                    }
                    ctx.stats.local_edits.fetch_add(1, Ordering::Relaxed);
                    std::thread::sleep(interval);
                }
            }));
        }

        // Syncer: periodic anti-entropy with a random peer.
        {
            let (ctx, stop, cfg) = (ctx.clone(), stop.clone(), cfg.clone());
            threads.push(std::thread::spawn(move || {
                let mut rng = Rng::new(cfg.seed.wrapping_mul(17).wrapping_add(3));
                while !stop.load(Ordering::Relaxed) {
                    if !cfg.peers.is_empty() {
                        let (pid, addr) = cfg.peers[rng.below(cfg.peers.len())];
                        let ok = ctx.initiate(pid, addr).is_ok();
                        let c = if ok { &ctx.stats.sessions_ok } else { &ctx.stats.sessions_failed };
                        c.fetch_add(1, Ordering::Relaxed);
                    }
                    std::thread::sleep(Duration::from_millis(cfg.sync_interval_ms));
                }
            }));
        }
        Node { cfg, doc, stats, epoch, stop, threads }
    }

    pub fn status(&self) -> Status {
        let d = self.doc.lock().unwrap();
        let text = d.branch.text.to_string();
        Status { id: self.cfg.id, events: d.oplog.len(), text_hash: fnv1a(&text), text_len: d.branch.text.len_chars() }
    }

    pub fn stop(self) {
        self.stop.store(true, Ordering::Relaxed);
        for t in self.threads {
            let _ = t.join();
        }
    }
}

#[cfg(test)]
#[allow(clippy::single_range_in_vec_init)]
mod tests {
    use super::*;

    #[test]
    fn runs_wire_roundtrip() {
        let (_, reps) = crate::fuzz::simulate(3, crate::fuzz::FuzzConfig::default()).unwrap();
        let runs = reps[0].oplog.export_runs(&[0..reps[0].oplog.len()]);
        let mut buf = Vec::new();
        encode_runs(&mut buf, &runs);
        assert_eq!(decode_runs(&mut Reader::new(&buf)).unwrap(), runs);
        let mut d = Doc::new("fresh");
        d.apply_remote(&runs).unwrap();
        assert_eq!(d.branch.text, reps[0].branch.text);
    }

    #[test]
    fn partition_parse() {
        let p = Partition::parse("500-2000:0,1|2,3").unwrap();
        let f = Faults { partitions: vec![p], ..Default::default() };
        assert!(!f.can_talk(0, 2, 600));
        assert!(f.can_talk(0, 1, 600));
        assert!(f.can_talk(0, 2, 2000));
    }
}
