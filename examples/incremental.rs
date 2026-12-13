//! Partial replay: load automerge-paper (260k events) from a file with cached
//! text, then merge a remote branch of 20 keystrokes that forked `k` events
//! before the tip. Eg-walker only replays the region since the fork.
use mergewalk::{Branch, encoding};
use std::time::Instant;

fn main() {
    let t = mergewalk::trace::TraceData::load(std::path::Path::new("traces/raw/automerge-paper.json.gz")).unwrap();
    let base = t.to_oplog();
    let n = base.len();
    let text = Branch::checkout(&base).text.to_string();
    let file = encoding::encode(&base, Some(&text), false);
    println!("{{\"events\":{n},\"file_bytes\":{}}}", file.len());
    for k in [1usize, 10, 100, 1_000, 10_000, 100_000] {
        let mut samples = Vec::new();
        let mut walked = 0;
        for _ in 0..21 {
            let (mut oplog, mut branch) = encoding::load(&file).unwrap();
            // Remote user forks k events before the tip and types 20 chars at the start of a paragraph.
            let fork = n - 1 - k;
            let doc_at_fork = {
                let mut b = Branch::new();
                b.merge(&oplog, &[fork]);
                b.text.len_chars()
            };
            let remote = oplog.get_or_create_agent("remote");
            let pos = doc_at_fork / 3;
            let r = oplog.add_insert_at(remote, &[fork], pos, "remote edit 12345678");
            let target = oplog.graph.union(&branch.version, &[r.end - 1]);
            let s = Instant::now();
            let st = branch.merge(&oplog, &target);
            samples.push(s.elapsed().as_secs_f64() * 1e6);
            walked = st.walked;
            std::hint::black_box(&branch);
        }
        samples.sort_by(|a, b| a.partial_cmp(b).unwrap());
        println!("{{\"fork_depth\":{k},\"walked_events\":{walked},\"merge_us_median\":{:.1}}}", samples[10]);
    }
}
