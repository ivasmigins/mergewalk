//! Benchmark harness: Eg-walker (mergewalk) vs diamond-types, Automerge, Yrs.
//!
//! Each (trace, implementation) pair runs in two fresh processes:
//! `prepare` builds the document from the trace (untimed setup) and saves it in
//! the implementation's native format; `measure` loads that file repeatedly
//! (median time), then once more with a counting allocator for peak/steady heap.

mod adapters;
mod synth;

use mergewalk::trace::TraceData;
use serde_json::{Value, json};
use std::alloc::{GlobalAlloc, Layout, System};
use std::hint::black_box;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering::Relaxed};
use std::time::Instant;

struct Counter;
static CUR: AtomicIsize = AtomicIsize::new(0);
static PEAK: AtomicIsize = AtomicIsize::new(0);
static TRACK: AtomicBool = AtomicBool::new(false);

unsafe impl GlobalAlloc for Counter {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        let p = unsafe { System.alloc(l) };
        if TRACK.load(Relaxed) {
            let c = CUR.fetch_add(l.size() as isize, Relaxed) + l.size() as isize;
            PEAK.fetch_max(c, Relaxed);
        }
        p
    }
    unsafe fn dealloc(&self, ptr: *mut u8, l: Layout) {
        unsafe { System.dealloc(ptr, l) };
        if TRACK.load(Relaxed) {
            CUR.fetch_sub(l.size() as isize, Relaxed);
        }
    }
    unsafe fn realloc(&self, ptr: *mut u8, l: Layout, new: usize) -> *mut u8 {
        let p = unsafe { System.realloc(ptr, l, new) };
        if TRACK.load(Relaxed) {
            let d = new as isize - l.size() as isize;
            let c = CUR.fetch_add(d, Relaxed) + d;
            PEAK.fetch_max(c, Relaxed);
        }
        p
    }
}

#[global_allocator]
static GLOBAL: Counter = Counter;

/// Run `f` with allocation tracking; returns (result, peak bytes above start,
/// bytes still live when `f` returns).
fn track<T>(f: impl FnOnce() -> T) -> (T, isize, isize) {
    TRACK.store(true, Relaxed);
    let base = CUR.load(Relaxed);
    PEAK.store(base, Relaxed);
    let r = f();
    let peak = PEAK.load(Relaxed) - base;
    let live = CUR.load(Relaxed) - base;
    TRACK.store(false, Relaxed);
    (r, peak, live)
}

fn max_rss() -> i64 {
    let mut u: libc::rusage = unsafe { std::mem::zeroed() };
    unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut u) };
    u.ru_maxrss as i64 // bytes on macOS
}

/// Time `f` repeatedly: at least `min_runs` and at least ~1.5 s, at most 200
/// runs. Returns (median ms, min ms, runs).
fn time_it<T>(min_runs: usize, mut f: impl FnMut() -> T) -> (f64, f64, usize) {
    let mut samples = Vec::new();
    let start = Instant::now();
    while samples.len() < min_runs || (start.elapsed().as_secs_f64() < 1.5 && samples.len() < 200) {
        let t = Instant::now();
        let r = f();
        samples.push(t.elapsed().as_secs_f64() * 1e3);
        drop(black_box(r));
    }
    samples.sort_by(|a, b| a.partial_cmp(b).unwrap());
    (samples[samples.len() / 2], samples[0], samples.len())
}

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..")
}

/// name, agents, events, sync probability per step, seed
pub const SYNTH: &[(&str, usize, usize, f64, u64)] =
    &[("synth-2a", 2, 100_000, 0.05, 1), ("synth-8a", 8, 100_000, 0.02, 2), ("synth-16a-rare", 16, 100_000, 0.005, 3)];

fn synth_path(name: &str) -> PathBuf {
    root().join("traces/synth").join(format!("{name}.json.gz"))
}

