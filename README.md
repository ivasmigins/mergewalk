# mergewalk

**Eg-walker, the collaborative text editing algorithm from Gentle & Kleppmann (EuroSys 2025),
built from scratch in Rust and benchmarked against Automerge, Yrs and diamond-types.**

Eg-walker stores only the history of edits (an event graph) and keeps a CRDT in memory *only
while it merges concurrent edits*, then throws it away. This repo implements the event graph,
the merge walk, an order-statistic B-tree CRDT, a rope, a compact file format, a TCP sync
protocol with fault injection, and a fuzzer that checks every merge against a naive O(n²) CRDT.

## Headline

On `automerge-paper` (259,778 keystrokes):

* **Loading the file takes 2.54 ms, against 366 ms for Automerge (144x faster).** The load
  replays the full history and produces the text. Holding the loaded document takes
  **1.1 MB of heap, against 43.1 MB**, and peak heap during the load is **2.3 MB, against
  247 MB**. With the current text cached in the file, the load takes **0.79 ms**.
* **Merging a remote 20-keystroke branch into the loaded document takes about 20 µs** when
  the branch forked 1,000 events before the tip. Eg-walker only replays from the fork
  point onward.
* This implementation is **1.1–1.6x slower than diamond-types** on the six real traces.
  diamond-types is the paper authors' own Eg-walker. On synthetic workloads with heavy
  concurrency, mergewalk is **2.7–3.6x slower**.
* **Correctness was fuzzed.** 1,000,000 random concurrent-editing cases ran with no
  failures: 61.0M merges and 3.2M checks against an independent O(n²) reference CRDT.

