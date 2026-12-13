//! `mergewalk` command line: fuzzing, replica nodes and a local cluster.

use mergewalk::fuzz::{FuzzConfig, fuzz_case};
use mergewalk::sync::{Faults, Node, NodeConfig, Partition};
use std::io::{BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpListener};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

fn flag(args: &[String], name: &str) -> Option<String> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1).cloned())
}

fn num<T: std::str::FromStr>(args: &[String], name: &str, default: T) -> T {
    flag(args, name).and_then(|v| v.parse().ok()).unwrap_or(default)
}

fn unix_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis() as u64
}

fn faults_from(args: &[String]) -> Faults {
    let partitions = args
        .iter()
        .enumerate()
        .filter(|(_, a)| *a == "--partition")
        .map(|(i, _)| Partition::parse(&args[i + 1]).expect("bad --partition"))
        .collect();
    Faults { drop_prob: num(args, "--drop", 0.0), max_delay_ms: num(args, "--delay", 0), partitions }
}

/// Run many fuzz cases across threads.
fn cmd_fuzz(args: &[String]) {
    let cases: u64 = num(args, "--cases", 10_000);
    let threads: usize = num(args, "--threads", std::thread::available_parallelism().map_or(4, |n| n.get()));
    let seed0: u64 = num(args, "--seed", 0);
    let steps: usize = num(args, "--steps", 60);
    let oracle: f64 = num(args, "--oracle-prob", 0.05);
    let next = Arc::new(AtomicUsize::new(0));
    let failed = Arc::new(AtomicBool::new(false));
    let totals = Arc::new(Mutex::new((0u64, 0usize, 0usize, 0usize)));
    let start = Instant::now();
    let hs: Vec<_> = (0..threads)
        .map(|_| {
            let (next, failed, totals) = (next.clone(), failed.clone(), totals.clone());
            std::thread::spawn(move || {
                loop {
                    let i = next.fetch_add(1, Ordering::Relaxed) as u64;
                    if i >= cases || failed.load(Ordering::Relaxed) {
                        break;
                    }
                    let seed = seed0 + i;
                    let cfg = FuzzConfig {
                        replicas: 3 + (seed % 3) as usize,
                        steps,
                        oracle_prob: oracle,
                        naive_incremental: seed.is_multiple_of(4),
                    };
                    match fuzz_case(seed, cfg) {
                        Ok(r) => {
                            let mut t = totals.lock().unwrap();
                            t.0 += 1;
                            t.1 += r.merges;
                            t.2 += r.events;
                            t.3 += r.oracle_checks;
                        }
                        Err(e) => {
                            eprintln!("FAILED seed {seed}: {e}");
                            failed.store(true, Ordering::Relaxed);
                        }
                    }
                }
            })
        })
        .collect();
    for h in hs {
        h.join().unwrap();
    }
    let t = totals.lock().unwrap();
    println!(
        "{{\"cases\":{},\"merges\":{},\"events\":{},\"oracle_checks\":{},\"seconds\":{:.1},\"threads\":{},\"failed\":{}}}",
        t.0,
        t.1,
        t.2,
        t.3,
        start.elapsed().as_secs_f64(),
        threads,
        failed.load(Ordering::Relaxed)
    );
    if failed.load(Ordering::Relaxed) {
        std::process::exit(1);
    }
}