/// Write a trace in the editing-traces concurrent JSON format.
fn save_trace(t: &TraceData, path: &Path) {
    let txns: Vec<Value> = t
        .txns
        .iter()
        .map(|x| {
            let patches: Vec<Value> = x.patches.iter().map(|p| json!([p.pos, p.del, p.ins])).collect();
            json!({"parents": x.parents, "agent": x.agent, "patches": patches})
        })
        .collect();
    let v = json!({"kind": "concurrent", "endContent": t.end_content, "numAgents": t.num_agents, "txns": txns});
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let f = std::fs::File::create(path).unwrap();
    let mut gz = flate2::write::GzEncoder::new(f, flate2::Compression::default());
    use std::io::Write;
    gz.write_all(v.to_string().as_bytes()).unwrap();
    gz.finish().unwrap();
}

fn load_trace(name: &str) -> TraceData {
    if SYNTH.iter().any(|x| x.0 == name) {
        let p = synth_path(name);
        if !p.exists() {
            let &(n, a, e, pr, s) = SYNTH.iter().find(|x| x.0 == name).unwrap();
            let t = synth::generate(n, a, e, pr, s);
            save_trace(&t, &p);
        }
        return TraceData::load(&p).unwrap();
    }
    TraceData::load(&root().join("traces/raw").join(format!("{name}.json.gz"))).unwrap()
}

fn build(imp: &str, t: &TraceData) -> Vec<u8> {
    match imp {
        "egwalker" => adapters::egwalker::build(t),
        "diamond-types" => adapters::dt::build(t),
        "automerge" => adapters::am::build(t),
        "yrs" => adapters::y::build(t),
        _ => panic!("unknown impl {imp}"),
    }
}

fn prepare(trace: &str, imp: &str, out: &Path) -> Value {
    let t = load_trace(trace);
    let start = Instant::now();
    let bytes = build(imp, &t);
    let build_ms = start.elapsed().as_secs_f64() * 1e3;
    std::fs::write(out, &bytes).unwrap();
    std::fs::write(expected_path(out), &t.end_content).unwrap();
    let mut v = json!({"trace": trace, "impl": imp, "file_bytes": bytes.len(), "build_ms": build_ms,
        "events": t.num_events(), "txns": t.txns.len(), "concurrent": t.concurrent, "agents": t.num_agents,
        "end_chars": t.end_content.chars().count()});
    if !t.concurrent {
        let (ms, _, runs) = time_it(3, || match imp {
            "egwalker" => adapters::egwalker::local(&t),
            "diamond-types" => adapters::dt::local(&t),
            "automerge" => adapters::am::local(&t),
            "yrs" => adapters::y::local(&t),
            _ => unreachable!(),
        });
        v["local_ms"] = json!(ms);
        v["local_runs"] = json!(runs);
    }
    if imp == "egwalker" {
        let o = t.to_oplog();
        v["file_bytes_deflate"] = json!(mergewalk::encoding::encode(&o, None, true).len());
        v["file_bytes_with_text"] = json!(mergewalk::encoding::encode(&o, Some(&t.end_content), false).len());
        v["oplog_heap_estimate"] = json!(o.heap_size());
        v["graph_entries"] = json!(o.graph.entries.len());
        v["op_runs"] = json!(o.ops.len());
    }
    v
}

fn expected_path(bin: &Path) -> PathBuf {
    bin.with_extension("expected.txt")
}

/// Peak RSS of a fresh process that reads the file and loads it once (document
/// kept alive). Nothing else is allocated, so this is the cleanest RSS number.
fn rss_only(imp: &str, bin: &Path) -> Value {
    let bytes = std::fs::read(bin).unwrap();
    let base = max_rss();
    let len = match imp {
        "egwalker" => {
            let d = adapters::egwalker::load(&bytes);
            let r = max_rss();
            black_box(&d);
            return json!({"load_max_rss_bytes": r, "baseline_rss_bytes": base});
        }
        "diamond-types" => black_box(adapters::dt::load(&bytes)).1.len(),
        "automerge" => black_box(adapters::am::load(&bytes)).1.len(),
        "yrs" => black_box(adapters::y::load(&bytes)).1.len(),
        _ => panic!(),
    };
    json!({"load_max_rss_bytes": max_rss(), "baseline_rss_bytes": base, "len": len})
}

