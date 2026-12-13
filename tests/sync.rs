//! Replicas syncing over real TCP sockets with dropped messages and a
//! partition that later heals must all converge to the oracle's document.

use mergewalk::reference::reference_replay;
use mergewalk::sync::{Faults, Node, NodeConfig, Partition};
use std::net::TcpListener;
use std::time::{Duration, Instant};

fn cluster(n: usize, faults: Faults, edit_ms: u64, rate: f64, seed: u64) -> Vec<Node> {
    let listeners: Vec<TcpListener> = (0..n).map(|_| TcpListener::bind("127.0.0.1:0").unwrap()).collect();
    let addrs: Vec<_> = listeners.iter().map(|l| l.local_addr().unwrap()).collect();
    let epoch = Instant::now();
    listeners
        .into_iter()
        .enumerate()
        .map(|(i, l)| {
            let peers = (0..n).filter(|&j| j != i).map(|j| (j, addrs[j])).collect();
            let cfg = NodeConfig {
                id: i,
                peers,
                edit_ms,
                edits_per_sec: rate,
                sync_interval_ms: 20,
                faults: faults.clone(),
                seed: seed * 100 + i as u64,
            };
            Node::start(cfg, l, epoch)
        })
        .collect()
}

fn wait_converged(nodes: &[Node], timeout: Duration) -> bool {
    let t = Instant::now();
    while t.elapsed() < timeout {
        let st: Vec<_> = nodes.iter().map(|n| n.status()).collect();
        let edits: u64 = nodes.iter().map(|n| n.stats.local_edits.load(std::sync::atomic::Ordering::Relaxed)).sum();
        if st.iter().all(|s| s.events == st[0].events && s.text_hash == st[0].text_hash) && st[0].events as u64 == edits
        {
            return true;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    false
}

#[test]
fn sync_with_drops_and_partition_heals() {
    let faults =
        Faults { drop_prob: 0.2, max_delay_ms: 2, partitions: vec![Partition::parse("100-900:0,1|2,3,4").unwrap()] };
    let nodes = cluster(5, faults, 1000, 150.0, 1);
    // Mid-partition: the two sides must have diverged.
    std::thread::sleep(Duration::from_millis(600));
    let st: Vec<_> = nodes.iter().map(|n| n.status()).collect();
    assert_ne!(st[0].text_hash, st[2].text_hash, "partition did not isolate groups");
    std::thread::sleep(Duration::from_millis(400));
    assert!(wait_converged(&nodes, Duration::from_secs(30)), "cluster did not converge after heal");
    let blocked: u64 =
        nodes.iter().map(|n| n.stats.blocked_by_partition.load(std::sync::atomic::Ordering::Relaxed)).sum();
    let dropped: u64 = nodes.iter().map(|n| n.stats.dropped_msgs.load(std::sync::atomic::Ordering::Relaxed)).sum();
    assert!(blocked > 0 && dropped > 0);
    // Every replica's text equals the reference CRDT applied to its own event order.
    for n in &nodes {
        let d = n.doc.lock().unwrap();
        assert_eq!(d.branch.text.to_string(), reference_replay(&d.oplog));
    }
    for n in nodes {
        n.stop();
    }
}

#[test]
fn sync_without_faults() {
    let nodes = cluster(3, Faults::default(), 300, 200.0, 2);
    std::thread::sleep(Duration::from_millis(300));
    assert!(wait_converged(&nodes, Duration::from_secs(10)));
    for n in nodes {
        n.stop();
    }
}
