// Probe: how expensive are repeated incremental merges with many agents?
use mergewalk::rng::Rng;
use mergewalk::{Branch, OpLog};
use std::time::Instant;
fn main() {
    let agents: usize = std::env::args().nth(1).unwrap().parse().unwrap();
    let target: usize = std::env::args().nth(2).unwrap().parse().unwrap();
    let p: f64 = std::env::args().nth(3).unwrap().parse().unwrap();
    let mut rng = Rng::new(2);
    let mut oplog = OpLog::new();
    let ids: Vec<u32> = (0..agents).map(|i| oplog.get_or_create_agent(&format!("agent{i}"))).collect();
    let mut br: Vec<Branch> = (0..agents).map(|_| Branch::new()).collect();
    let t = Instant::now();
    let (mut merges, mut walked) = (0, 0);
    let mut merge_t = 0.0;
    while oplog.len() < target {
        let a = rng.below(agents);
        if rng.chance(p) {
            let mut b = rng.below(agents - 1);
            if b >= a {
                b += 1;
            }
            let tv = oplog.graph.union(&br[a].version, &br[b].version);
            let t1 = Instant::now();
            let s = br[a].merge(&oplog, &tv);
            merge_t += t1.elapsed().as_secs_f64();
            merges += 1;
            walked += s.walked;
            continue;
        }
        for _ in 0..6 {
            let len = br[a].text.len_chars();
            let pos = rng.below(len + 1);
            br[a].insert(&mut oplog, ids[a], pos, "x");
        }
    }
    println!(
        "{} events, {merges} merges, walked {walked}, merge time {:.2}s, total {:.2}s",
        oplog.len(),
        merge_t,
        t.elapsed().as_secs_f64()
    );
}
