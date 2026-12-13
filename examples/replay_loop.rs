// Replay a trace repeatedly (for profiling / quick timing).
fn main() {
    let path = std::env::args().nth(1).unwrap();
    let n: usize = std::env::args().nth(2).map_or(200, |s| s.parse().unwrap());
    let t = mergewalk::trace::TraceData::load(std::path::Path::new(&path)).unwrap();
    let o = t.to_oplog();
    let mut samples = Vec::new();
    for _ in 0..n {
        let start = std::time::Instant::now();
        let b = mergewalk::Branch::checkout(&o);
        samples.push(start.elapsed().as_secs_f64() * 1e3);
        std::hint::black_box(b);
    }
    samples.sort_by(|a, b| a.partial_cmp(b).unwrap());
    println!("{}: median {:.3} ms/replay (min {:.3})", t.name, samples[n / 2], samples[0]);
}