/// One replica process. Reads `status` / `quit` commands on stdin.
fn cmd_node(args: &[String]) {
    let id: usize = num(args, "--id", 0);
    let port: u16 = num(args, "--port", 0);
    let peers: Vec<(usize, SocketAddr)> = flag(args, "--peers")
        .unwrap_or_default()
        .split(',')
        .filter(|s| !s.is_empty())
        .map(|p| {
            let (i, port) = p.split_once(':').unwrap();
            (i.parse().unwrap(), format!("127.0.0.1:{port}").parse().unwrap())
        })
        .collect();
    let epoch_unix: u64 = num(args, "--epoch", unix_ms());
    let now = unix_ms();
    let epoch = if now >= epoch_unix {
        Instant::now() - Duration::from_millis(now - epoch_unix)
    } else {
        std::thread::sleep(Duration::from_millis(epoch_unix - now));
        Instant::now()
    };
    let cfg = NodeConfig {
        id,
        peers,
        edit_ms: num(args, "--edit-ms", 3000),
        edits_per_sec: num(args, "--rate", 50.0),
        sync_interval_ms: num(args, "--sync-ms", 50),
        faults: faults_from(args),
        seed: num(args, "--seed", 1u64).wrapping_mul(1000).wrapping_add(id as u64),
    };
    let listener = TcpListener::bind(("127.0.0.1", port)).expect("bind");
    let node = Node::start(cfg, listener, epoch);
    let stdin = std::io::stdin();
    let mut out = std::io::stdout();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        match line.trim() {
            "status" => {
                let s = node.status();
                let st = &node.stats;
                let l = |a: &std::sync::atomic::AtomicU64| a.load(Ordering::Relaxed);
                writeln!(
                    out,
                    "STATUS {} {} {:016x} {} {} {} {} {} {} {} {} {}",
                    s.id,
                    s.events,
                    s.text_hash,
                    s.text_len,
                    l(&st.local_edits),
                    l(&st.sessions_ok),
                    l(&st.sessions_failed),
                    l(&st.blocked_by_partition),
                    l(&st.dropped_msgs),
                    l(&st.bytes_sent),
                    l(&st.events_received),
                    l(&st.merge_ns)
                )
                .unwrap();
                out.flush().unwrap();
            }
            "quit" => break,
            _ => {}
        }
    }
    node.stop();
}

struct Child {
    proc: std::process::Child,
    stdin: std::process::ChildStdin,
    stdout: BufReader<std::process::ChildStdout>,
}

impl Child {
    fn status(&mut self) -> Vec<String> {
        writeln!(self.stdin, "status").unwrap();
        self.stdin.flush().unwrap();
        let mut line = String::new();
        self.stdout.read_line(&mut line).unwrap();
        line.split_whitespace().map(String::from).collect()
    }
}

