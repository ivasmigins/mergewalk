"""Turn results/bench.jsonl into figures/*.png and results/summary.md.

Usage: .venv/bin/python scripts/plot.py
bench.jsonl may hold several suite runs. For each (trace, impl) pair, timing
fields are the median across runs of each run's own median; deterministic
fields (sizes, heap bytes) come from the last run.
"""
import json
import pathlib
import statistics

import matplotlib

matplotlib.use("Agg")
import matplotlib.pyplot as plt  # noqa: E402

ROOT = pathlib.Path(__file__).resolve().parent.parent
RES = ROOT / "results"
FIG = ROOT / "figures"
FIG.mkdir(exist_ok=True)

IMPLS = ["egwalker", "diamond-types", "automerge", "yrs"]
LABEL = {"egwalker": "mergewalk (Eg-walker, this repo)", "diamond-types": "diamond-types (Eg-walker, reference impl)",
         "automerge": "Automerge 0.12", "yrs": "Yrs 0.28"}
COLOR = {"egwalker": "#257de0", "diamond-types": "#f47230", "automerge": "#00b894", "yrs": "#f2a600"}
REAL = ["automerge-paper", "seph-blog1", "rustcode", "sveltecomponent", "friendsforever", "clownschool"]
SYNTH = ["synth-2a", "synth-8a", "synth-16a-rare"]
TEXT, MUTED, GRID = "#191919", "#666666", "#e6e6e6"

TIMING = ["merge_ms", "local_ms", "replay_ms", "replay_nofast_ms", "cached_load_ms"]
runs = {}
for line in (RES / "bench.jsonl").read_text().splitlines():
    if line.strip():
        r = json.loads(line)
        if "error" not in r:
            runs.setdefault((r["trace"], r["impl"]), []).append(r)
rows = {}
for key, rs in runs.items():
    r = dict(rs[-1])
    for k in TIMING:
        vals = [x[k] for x in rs if x.get(k) is not None]
        if vals:
            r[k] = statistics.median(vals)
            r[k + "_range"] = (min(vals), max(vals))
    r["suite_runs"] = len(rs)
    rows[key] = r
traces = [t for t in REAL + SYNTH if any((t, i) in rows for i in IMPLS)]


def fmt_ms(v):
    return f"{v:.2f}" if v < 10 else f"{v:.0f}"


def fmt_bytes(b):
    for unit, d in (("GB", 1e9), ("MB", 1e6), ("kB", 1e3)):
        if b >= d:
            return f"{b / d:.1f} {unit}"
    return f"{b} B"


def grouped(ax, names, key, fmt, title, xlabel):
    n = len(IMPLS)
    h = 0.8 / n
    for k, imp in enumerate(IMPLS):
        ys, vs = [], []
        for i, t in enumerate(names):
            r = rows.get((t, imp))
            if r and r.get(key) is not None:
                ys.append(i + (k - (n - 1) / 2) * h)
                vs.append(r[key])
        ax.barh(ys, vs, height=h * 0.85, color=COLOR[imp], label=LABEL[imp], edgecolor="white", linewidth=0.8)
        for y, v in zip(ys, vs):
            ax.text(v * 1.08, y, fmt(v), va="center", fontsize=7, color=MUTED)
    ax.set_xscale("log")
    ax.set_yticks(range(len(names)))
    ax.set_yticklabels(names, color=TEXT)
    ax.invert_yaxis()
    ax.set_title(title, loc="left", fontsize=11, color=TEXT)
    ax.set_xlabel(xlabel, color=MUTED)
    ax.grid(axis="x", color=GRID, linewidth=0.8)
    ax.set_axisbelow(True)
    for s in ("top", "right", "left"):
        ax.spines[s].set_visible(False)
    ax.spines["bottom"].set_color(GRID)
    ax.tick_params(colors=MUTED, length=0)


plt.rcParams.update({"font.size": 9, "font.family": "DejaVu Sans"})

# Figure 1: merge time
fig, ax = plt.subplots(figsize=(9, 0.62 * len(traces) + 1.6), dpi=150)
grouped(ax, traces, "merge_ms", fmt_ms,
        "Time to load a full editing history from its saved file and produce the text (median, ms, log scale)",
        "milliseconds (lower is better). Apple M5 Pro, single thread; mergewalk replays the event graph, no cached text.")
ax.set_xlim(right=ax.get_xlim()[1] * 3)
ax.legend(loc="upper left", bbox_to_anchor=(0, -0.07), ncol=2, frameon=False, fontsize=8)
fig.tight_layout()
fig.savefig(FIG / "merge_time.png", bbox_inches="tight")

