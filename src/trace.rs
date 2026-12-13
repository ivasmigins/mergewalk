//! Loader for the editing traces at github.com/josephg/editing-traces.

use crate::causalgraph::Frontier;
use crate::oplog::OpLog;
use serde_json::Value;
use std::io::Read;
use std::path::Path;

#[derive(Clone, Debug)]
pub struct Patch {
    pub pos: usize,
    pub del: usize,
    pub ins: String,
}

#[derive(Clone, Debug)]
pub struct Txn {
    /// Indexes of parent transactions.
    pub parents: Vec<usize>,
    pub agent: usize,
    pub patches: Vec<Patch>,
}

#[derive(Clone, Debug)]
pub struct TraceData {
    pub name: String,
    pub concurrent: bool,
    pub num_agents: usize,
    pub txns: Vec<Txn>,
    pub end_content: String,
}

pub fn agent_name(i: usize) -> String {
    format!("agent{i}")
}

impl TraceData {
    pub fn load(path: &Path) -> Result<Self, String> {
        let f = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let mut s = String::new();
        if path.extension().is_some_and(|e| e == "gz") {
            flate2::read::GzDecoder::new(f).read_to_string(&mut s).map_err(|e| e.to_string())?;
        } else {
            std::io::BufReader::new(f).read_to_string(&mut s).map_err(|e| e.to_string())?;
        }
        let v: Value = serde_json::from_str(&s).map_err(|e| e.to_string())?;
        let name =
            path.file_name().unwrap().to_string_lossy().trim_end_matches(".gz").trim_end_matches(".json").to_string();
        let concurrent = v.get("kind").and_then(|k| k.as_str()) == Some("concurrent");
        let end_content = v["endContent"].as_str().ok_or("no endContent")?.to_string();
        let mut txns = Vec::new();
        for (i, t) in v["txns"].as_array().ok_or("no txns")?.iter().enumerate() {
            let patches = t["patches"]
                .as_array()
                .ok_or("no patches")?
                .iter()
                .map(|p| Patch {
                    pos: p[0].as_u64().unwrap() as usize,
                    del: p[1].as_u64().unwrap() as usize,
                    ins: p[2].as_str().unwrap().to_string(),
                })
                .collect();
            let (parents, agent) = if concurrent {
                (
                    t["parents"].as_array().unwrap().iter().map(|x| x.as_u64().unwrap() as usize).collect(),
                    t["agent"].as_u64().unwrap() as usize,
                )
            } else {
                (if i == 0 { vec![] } else { vec![i - 1] }, 0)
            };
            txns.push(Txn { parents, agent, patches });
        }
        let num_agents = if concurrent { v["numAgents"].as_u64().unwrap() as usize } else { 1 };
        Ok(TraceData { name, concurrent, num_agents, txns, end_content })
    }

    /// Total number of single-character events.
    pub fn num_events(&self) -> usize {
        self.txns.iter().flat_map(|t| &t.patches).map(|p| p.del + p.ins.chars().count()).sum()
    }

    /// Build the event graph for this trace.
    pub fn to_oplog(&self) -> OpLog {
        let mut o = OpLog::new();
        let agents: Vec<u32> = (0..self.num_agents).map(|i| o.get_or_create_agent(&agent_name(i))).collect();
        let mut txn_version: Vec<Frontier> = Vec::with_capacity(self.txns.len());
        for t in &self.txns {
            let mut cur: Frontier = Frontier::new();
            for &p in &t.parents {
                cur.extend(txn_version[p].iter().copied());
            }
            cur.sort_unstable();
            cur.dedup();
            if t.parents.len() > 1 {
                cur = o.graph.union(&cur, &[]);
            }
            let a = agents[t.agent];
            for p in &t.patches {
                if p.del > 0 {
                    let r = o.add_delete_at(a, &cur, p.pos, p.del);
                    cur = smallvec::smallvec![r.end - 1];
                }
                if !p.ins.is_empty() {
                    let r = o.add_insert_at(a, &cur, p.pos, &p.ins);
                    cur = smallvec::smallvec![r.end - 1];
                }
            }
            txn_version.push(cur);
        }
        o
    }
}