All numbers come from runs on one machine: an Apple M5 Pro (18 cores at two performance
levels, 6 + 12; 48 GB), macOS 27.0.1, Rust 1.99.1, single thread. The crate versions were
automerge 0.12.0, yrs 0.28.2 and diamond-types at git `89ae3a0`. Each timing is the median
over three runs of the suite, where each run takes its own median over at least 5 timed
repetitions (see [Methodology](#methodology)).

![Load + merge time](figures/merge_time.png)

## Results

### Load a saved document and produce its text

Times are in ms; the range is the min–max of the three suite runs. Heap is counted by a
global allocator wrapper. Peak RSS is measured in a fresh process that does nothing but
read the file and load it once. "text ok" means the final text equals the trace's recorded
text.

| trace | events | mergewalk | diamond-types | Automerge | Yrs |
|---|---:|---:|---:|---:|---:|
| automerge-paper | 259,778 | 2.54 (2.25–2.59) | 2.03 (1.43–2.43) | 366 (329–384) | 3.08 (2.61–3.52) |
| seph-blog1 | 368,209 | 3.66 (2.49–3.80) | 2.43 (1.67–2.82) | 236 (145–273) | 4.71 (3.04–5.89) |
| rustcode | 979,844 | 3.50 (1.98–4.40) | 2.52 (1.47–3.04) | 258 (154–262) | 2.53 (1.60–2.98) |
| sveltecomponent | 169,517 | 1.03 (0.78–1.18) | 0.70 (0.47–0.94) | 55 (37–69) | 0.96 (0.65–1.25) |
| friendsforever (2 users, concurrent) | 26,078 | 3.14 (2.51–5.28) | 2.91 (1.72–3.54) | 38 (20–39) | 0.49 (0.28–0.78) |
| clownschool (2 users, concurrent) | 24,326 | 5.82 (3.48–8.19) | 3.64 (2.40–4.21) | 35 (21–36) | 0.32 (0.19–0.33) |
| synth-2a (2 agents) | 100,001 | 46 (31–52) | 17 (10–18) | 86 (46–135) ¹ | 9.75 (5.61–11) |
| synth-8a (8 agents) | 100,001 | 155 (84–204) | 53 (31–60) | 88 (49–98) ¹ | 9.41 (5.32–14) ¹ |
| synth-16a-rare (16 agents) | 100,000 | 305 (153–364) | 85 (43–89) | 99 (51–131) ¹ | 15 (7.46–19) ¹ |

¹ Automerge and Yrs do not reproduce the synthetic traces' text exactly (see
[Limitations](#limitations)). mergewalk and diamond-types produce byte-identical output on
every trace.

| automerge-paper | mergewalk | diamond-types | Automerge | Yrs |
|---|---:|---:|---:|---:|
| file size | 217 kB (74 kB deflated) | 106 kB | 129 kB | 223 kB |
| heap held after load | 1.1 MB | 1.4 MB | 43.1 MB | 2.4 MB |
| ...text only, event graph dropped | 197 kB | – | – | – |
| peak heap during load | 2.3 MB | 1.9 MB | 246.6 MB | 2.6 MB |
| peak RSS of a load-only process | 5.2 MB | 5.1 MB | 322.2 MB | 5.8 MB |
| apply all 259,778 edits locally | 11 ms | 13 ms | 3,360 ms | 3,593 ms |

![Memory](figures/memory.png)

The full tables for every trace are in [`results/summary.md`](results/summary.md), generated
from [`results/bench.jsonl`](results/bench.jsonl). They cover file sizes, peak heap, RSS,
local-edit times and walk statistics.

### Ablation: critical versions

Eg-walker's main trick applies whenever every event in the walk either happened before or
after a version. At such a *critical version* it drops the CRDT and applies operations
directly to the text. The figure below compares replay with that fast path on and off.

* **Sequential traces:** the fast path makes replay 5–6.5x faster (e.g. automerge-paper:
  1.70 vs 9.27 ms).
* **The two real concurrent traces:** 1.4–1.5x faster.
* **Synthetic traces:** almost every event is concurrent with something, so there are no
  critical versions to exploit and both modes take the same time.

![Ablation](figures/ablation.png)

### Partial replay

The experiment loads `automerge-paper` from a file with cached text. It then merges a
20-keystroke remote branch that forked *k* events before the tip. Figures are medians of 21
merges, from three runs of `examples/incremental.rs`; raw output is in
[`results/incremental.jsonl`](results/incremental.jsonl).

| fork depth *k* | events walked | merge time (µs), three runs |
|---:|---:|---|
| 1 | 21 | 1.2 / 1.3 / 1.0 |
| 100 | 120 | 4.1 / 3.8 / 4.2 |
| 1,000 | 1,020 | 19.7 / 19.3 / 21.9 |
| 10,000 | 10,020 | 144 / 148 / 149 |
| 100,000 | 100,020 | 2,683 / 2,700 / 2,694 |

The cost scales with the concurrent region, not with document history. At *k* = 100,000
the merge is slower than a full sequential replay (1.7 ms), because every one of those
events needs the CRDT.

### Sync over TCP with faults

`mergewalk cluster` starts N separate OS processes that edit at random, run anti-entropy
over TCP every 20 ms, and inject faults. Faults are dropped messages (each one aborts the
session), random delays, and timed network partitions. Convergence means every node
reports the same event count and text hash, and that count equals the total number of
local edits. Raw output is in [`results/cluster.jsonl`](results/cluster.jsonl).

| nodes | faults | events | distinct docs mid-partition | converged | after edits stop and the partition heals |
|---:|---|---:|---:|:-:|---:|
| 5 | none | 1,310 | – | yes | 47 ms |
| 5 | 20% drop, ≤5 ms delay, partition {0,1}\|{2,3,4} from 0.5–2.5 s | 1,299 | 5 | yes | 173 ms |
| 10 | 30% drop, ≤5 ms delay, 3-way partition from 0.5–2.0 s | 1,283 | 10 | yes | 391 ms |

## Tests

```
cargo test --release      # 20 tests, a few seconds once the traces are downloaded
```

* **Convergence fuzzer** (`src/fuzz.rs`):
  * Each case runs 3–5 replicas through 60 steps of random concurrent edits, including
    emoji and multi-byte text.
  * Replicas sync partially, receiving events in random topological orders, and merge
    incrementally.
  * Every replica must end with the same text. That text must also match a fresh replay
    in all four walk modes (fast path on/off × walk order), a replay with the Vec-based
    CRDT, and the independent O(n²) reference CRDT in `src/reference.rs`, which shares no
    code with the walker.
  * Release builds run with debug assertions and overflow checks enabled.
  * The last campaign ran on the final code: **1,000,000 cases, 0 failures**, with 159.5M
    events, 61.0M merges and 3.2M oracle comparisons. It took 404 s on 16 threads; see
    [`results/fuzz.json`](results/fuzz.json). An earlier 1M-case campaign, run before the
    rope and B-tree optimisations, also passed.
  * Bugs injected on purpose into the merge logic during development were caught by the
    fuzzer.
* **Traces:**
  * All six real traces replay to their recorded final text, with the fast path on and off.
  * The concurrent traces also replay correctly with the naive CRDT.
  * Every trace survives a round trip through the file format, with and without cached
    text and DEFLATE.
* **Property tests (proptest):**
  * The B-tree against the Vec CRDT (400 cases).
  * Rope edits against `Vec<char>` (256 cases, plus a 30k-operation run).
  * Event-graph `diff` / `contains` / `dominates` / `union` / `find_conflicting` against
    brute-force ancestor sets on random DAGs (300 cases).
  * RLE op compression against per-event replay and slicing (300 cases).
* **File format:** varint round trips, and decoding truncated or bit-flipped files returns
  an error and never panics.
* **Sync:** 5 in-process nodes over real sockets with 20% message drop and a partition.
  The test checks that the nodes diverge during the partition, converge after it heals,
  and match the oracle.
* `cargo clippy --all-targets --workspace` is clean.

## Build and run

You need a Rust toolchain. `rust-toolchain.toml` pins 1.99.1 for this directory only. The
figures need Python with matplotlib.

```sh
scripts/fetch-traces.sh                       # downloads the six editing traces (~2.5 MB)
cargo test --release                          # tests
cargo build --profile fuzz --bin mergewalk    # fuzz build, release + debug assertions
./target/fuzz/mergewalk fuzz --cases 1000000 --threads 16

cargo build --release -p mergewalk-bench
./target/release/mergewalk-bench gen-synth    # writes traces/synth/ (cached)
./target/release/mergewalk-bench all          # appends to results/bench.jsonl, ~5 min per run
uv venv .venv && uv pip install --python .venv matplotlib==3.11.2
.venv/bin/python scripts/plot.py              # figures/*.png and results/summary.md

cargo run --release --example incremental     # partial replay experiment
./target/release/mergewalk cluster --nodes 5 --edit-ms 3000 --rate 100 --sync-ms 20 \
    --drop 0.2 --delay 5 --partition '500-2500:0,1|2,3,4'
./target/release/mergewalk info --trace traces/raw/friendsforever.json.gz
```

## Design

```
 OpLog (persistent)                          Walker (transient, per merge)
 ┌──────────────────────────────┐           ┌─────────────────────────────────────────┐
 │ Graph: RLE entries           │  find_    │ topological walk (DFS, branch-following)│
 │   start..end, parents        │ conflict  │  ├─ critical version? → apply op as-is  │
 │ Agents: lv ↔ (name, seq)     │ ────────► │  └─ else: retreat/advance prepare ver.  │
 │ Ops: RLE runs (ins/del,      │           │       → integrate into BTreeSeq (YjsMod)│
 │      fwd/backspace, content) │           │       → transformed pos in effect ver.  │
 └──────────────────────────────┘           └───────────────┬─────────────────────────┘
                                                            ▼
                                                 Rope (document text)
```

### Event graph

Code: `src/causalgraph.rs`, `src/oplog.rs`.

* Every keystroke is an event with a local version (LV).
* A run of events where each one's only parent is the previous LV is stored as one graph
  entry. The 260k-keystroke `automerge-paper` trace is therefore a single entry.
* Operations are run-length encoded separately: typing runs, delete-key runs and backspace
  runs.
* Graph queries:
  * `diff`: the events only in A and only in B.
  * `contains`, `dominates` and `union`.
  * `find_conflicting`: finds the latest version that every event in two frontiers either
    precedes or follows. That is the only region a merge has to replay.

### Merge

Code: `src/walker.rs`.

* **Walk order.** Events are walked in a depth-first topological order that keeps following
  the current branch, so the CRDT's prepare version rarely jumps between interleaved
  branches. Plain LV order made the synthetic 8-agent trace about 27x slower.
* **Per run of events:**
  1. Diff the CRDT's prepare version against the run's parents.
  2. Retreat and advance the difference by adjusting per-item counters by ±1. These
     adjustments commute, so their order does not matter.
  3. Integrate the run into the CRDT.
  4. Read off the transformed position in the effect version and apply it to the rope.
* **Critical versions.** At a critical version the CRDT is dropped and events go straight
  to the text. When concurrency resumes, the CRDT is rebuilt from a single placeholder run
  that stands for the whole document.

### Sequence CRDT

Code: `src/btree_seq.rs`.

* An arena B-tree. Leaves hold RLE runs of items `{id, origin_left, origin_right,
  prepare_state, ever_deleted}`.
* Internal nodes cache three counts per child: all items, prepare-visible items, and
  effect-visible items.
* An id → leaf index and parent pointers make retreat and advance O(log n).
* Ordering follows YjsMod / FugueMax, with ties broken by (agent name, seq). On synthetic
  traces with real same-position conflicts this produces byte-identical text to
  diamond-types.

### Rope

Code: `src/rope.rs`. A two-level rope: blocks of chunks of 512 bytes or fewer, a cache of
the last block located, and an ASCII fast path.

### File format

Code: `src/encoding.rs`.

* Varint and zigzag columns hold the agents, then one record per RLE run (kind, direction,
  parent mode, position delta), then all inserted content.
* Optionally, the current text is stored too, so that loading needs no replay.
* Optional DEFLATE compression.
* Corrupted input returns an error instead of panicking.

### Sync

Code: `src/sync.rs`.

* Each session exchanges `Hello{version vector}` in both directions.
* Each side then sends the runs the other lacks, addressed by `(agent, seq)`, and the
  receiver merges them with Eg-walker.
* The fault injector drops messages (aborting the session), delays them, and enforces
  timed partitions. Anti-entropy rounds repeat every few milliseconds.

### Oracle

Code: `src/reference.rs`. A tombstone CRDT that recomputes each event's full ancestor set
to decide visibility. It is O(n²) but obviously correct. `src/naive_seq.rs`, a Vec-based
CRDT plugged into the walker, serves as a second oracle for the B-tree.

## Methodology

* **Traces.**
  * The six traces come from [josephg/editing-traces](https://github.com/josephg/editing-traces).
  * The synthetic traces are generated by `bench/src/synth.rs` (seeded): N agents type in
    bursts at random cursor positions, 20% of keystrokes are backspaces, and with
    probability *p* per step an agent pulls another agent's state (*p* = 0.05, 0.02, 0.005
    for 2, 8 and 16 agents).
  * The synthetic text includes a multi-byte character (`é`).
* **Building the saved files.** A separate `prepare` process builds each library's saved
  file from the trace:
  * Automerge uses one actor per agent and commits once per trace transaction.
  * Yrs uses UTF-16 offsets; all traces are in the Basic Multilingual Plane.
  * Concurrent traces are replayed per agent against each agent's own view.
* **Measurement.**
  * A fresh `measure` process times `load(file) → text`. It runs at least 5 repetitions
    and as many as fit in about 1.5 s, capped at 200, and keeps the median.
  * A third process measures peak RSS for a single load.
  * mergewalk's load+merge time includes decoding plus a full Eg-walker replay with no
    cached text. The cached-text load time is reported separately.
* **Noise.** The machine was shared with other desktop applications, and results depended
  on whether the benchmark thread landed on a performance or an efficiency core.
  * The suite was therefore run three times in the foreground at load average 3–7, and
    the README reports the median of the three per-run medians.
  * Individual runs varied by up to 2x. The ranking between libraries was the same in
    every run.
  * An earlier run of the suite as a background task (lower scheduling priority) was
    about 1.5x slower across all libraries. It was discarded.
* **Settings.** Release profile with `codegen-units = 1` and thin LTO.

## Limitations

* **No browser/WebSocket demo.** It was a stretch goal and was not built. Sync is TCP
  between local processes only.
* **Slower than diamond-types everywhere.** On the real traces the gap is 1.1–1.6x. With
  heavy concurrency it is 2.7–3.6x. In an instrumented profile of synth-16a, the largest
  share (about 58 of 150 ms) went to retreat and advance as the walk switches between
  branches, and about 15 ms went to graph diffs. I did not close that gap.
* **Yrs is much faster on concurrent histories.** On friendsforever, clownschool and the
  synthetic traces it is 5–20x faster. A Yrs file stores the final CRDT structure, so
  loading needs no replay. mergewalk with cached text loads those traces in 0.2–3.4 ms
  (see `results/summary.md`), but the headline comparison replays the whole event graph.
* **Automerge and Yrs text mismatches on synthetic traces.** These are expected: a trace
  records positions as they were interpreted by mergewalk's merge, and the other CRDTs
  order concurrent inserts at the same position differently. diamond-types uses the same
  ordering and matches exactly.
* **Not every trace was run.** The `node_nodecc` and `git-makefile` traces from
  editing-traces were not included.
* **File format.** On sequential traces mergewalk's files are 1.75–3.2x the size of
  diamond-types' files. The format is simpler, with no columnar position encoding. With
  DEFLATE, mergewalk's files are smaller than diamond-types' on all four sequential traces.
* **Measurement noise.** The machine was shared, so absolute times move by up to 2x
  between runs. Use the ratios, not the absolute numbers.

## References

* Joseph Gentle and Martin Kleppmann. *Collaborative Text Editing with Eg-walker: Better,
  Faster, Smaller.* EuroSys 2025. [arXiv:2409.14252](https://arxiv.org/abs/2409.14252)
* Matthew Weidner and Martin Kleppmann. *The Art of the Fugue: Minimizing Interleaving in
  Collaborative Text Editing.* [arXiv:2305.00583](https://arxiv.org/abs/2305.00583)
* Petru Nicolaescu et al. *Near Real-Time Peer-to-Peer Shared Editing on Extensible Data
  Types* (YATA). GROUP 2016.
* [diamond-types](https://github.com/josephg/diamond-types),
  [Automerge](https://github.com/automerge/automerge), [Yrs](https://github.com/y-crdt/y-crdt),
  [editing-traces](https://github.com/josephg/editing-traces).

## License

MIT. See [LICENSE](LICENSE).