# Figure 2: steady-state memory
fig, ax = plt.subplots(figsize=(9, 0.62 * len(traces) + 1.6), dpi=150)
grouped(ax, traces, "steady_heap_bytes", fmt_bytes,
        "Heap held by the loaded document (event graph + text for mergewalk; log scale)",
        "bytes (lower is better)")
ax.set_xlim(right=ax.get_xlim()[1] * 3)
ax.legend(loc="upper left", bbox_to_anchor=(0, -0.07), ncol=2, frameon=False, fontsize=8)
fig.tight_layout()
fig.savefig(FIG / "memory.png", bbox_inches="tight")

# Figure 3: Eg-walker ablation on concurrent traces
abl = [t for t in traces if (t, "egwalker") in rows]
if abl:
    fig, ax = plt.subplots(figsize=(8, 0.55 * len(abl) + 1.6), dpi=150)
    series = [("replay_ms", "full Eg-walker (critical-version fast path)", "#257de0"),
              ("replay_nofast_ms", "CRDT for every event (fast path off)", "#6a4ce2")]
    h = 0.38
    for k, (key, lab, col) in enumerate(series):
        ys = [i + (k - 0.5) * h for i in range(len(abl))]
        vs = [rows[(t, "egwalker")][key] for t in abl]
        ax.barh(ys, vs, height=h * 0.85, color=col, label=lab, edgecolor="white")
        for y, v in zip(ys, vs):
            ax.text(v * 1.08, y, fmt_ms(v), va="center", fontsize=7, color=MUTED)
    ax.set_yticks(range(len(abl)))
    ax.set_yticklabels(abl, color=TEXT)
    ax.invert_yaxis()
    ax.set_xscale("log")
    ax.set_xlim(right=ax.get_xlim()[1] * 2)
    ax.set_title("Ablation: mergewalk replay from the in-memory event graph (median ms, log scale)", loc="left", fontsize=10, color=TEXT)
    ax.set_xlabel("milliseconds (lower is better)", color=MUTED)
    ax.grid(axis="x", color=GRID)
    ax.set_axisbelow(True)
    for s in ("top", "right", "left"):
        ax.spines[s].set_visible(False)
    ax.tick_params(colors=MUTED, length=0)
    ax.legend(loc="upper left", bbox_to_anchor=(0, -0.1), ncol=2, frameon=False, fontsize=8)
    fig.tight_layout()
    fig.savefig(FIG / "ablation.png", bbox_inches="tight")

# Summary tables (markdown)
out = []
out.append(f"Timings: median over {min(r['suite_runs'] for r in rows.values())} suite runs of each run's median; range = min-max of the run medians.")
out.append("")
out.append("| trace | events | impl | load+merge ms | range | file | steady heap | peak heap | peak RSS | text ok |")
out.append("|---|---:|---|---:|---:|---:|---:|---:|---:|:-:|")
for t in traces:
    for imp in IMPLS:
        r = rows.get((t, imp))
        if not r:
            continue
        ok = "yes" if r["text_matches"] else ("len only" if r["text_len_matches"] else "NO")
        lo, hi = r["merge_ms_range"]
        out.append(f"| {t} | {r['events']:,} | {imp} | {fmt_ms(r['merge_ms'])} | {fmt_ms(lo)}-{fmt_ms(hi)} | {fmt_bytes(r['file_bytes'])} | "
                   f"{fmt_bytes(r['steady_heap_bytes'])} | {fmt_bytes(r['peak_heap_bytes'])} | "
                   f"{fmt_bytes(r['load_max_rss_bytes']) if r.get('load_max_rss_bytes') else '-'} | {ok} |")
out.append("")
out.append("| trace | replay ms | replay ms (no fast path) | cached-text load ms | text-only heap | file w/ text | file deflate | slow events | resets |")
out.append("|---|---:|---:|---:|---:|---:|---:|---:|---:|")
for t in traces:
    r = rows.get((t, "egwalker"))
    if not r:
        continue
    out.append(f"| {t} | {fmt_ms(r['replay_ms'])} | {fmt_ms(r['replay_nofast_ms'])} | {r['cached_load_ms']:.3f} | "
               f"{fmt_bytes(r['steady_text_only_bytes'])} | {fmt_bytes(r['file_bytes_with_text'])} | {fmt_bytes(r['file_bytes_deflate'])} | "
               f"{r['walk_slow_events']:,} | {r['walk_resets']} |")
out.append("")
out.append("| trace | impl | local edit ms |")
out.append("|---|---|---:|")
for t in traces:
    for imp in IMPLS:
        r = rows.get((t, imp))
        if r and r.get("local_ms") is not None:
            out.append(f"| {t} | {imp} | {fmt_ms(r['local_ms'])} |")
(RES / "summary.md").write_text("\n".join(out) + "\n")
print("\n".join(out))