fn measure(trace: &str, imp: &str, bin: &Path) -> Value {
    let bytes = std::fs::read(bin).unwrap();
    let expect = &std::fs::read_to_string(expected_path(bin)).unwrap();
    let mut v = json!({"trace": trace, "impl": imp});

    // Correctness check (also warms up).
    let text = match imp {
        "egwalker" => adapters::egwalker::load(&bytes).1.text.to_string(),
        "diamond-types" => adapters::dt::load(&bytes).1,
        "automerge" => adapters::am::load(&bytes).1,
        "yrs" => adapters::y::load(&bytes).1,
        _ => panic!(),
    };
    v["text_matches"] = json!(&text == expect);
    v["text_len_matches"] = json!(text.chars().count() == expect.chars().count());

    let (med, min, runs) = match imp {
        "egwalker" => time_it(5, || adapters::egwalker::load(&bytes)),
        "diamond-types" => time_it(5, || adapters::dt::load(&bytes)),
        "automerge" => time_it(5, || adapters::am::load(&bytes)),
        "yrs" => time_it(5, || adapters::y::load(&bytes)),
        _ => unreachable!(),
    };
    v["merge_ms"] = json!(med);
    v["merge_ms_min"] = json!(min);
    v["merge_runs"] = json!(runs);

    // Memory: peak during load, and live heap once loaded (document kept alive).
    let (peak, live) = match imp {
        "egwalker" => {
            let ((oplog, branch), p, l) = track(|| adapters::egwalker::load(&bytes));
            // Steady state with the event graph left on disk: just the text.
            let ((), _, freed) = track(|| drop(oplog));
            v["steady_text_only_bytes"] = json!(l + freed);
            drop(branch);
            (p, l)
        }
        "diamond-types" => {
            let (d, p, l) = track(|| adapters::dt::load(&bytes));
            drop(d);
            (p, l)
        }
        "automerge" => {
            let (d, p, l) = track(|| adapters::am::load(&bytes));
            drop(d);
            (p, l)
        }
        "yrs" => {
            let (d, p, l) = track(|| adapters::y::load(&bytes));
            drop(d);
            (p, l)
        }
        _ => unreachable!(),
    };
    v["peak_heap_bytes"] = json!(peak);
    v["steady_heap_bytes"] = json!(live);

    // Extra Eg-walker / diamond-types variants.
    if imp == "egwalker" {
        use mergewalk::btree_seq::BTreeSeq;
        use mergewalk::walker::WalkOpts;
        let (oplog, branch) = adapters::egwalker::load(&bytes);
        let with_text = mergewalk::encoding::encode(&oplog, Some(&branch.text.to_string()), false);
        let (m, _, _) = time_it(5, || mergewalk::encoding::load(&with_text).unwrap());
        v["cached_load_ms"] = json!(m);
        let (d, p, l) = track(|| mergewalk::encoding::load(&with_text).unwrap());
        drop(d);
        v["cached_load_peak_bytes"] = json!(p);
        v["cached_load_steady_bytes"] = json!(l);
        let (m, _, _) = time_it(5, || mergewalk::Branch::checkout(&oplog));
        v["replay_ms"] = json!(m);
        let (m, _, _) = time_it(3, || {
            mergewalk::Branch::checkout_with::<BTreeSeq>(&oplog, WalkOpts { fast_path: false, ..Default::default() })
        });
        v["replay_nofast_ms"] = json!(m);
        let (_, stats) = mergewalk::Branch::checkout_with::<BTreeSeq>(&oplog, WalkOpts::default());
        v["walk_fast_events"] = json!(stats.fast);
        v["walk_slow_events"] = json!(stats.slow);
        v["walk_resets"] = json!(stats.resets);
        v["walk_peak_state_bytes"] = json!(stats.peak_state_bytes);
        let ((), p, _) = track(|| drop(black_box(mergewalk::Branch::checkout(&oplog))));
        v["replay_peak_bytes"] = json!(p);
        let ((), p, _) = track(|| {
            drop(black_box(mergewalk::Branch::checkout_with::<BTreeSeq>(
                &oplog,
                WalkOpts { fast_path: false, ..Default::default() },
            )))
        });
        v["replay_nofast_peak_bytes"] = json!(p);
    }
    if imp == "diamond-types" {
        let (o, _) = adapters::dt::load(&bytes);
        let (m, _, _) = time_it(5, || o.checkout_tip());
        v["replay_ms"] = json!(m);
    }
    v["max_rss_bytes"] = json!(max_rss());
    v
}

