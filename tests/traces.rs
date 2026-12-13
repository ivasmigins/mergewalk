//! Every real editing trace must replay to its recorded final text.

use mergewalk::naive_seq::NaiveSeq;
use mergewalk::trace::TraceData;
use mergewalk::walker::WalkOpts;
use mergewalk::{Branch, reference};
use std::path::PathBuf;

pub const TRACES: &[&str] =
    &["automerge-paper", "rustcode", "sveltecomponent", "seph-blog1", "friendsforever", "clownschool"];

fn load(name: &str) -> Option<TraceData> {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("traces/raw").join(format!("{name}.json.gz"));
    if !p.exists() {
        eprintln!("skipping {name}: run scripts/fetch-traces.sh");
        return None;
    }
    Some(TraceData::load(&p).unwrap())
}

#[test]
fn traces_replay_to_recorded_text() {
    for name in TRACES {
        let Some(t) = load(name) else { continue };
        let oplog = t.to_oplog();
        assert_eq!(oplog.len(), t.num_events());
        if !t.concurrent {
            assert_eq!(reference::linear_replay(&oplog), t.end_content, "{name} linear");
        }
        for fast_path in [true, false] {
            let (b, stats) = Branch::checkout_with::<mergewalk::btree_seq::BTreeSeq>(
                &oplog,
                WalkOpts { fast_path, ..Default::default() },
            );
            assert_eq!(b.text.to_string(), t.end_content, "{name} fast_path={fast_path}");
            eprintln!("{name}: fast_path={fast_path} {stats:?}");
        }
    }
}

#[test]
fn concurrent_traces_naive_seq() {
    for name in ["friendsforever", "clownschool"] {
        let Some(t) = load(name) else { continue };
        let oplog = t.to_oplog();
        let (b, _) = Branch::checkout_with::<NaiveSeq>(&oplog, WalkOpts::default());
        assert_eq!(b.text.to_string(), t.end_content, "{name}");
    }
}

#[test]
fn traces_file_format_roundtrip() {
    for name in TRACES {
        let Some(t) = load(name) else { continue };
        let oplog = t.to_oplog();
        for (text, compress) in
            [(None, false), (Some(t.end_content.as_str()), false), (Some(t.end_content.as_str()), true)]
        {
            let bytes = mergewalk::encoding::encode(&oplog, text, compress);
            let (o2, t2) = mergewalk::encoding::decode(&bytes).unwrap();
            assert_eq!(o2, oplog, "{name}");
            assert_eq!(t2.as_deref(), text);
            let (_, b) = mergewalk::encoding::load(&bytes).unwrap();
            assert_eq!(b.text.to_string(), t.end_content, "{name}");
        }
    }
}