/// Spawn N replica processes on localhost, inject faults, wait for convergence.
fn cmd_cluster(args: &[String]) {
    let n: usize = num(args, "--nodes", 5);
    let edit_ms: u64 = num(args, "--edit-ms", 3000);
    let faults = faults_from(args);
    let heal_ms = faults.heal_ms();
    let timeout_ms: u64 = num(args, "--timeout-ms", 60_000);
    // Find free ports.
    let ports: Vec<u16> = (0..n)
        .map(|_| TcpListener::bind("127.0.0.1:0").unwrap())
        .collect::<Vec<_>>()
        .iter()
        .map(|l| l.local_addr().unwrap().port())
        .collect();
    let epoch = unix_ms() + 500;
    let exe = std::env::current_exe().unwrap();
    let pass: Vec<&str> = ["--rate", "--sync-ms", "--drop", "--delay", "--seed"]
        .into_iter()
        .filter(|f| flag(args, f).is_some())
        .collect();
    let mut children: Vec<Child> = (0..n)
        .map(|i| {
            let peers: Vec<String> = (0..n).filter(|&j| j != i).map(|j| format!("{j}:{}", ports[j])).collect();
            let mut c = Command::new(&exe);
            c.arg("node").arg("--id").arg(i.to_string()).arg("--port").arg(ports[i].to_string());
            c.arg("--peers")
                .arg(peers.join(","))
                .arg("--epoch")
                .arg(epoch.to_string())
                .arg("--edit-ms")
                .arg(edit_ms.to_string());
            for f in &pass {
                c.arg(f).arg(flag(args, f).unwrap());
            }
            for (k, a) in args.iter().enumerate() {
                if a == "--partition" {
                    c.arg("--partition").arg(&args[k + 1]);
                }
            }
            let mut p = c.stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().expect("spawn node");
            let stdin = p.stdin.take().unwrap();
            let stdout = BufReader::new(p.stdout.take().unwrap());
            Child { proc: p, stdin, stdout }
        })
        .collect();
    let since_epoch = |e: u64| unix_ms().saturating_sub(e);

    // Sample during the (first) partition to show divergence.
    let mut during = None;
    if let Some(p) = faults.partitions.first() {
        let mid = (p.start_ms + p.end_ms) / 2;
        while since_epoch(epoch) < mid {
            std::thread::sleep(Duration::from_millis(10));
        }
        let hashes: Vec<String> = children.iter_mut().map(|c| c.status()[3].clone()).collect();
        let distinct = hashes.iter().collect::<std::collections::HashSet<_>>().len();
        during = Some(distinct);
        eprintln!("mid-partition: {distinct} distinct document states across {n} nodes");
    }

    let quiet_from = edit_ms.max(heal_ms);
    while since_epoch(epoch) < quiet_from {
        std::thread::sleep(Duration::from_millis(5));
    }
    let t0 = Instant::now();
    let mut converged_ms = None;
    let mut last = Vec::new();
    while t0.elapsed().as_millis() < timeout_ms as u128 {
        last = children.iter_mut().map(|c| c.status()).collect::<Vec<_>>();
        let edits: u64 = last.iter().map(|s| s[5].parse::<u64>().unwrap()).sum();
        let all_same = last.iter().all(|s| s[2] == last[0][2] && s[3] == last[0][3]);
        let complete = last[0][2].parse::<u64>().unwrap() == edits;
        if all_same && complete {
            converged_ms = Some(t0.elapsed().as_secs_f64() * 1e3);
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let col = |k: usize| -> u64 { last.iter().map(|s| s[k].parse::<u64>().unwrap_or(0)).sum() };
    println!(
        "{{\"nodes\":{n},\"edit_ms\":{edit_ms},\"heal_ms\":{heal_ms},\"drop_prob\":{},\"max_delay_ms\":{},\"events\":{},\"text_len\":{},\
\"converged\":{},\"convergence_ms_after_quiet\":{},\"distinct_states_mid_partition\":{},\"sessions_ok\":{},\"sessions_failed\":{},\
\"blocked_by_partition\":{},\"dropped_msgs\":{},\"bytes_sent\":{},\"events_received\":{},\"merge_ms_total\":{:.2}}}",
        faults.drop_prob,
        faults.max_delay_ms,
        last[0][2],
        last[0][4],
        converged_ms.is_some(),
        converged_ms.map_or("null".to_string(), |m| format!("{m:.1}")),
        during.map_or("null".to_string(), |d| d.to_string()),
        col(6),
        col(7),
        col(8),
        col(9),
        col(10),
        col(11),
        col(12) as f64 / 1e6
    );
    for c in &mut children {
        let _ = writeln!(c.stdin, "quit");
        let _ = c.stdin.flush();
    }
    for mut c in children {
        let _ = c.proc.wait();
    }
    if converged_ms.is_none() {
        std::process::exit(1);
    }
}

fn cmd_info(args: &[String]) {
    let path = flag(args, "--trace").expect("--trace PATH");
    let t = mergewalk::trace::TraceData::load(std::path::Path::new(&path)).unwrap();
    let o = t.to_oplog();
    let start = Instant::now();
    let b = mergewalk::Branch::checkout(&o);
    let ms = start.elapsed().as_secs_f64() * 1e3;
    println!(
        "{}: {} events, {} graph entries, {} op runs, replay {:.2} ms, final text {} chars, matches: {}",
        t.name,
        o.len(),
        o.graph.entries.len(),
        o.ops.len(),
        ms,
        b.text.len_chars(),
        b.text.to_string() == t.end_content
    );
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    match args.get(1).map(|s| s.as_str()) {
        Some("fuzz") => cmd_fuzz(&args),
        Some("node") => cmd_node(&args),
        Some("cluster") => cmd_cluster(&args),
        Some("info") => cmd_info(&args),
        _ => {
            eprintln!(
                "usage:\n  mergewalk fuzz [--cases N] [--threads T] [--steps S] [--seed X] [--oracle-prob P]\n  \
mergewalk cluster [--nodes N] [--edit-ms MS] [--rate EDITS_PER_SEC] [--sync-ms MS] [--drop P] [--delay MS] [--partition START-END:0,1|2,3]\n  \
mergewalk info --trace FILE.json.gz"
            );
            std::process::exit(2);
        }
    }
}
