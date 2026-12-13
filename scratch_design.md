## Design

```
 OpLog (persistent)                         Walker (transient, per merge)
 ┌──────────────────────────────┐           ┌────────────────────────────────────────┐
 │ Graph: RLE entries           │  find_    │ topological walk (DFS, branch-following)│
 │   start..end, parents        │ conflict  │  ├─ critical version? → apply op as-is  │
 │ Agents: lv ↔ (name, seq)     │ ────────► │  └─ else: retreat/advance prepare ver.  │
 │ Ops: RLE runs (ins/del,      │           │       → integrate into BTreeSeq (YjsMod)│
 │      fwd/backspace, content) │           │       → transformed pos in effect ver.  │
 └──────────────────────────────┘           └───────────────┬────────────────────────┘
                                                            ▼
                                                 Rope (document text)
```

* **Event graph** (`src/causalgraph.rs`, `src/oplog.rs`). Every keystroke is an event
  with a local version (LV). A run of events where each one's only parent is the previous
  LV is one `GraphEntry`, so the 260k-keystroke `automerge-paper` trace is a single entry.
  Operations are RLE'd separately (typing runs, delete-key runs, backspace runs).
  Queries: `diff` (events only in A / only in B), `contains`, `dominates`, `union`, and
  `find_conflicting`, which finds the most recent version that every event in two
  frontiers either precedes or follows. That is the only region a merge must replay.
* **Merge** (`src/walker.rs`). Events are walked in a depth-first topological order that
  keeps following the current branch, so the prepare version rarely has to jump between
  interleaved concurrent branches (plain LV order made a synthetic 8-agent workload ~27×
  slower). For each run of events the walker diffs the CRDT's *prepare version* against
  the run's parents, retreats and advances the difference (±1 on per-item prepare-state
  counters), applies the run to the CRDT and reads the transformed position in the *effect
  version*. At *critical versions* (every event in the walk is before or after them) the
  CRDT is dropped and events are applied to the text verbatim; when concurrency resumes it
  is rebuilt from a single placeholder run standing for the whole document.
* **Sequence CRDT** (`src/btree_seq.rs`). An arena B-tree whose leaves hold RLE runs of
  items `{id, origin_left, origin_right, prepare_state, ever_deleted}` and whose internal
  nodes cache three counts per child (all items, prepare-visible, effect-visible), plus an
  id→leaf index and parent pointers. Ordering is YjsMod / FugueMax with ties broken by
  (agent name, seq), which matches diamond-types.
* **Oracle** (`src/reference.rs`). A tombstone CRDT that, for every event, recomputes the
  event's full ancestor set from scratch to decide visibility: O(n²), shares no code with
  the walker, obviously correct. `src/naive_seq.rs` is a Vec-based `Seq` used to get the
  algorithm right before the B-tree existed and as a second oracle for it.
* **File format** (`src/encoding.rs`). Varint/zigzag columns: agents, one record per
  RLE run (kind, direction, parent mode, position delta), then all inserted content, and
  optionally the current text so that loading needs no replay. Optional DEFLATE. Corrupted
  input returns an error instead of panicking (tested by truncating and bit-flipping).
* **Sync** (`src/sync.rs`). Per-session: `Hello{version vector}` both ways, then each side
  sends the events the other lacks (as `(agent, seq)`-addressed runs) and merges them with
  Eg-walker. A fault injector drops messages (aborting the session) and enforces timed
  partitions; anti-entropy rounds repeat every few ms.