fn run_child(args: &[&str]) -> Value {
    let out = std::process::Command::new(std::env::current_exe().unwrap()).args(args).output().unwrap();
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr).to_string();
        eprintln!("child {args:?} failed: {err}");
        return json!({ "error": err });
    }
    serde_json::from_slice(&out.stdout).unwrap()
}

fn flag<'a>(a: &[&'a str], name: &str) -> Option<&'a str> {
    a.iter().position(|x| *x == name).map(|i| a[i + 1])
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let a: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
    match a.get(1).copied() {
        Some("prepare") => println!("{}", prepare(a[2], a[3], Path::new(a[4]))),
        Some("measure") => println!("{}", measure(a[2], a[3], Path::new(a[4]))),
        Some("rss") => println!("{}", rss_only(a[2], Path::new(a[3]))),
        Some("gen-synth") => {
            for &(n, ..) in SYNTH {
                let t = Instant::now();
                let tr = load_trace(n);
                eprintln!("{n}: {} events, {} txns, {:.1}s", tr.num_events(), tr.txns.len(), t.elapsed().as_secs_f64());
            }
        }
        Some("all") => {
            let traces: Vec<String> = match flag(&a, "--traces") {
                Some(s) => s.split(',').map(String::from).collect(),
                None => {
                    ["automerge-paper", "seph-blog1", "rustcode", "sveltecomponent", "friendsforever", "clownschool"]
                        .iter()
                        .map(|s| s.to_string())
                        .chain(SYNTH.iter().map(|s| s.0.to_string()))
                        .collect()
                }
            };
            let impls: Vec<String> = match flag(&a, "--impls") {
                Some(s) => s.split(',').map(String::from).collect(),
                None => adapters::IMPLS.iter().map(|s| s.to_string()).collect(),
            };
            let out_path = flag(&a, "--out").map(PathBuf::from).unwrap_or_else(|| root().join("results/bench.jsonl"));
            let tmp = root().join("results/tmp");
            std::fs::create_dir_all(&tmp).unwrap();
            let mut out = std::fs::OpenOptions::new().create(true).append(true).open(&out_path).unwrap();
            for tr in &traces {
                for imp in &impls {
                    let bin = tmp.join(format!("{tr}.{imp}.bin"));
                    let bin_s = bin.to_str().unwrap();
                    eprintln!("== {tr} / {imp}");
                    let p = run_child(&["prepare", tr, imp, bin_s]);
                    let mut m = run_child(&["measure", tr, imp, bin_s]);
                    let r = run_child(&["rss", imp, bin_s]);
                    m["load_max_rss_bytes"] = r["load_max_rss_bytes"].clone();
                    m["baseline_rss_bytes"] = r["baseline_rss_bytes"].clone();
                    if let (Some(mo), Some(po)) = (m.as_object_mut(), p.as_object()) {
                        for (k, v) in po {
                            mo.entry(k.clone()).or_insert(v.clone());
                        }
                    }
                    eprintln!("   {m}");
                    use std::io::Write;
                    writeln!(out, "{m}").unwrap();
                }
            }
        }
        _ => eprintln!(
            "usage: mergewalk-bench all [--traces a,b] [--impls x,y] [--out file] | prepare T I FILE | measure T I FILE"
        ),
    }
}
