#!/usr/bin/env python3
"""Plot the monitoring experiment CSVs and write a deterministic summary.md.

Only matplotlib is used (no seaborn, no pandas). If matplotlib is unavailable
the script prints an install hint and still succeeds, leaving all CSVs intact.

Usage:
    plot_results.py [--out DIR] [--formats png,pdf] [--no-plots]

Publication style: DejaVu Sans 10-11 pt, light grid, no top/right spines,
colorblind-friendly palette, error bars on bar charts, 300-dpi PNG and vector
PDF for every figure.
"""

from __future__ import annotations

import argparse
import csv
import math
import statistics
import sys
from collections import defaultdict
from pathlib import Path


def read_csv(path: Path) -> list[dict[str, str]]:
    if not path.is_file():
        return []
    with path.open(newline="", encoding="utf-8") as fh:
        return [row for row in csv.DictReader(l for l in fh if not l.startswith("#"))]


def num(value: str | None) -> float | None:
    try:
        return float(value) if value not in (None, "", "SKIPPED") else None
    except (TypeError, ValueError):
        return None


def pctl(values: list[float], p: float) -> float:
    if not values:
        return float("nan")
    ordered = sorted(values)
    if len(ordered) == 1:
        return ordered[0]
    k = (len(ordered) - 1) * p
    lo, hi = math.floor(k), math.ceil(k)
    return ordered[lo] + (ordered[hi] - ordered[lo]) * (k - lo)


def grouped(values: list[dict[str, str]], key: str, field: str) -> dict[str, list[float]]:
    out: dict[str, list[float]] = defaultdict(list)
    for row in values:
        v = num(row.get(field))
        if v is not None:
            out[row.get(key, "?")].append(v)
    return dict(out)


# Set from --formats in main(); every figure is written to all of these.
FORMATS: list[str] = ["png", "pdf"]

# Colorblind-friendly Okabe-Ito palette (blue, orange, green, sky, yellow,
# vermillion, purple) — distinct for both screen and print.
PALETTE = ["#0072B2", "#E69F00", "#009E73", "#56B4E9", "#CC79A7", "#D55E00", "#F0E442"]


def spread(values: list[float]) -> float:
    """Population standard deviation of one bar's repeats (0 for a single run)."""
    return statistics.pstdev(values) if len(values) > 1 else 0.0


def save(fig, path: Path) -> None:
    fig.tight_layout()
    for fmt in FORMATS:
        target = path.with_suffix(f".{fmt}")
        if fmt == "png":
            fig.savefig(target, dpi=300, bbox_inches="tight")
        else:
            fig.savefig(target, bbox_inches="tight")  # vector PDF, no rasterization
    import matplotlib.pyplot as plt

    plt.close(fig)


MODE_ORDER = [
    "obs-off", "metrics-only", "metrics+monitor-no-file",
    "metrics+monitor-file", "default-binary",
]


def ordered_modes(present: set[str]) -> list[str]:
    return [m for m in MODE_ORDER if m in present] + sorted(present - set(MODE_ORDER))


def plot_overhead(rows: list[dict[str, str]], out: Path, plt) -> None:
    if not rows:
        return
    fixtures = sorted({r.get("fixture", "?") for r in rows})
    fig, axes = plt.subplots(len(fixtures), 1, figsize=(9, 4.8 * len(fixtures)), squeeze=False)
    for ax, fixture in zip(axes[:, 0], fixtures):
        sub = [r for r in rows if r.get("fixture", "?") == fixture]
        modes = ordered_modes({r["mode"] for r in sub})
        medians: list[float] = []
        for i, mode in enumerate(modes):
            vals = [v for v in (num(r["elapsed_s"]) for r in sub if r["mode"] == mode) if v is not None]
            if not vals:
                medians.append(0.0)
                continue
            med = statistics.median(vals)
            medians.append(med)
            reference = mode == "default-binary"
            label = f"{mode} (reference, not compared)" if reference else mode
            ax.bar(i, med, width=0.6, yerr=spread(vals), capsize=3,
                   color="0.6" if reference else PALETTE[i % len(PALETTE)],
                   hatch="//" if reference else "", edgecolor="black",
                   alpha=0.85, label=label, zorder=2)
            xs = [i + (j - (len(vals) - 1) / 2) * 0.08 for j in range(len(vals))]
            ax.scatter(xs, vals, s=18, alpha=0.65, zorder=3, color="0.25")
            ax.text(i, med * 1.02, f"n={len(vals)}", ha="center", va="bottom", fontsize=7)
        ax.set_xticks(range(len(modes)), modes, rotation=20, ha="right")
        ax.set_ylabel("wall time (s)")
        ax.set_title(f"A. {fixture}: same-feature-binary observability overhead (median + runs)")
        positive = [m for m in medians if m > 0]
        if positive and max(positive) / min(positive) > 20:
            ax.set_yscale("log")
            ax.set_ylabel("wall time (s, log scale)")
        ax.grid(axis="y", alpha=0.3, which="both")
        ax.legend(fontsize=7, loc="best")
    save(fig, out / "overhead.png")


def plot_fail_open(rows: list[dict[str, str]], out: Path, plt) -> None:
    if not rows:
        return
    groups = grouped(rows, "spec", "elapsed_s")
    specs = sorted(groups)
    fig, ax = plt.subplots(figsize=(8.5, 4.6))
    meds = [statistics.median(groups[s]) for s in specs]
    errs = [spread(groups[s]) for s in specs]
    ns = [len(groups[s]) for s in specs]
    bars = ax.bar(range(len(specs)), meds, yerr=errs, capsize=3, alpha=0.75, zorder=2,
                  color=[PALETTE[i % len(PALETTE)] for i in range(len(specs))])
    for i, (bar, n) in enumerate(zip(bars, ns)):
        ax.text(bar.get_x() + bar.get_width() / 2, bar.get_height(),
                f"n={n}", ha="center", va="bottom", fontsize=7)
    ax.axhline(1.0, color="tab:red", linestyle="--", linewidth=1.2, zorder=3, label="1 s reference")
    ax.set_xticks(range(len(specs)), specs, rotation=25, ha="right")
    ax.set_ylabel("median wall time (s)")
    ax.set_title("B. Fail-open latency per hostile spec (lower is better)")
    for bar, spec in zip(bars, specs):
        codes = sorted({r["exit_code"] for r in rows if r["spec"] == spec})
        ax.text(bar.get_x() + bar.get_width() / 2, bar.get_height(),
                "rc=" + ",".join(codes), ha="center", va="bottom", fontsize=8)
    ax.grid(axis="y", alpha=0.3)
    ax.legend(loc="best")
    save(fig, out / "fail_open_latency.png")


def plot_scrape(rows: list[dict[str, str]], out: Path, plt) -> None:
    if not rows:
        return
    phases = sorted({r["phase"] for r in rows})
    fig, ax = plt.subplots(figsize=(8, 4.6))
    for phase in phases:
        vals = [v for v in (num(r["elapsed_ms"]) for r in rows if r["phase"] == phase) if v is not None]
        if not vals:
            continue
        xs = sorted(vals)
        y = [(i + 1) / len(xs) for i in range(len(xs))]
        ax.plot(xs, y, marker="", linewidth=1.6, label=f"{phase} (n={len(xs)})")
    ax.set_xlabel("GET /metrics latency (ms)")
    ax.set_ylabel("ECDF")
    ax.set_title("C. Scrape latency by phase")
    ax.grid(alpha=0.3)
    ax.legend(loc="best")
    sizes = {r.get("bytes") for r in rows}
    if len(sizes) == 1:
        ax.text(0.98, 0.05, f"body bytes = {next(iter(sizes))} (constant)",
                transform=ax.transAxes, ha="right", fontsize=8)
    save(fig, out / "scrape_latency.png")


def plot_process(rows: list[dict[str, str]], out: Path, plt) -> None:
    if not rows:
        return
    t = [num(r["t_s"]) for r in rows]
    cpu = [num(r["cpu_s"]) for r in rows]
    rss = [num(r["rss_mb"]) for r in rows]
    fig, (ax1, ax2) = plt.subplots(2, 1, figsize=(8, 6), sharex=True)
    ax1.plot(t, cpu, marker="o", markersize=3, color="tab:blue")
    ax1.set_ylabel("CPU seconds")
    ax1.set_title("D. Process series during 5 Hz health/status traffic")
    ax1.grid(alpha=0.3)
    ax2.plot(t, rss, marker="o", markersize=3, color="tab:green")
    ax2.set_xlabel("t (s)")
    ax2.set_ylabel("RSS (MB)")
    ax2.grid(alpha=0.3)
    save(fig, out / "process_series.png")


def plot_drops(rows: list[dict[str, str]], out: Path, plt) -> None:
    active = [r for r in rows
              if num(r.get("events")) is not None and num(r.get("drops")) is not None]
    if not active:
        return
    groups: dict[tuple[str, str], list[tuple[float, float]]] = defaultdict(list)
    for r in active:
        groups[(r.get("mode", "?"), r.get("capacity", "?"))].append(
            (num(r["events"]), num(r["drops"]))  # type: ignore[arg-type]
        )
    fig, ax = plt.subplots(figsize=(9, 5.2))
    for (mode, cap), pts in sorted(
        groups.items(),
        key=lambda kv: (kv[0][0], num(kv[0][1]) or 0),
    ):
        pts.sort()
        live = mode == "live-consumer"
        label = ("live consumer (draining)" if live else "detached non-draining (upper bound)")
        ax.plot([p[0] for p in pts], [p[1] for p in pts], marker="o",
                linestyle="--" if live else "-", label=f"{label}, cap={cap}")
    ax.set_xscale("log")
    ax.set_xlabel("events emitted (log scale)")
    ax.set_ylabel("dropped events")
    ax.set_title("E. Drops vs event flood: detached sink (upper bound) vs live monitor consumer")
    ax.text(0.02, 0.04,
            "detached sink has no consumer thread: drops = producer try_send backpressure only",
            transform=ax.transAxes, fontsize=8, color="tab:red")
    ax.grid(alpha=0.3, which="both")
    ax.legend(fontsize=7, loc="best")
    save(fig, out / "monitor_drops.png")


def plot_warnings(rows: list[dict[str, str]], out: Path, plt) -> None:
    if not rows:
        return
    labels = [f"{r.get('spec', '?')} / {r.get('mode', '?')}" for r in rows]
    vals = [num(r.get("stderr_lines")) or 0 for r in rows]
    fig, ax = plt.subplots(figsize=(9, 4.6))
    ax.bar(range(len(labels)), vals, alpha=0.65)
    ax.set_xticks(range(len(labels)), labels, rotation=35, ha="right")
    ax.set_ylabel("stderr lines")
    ax.set_title("F. Fail-open warning visibility (default vs -v)")
    ax.grid(axis="y", alpha=0.3)
    save(fig, out / "warning_visibility.png")


def plot_spec_variance(rows: list[dict[str, str]], out: Path, plt) -> None:
    active = [r for r in rows if r.get("spec") and num(r.get("setup_ms")) is not None]
    if not active:
        return
    groups: dict[str, dict[str, list[float]]] = defaultdict(lambda: defaultdict(list))
    violations: dict[str, list[float]] = defaultdict(list)
    for r in active:
        for field in ("setup_ms", "feed_ms"):
            v = num(r.get(field))
            if v is not None:
                groups[r["spec"]][field].append(v)
        v = num(r.get("violations"))
        if v is not None:
            violations[r["spec"]].append(v)
    specs = sorted(groups)
    xs = range(len(specs))
    width = 0.36
    fig, ax = plt.subplots(figsize=(11, 5))
    for offset, (field, color, label) in enumerate((
        ("setup_ms", PALETTE[0], "monitor setup"),
        ("feed_ms", PALETTE[2], "event feed + settle"),
    )):
        means = [statistics.mean(groups[s][field]) for s in specs]
        errs = [spread(groups[s][field]) for s in specs]
        bars = ax.bar([x + offset * width - width / 2 for x in xs], means, width,
                      yerr=errs, capsize=3, label=label, color=color, alpha=0.85)
        for bar, s in zip(bars, specs):
            ax.text(bar.get_x() + bar.get_width() / 2, bar.get_height(),
                    f"n={len(groups[s][field])}", ha="center", va="bottom", fontsize=6.5)
    for x, s in enumerate(xs):
        vals = violations[specs[s]]
        if vals:
            ax.text(x, max([statistics.mean(groups[specs[s]][f]) for f in ("setup_ms", "feed_ms")]) * 1.12,
                    f"v={int(statistics.median(vals))}", ha="center", fontsize=7, color="0.25")
    ax.set_xticks(list(xs), specs, rotation=35, ha="right", fontsize=8)
    ax.set_ylabel("milliseconds (mean ± std)")
    ax.set_title("G. Spec setup vs event-feed cost (fixed 10-event sequence; v=median violations)")
    ax.grid(axis="y", alpha=0.3)
    ax.legend(fontsize=8, loc="best")
    save(fig, out / "spec_variance.png")


PLOTS = {
    "overhead_textfile.csv": ("overhead.png", plot_overhead),
    "fail_open_latency.csv": ("fail_open_latency.png", plot_fail_open),
    "scrape_latency.csv": ("scrape_latency.png", plot_scrape),
    "process_series.csv": ("process_series.png", plot_process),
    "monitor_drops.csv": ("monitor_drops.png", plot_drops),
    "fail_open_warning_visibility.csv": ("warning_visibility.png", plot_warnings),
    "spec_variance.csv": ("spec_variance.png", plot_spec_variance),
}


def summary(out: Path, data: dict[str, list[dict[str, str]]]) -> None:
    lines = ["# Monitoring experiment summary", "", "All numbers below are computed from the CSVs in this directory.", ""]
    cmd_log = out / "commands.log"
    if cmd_log.is_file():
        lines += ["## Exact commands", "", "```text", cmd_log.read_text(encoding="utf-8").rstrip(), "```", ""]

    a = data.get("overhead_textfile.csv", [])
    fixture_stats: dict[str, dict[str, float]] = {}
    if a:
        lines += ["## A. Instrumentation overhead (same feature-on binary; one uncounted warm-up per mode)", ""]
        for fixture in sorted({r.get("fixture", "?") for r in a}):
            sub = [r for r in a if r.get("fixture", "?") == fixture]
            lines += [f"### {fixture}", "",
                      "| mode | runs | median (s) | p95 (s) | peak RSS (MB) |",
                      "|---|---:|---:|---:|---:|"]
            medians: dict[str, float] = {}
            for mode in ordered_modes({r["mode"] for r in sub}):
                rows = [r for r in sub if r["mode"] == mode]
                vals = [v for v in (num(r["elapsed_s"]) for r in rows) if v is not None]
                rss = [v for v in (num(r["peak_rss_mb"]) for r in rows) if v is not None]
                if not vals:
                    continue
                medians[mode] = statistics.median(vals)
                rss_txt = f"{statistics.median(rss):.1f}" if rss else "n/a"
                lines.append(f"| {mode} | {len(vals)} | {medians[mode]:.4f} | {pctl(vals, 0.95):.4f} | "
                             f"{rss_txt} |")
            fixture_stats[fixture] = medians
            base = medians.get("obs-off")
            if base and base > 0:
                bits = []
                for label, mode in (("metrics-only", "metrics-only"),
                                    ("metrics+monitor", "metrics+monitor-file")):
                    v = medians.get(mode)
                    if v is not None:
                        bits.append(f"{label}: {1000.0 * (v - base):+.1f} ms "
                                    f"({100.0 * (v - base) / base:+.1f}%)")
                if bits:
                    lines += ["", "**fixed cost vs obs-off = " + "; ".join(bits) + "**"]
            lines += ["", "_`default-binary` is a reference with a different feature set; it is "
                      "not mixed into the instrumentation comparison._", ""]

        def cost_line(name: str) -> str:
            m = fixture_stats[name]
            base = m.get("obs-off")
            if not base or base <= 0:
                return f"`{name}`: no obs-off baseline"
            bits = []
            for label, mode in (("metrics-only", "metrics-only"),
                                ("metrics+monitor", "metrics+monitor-file")):
                v = m.get(mode)
                if v is not None:
                    bits.append(f"{label} {1000.0 * (v - base):+.1f} ms "
                                f"({100.0 * (v - base) / base:+.1f}%)")
            return f"`{name}` (obs-off baseline {base:.4f} s): " + "; ".join(bits)

        ordered = sorted(fixture_stats, key=lambda f: fixture_stats[f].get("obs-off", float("inf")))
        if ordered:
            lines += ["### Fixed per-process cost and relative % by run length", ""]
            lines += [
                "Short-run deltas are dominated by process startup and run-to-run "
                "variance; a negative short-run delta is measurement noise, not a "
                "speedup from enabling instrumentation. Treat the long-run "
                "positive delta as the steady-state fixed cost.", "",
            ]
            if len(ordered) >= 2:
                lines += [
                    f"- **Short run — {cost_line(ordered[0])}** — percentages are "
                    "**startup-dominated**; the registry/monitor setup is a large fraction of a ~20 ms run.",
                    f"- **Long run — {cost_line(ordered[-1])}** — percentage is the "
                    "**steady-state estimate**: the same fixed per-process cost is amortized over a longer run.",
                    "",
                ]
            else:
                lines += [f"- {cost_line(ordered[0])}", ""]
        lines.append("")

    b = data.get("fail_open_latency.csv", [])
    if b:
        lines += ["## B. Fail-open latency and exit codes", "",
                  "| spec | runs | median (s) | p95 (s) | exit codes | aborted |",
                  "|---|---:|---:|---:|---|---:|"]
        for spec in sorted({r["spec"] for r in b}):
            rows = [r for r in b if r["spec"] == spec]
            vals = [v for v in (num(r["elapsed_s"]) for r in rows) if v is not None]
            codes = sorted({r["exit_code"] for r in rows})
            ab = sum(1 for r in rows if r["aborted"] == "1")
            lines.append(f"| {spec} | {len(rows)} | {statistics.median(vals):.4f} | {pctl(vals, 0.95):.4f} | "
                         f"{','.join(codes)} | {ab} |")
        lines.append("")

    c = data.get("scrape_latency.csv", [])
    if c:
        lines += ["## C. Scrape latency", "", "| phase | requests | median (ms) | p95 (ms) | non-200 | body bytes |",
                  "|---|---:|---:|---:|---:|---|"]
        for phase in sorted({r["phase"] for r in c}):
            rows = [r for r in c if r["phase"] == phase]
            vals = [v for v in (num(r["elapsed_ms"]) for r in rows) if v is not None]
            bad = sum(1 for r in rows if r["status"] != "200")
            sizes = {r["bytes"] for r in rows}
            lines.append(f"| {phase} | {len(rows)} | {statistics.median(vals):.2f} | {pctl(vals, 0.95):.2f} | "
                         f"{bad} | {','.join(sorted(sizes))} |")
        lines.append("")

    d = data.get("process_series.csv", [])
    if d:
        cpu = [v for v in (num(r["cpu_s"]) for r in d) if v is not None]
        rss = [v for v in (num(r["rss_mb"]) for r in d) if v is not None]
        statuses = sorted({r["health_status"] for r in d})
        lines += ["## D. Process series", "",
                  f"- samples: {len(d)}; CPU {cpu[0]:.3f} -> {cpu[-1]:.3f} s"
                  f" (delta {cpu[-1] - cpu[0]:.3f})" if cpu else "- no CPU samples",
                  f"- RSS: {min(rss):.1f} -> {max(rss):.1f} MB" if rss else "- no RSS samples",
                  f"- health statuses observed: {', '.join(statuses)}", ""]

    e = data.get("monitor_drops.csv", [])
    if e:
        lines += [
            "## E. Monitor drops",
            "",
            "**`detached-nondraining` is a non-draining sink with no consumer thread: its drops "
            "measure producer `try_send` backpressure only and are an UPPER BOUND, not a live "
            "monitor consumer.** `live-consumer` starts the real monitor thread via the public "
            "`start()` API with a no-trigger spec, so the queue is drained while emitting.",
            "",
            "| mode | capacity | events | drops | drop rate | elapsed (ms) | notes |",
            "|---|---:|---:|---:|---:|---:|---|",
        ]
        for r in e:
            ev, dr = num(r.get("events")), num(r.get("drops"))
            rate = f"{100.0 * dr / ev:.2f}%" if ev and dr is not None else "n/a"
            note = (r.get("notes") or "").replace("|", "\\|")
            lines.append(
                f"| {r.get('mode', '')} | {r.get('capacity', '')} | "
                f"{int(ev) if ev else 0} | {int(dr) if dr is not None else 'n/a'} | "
                f"{rate} | {r.get('elapsed_ms', '') or 'n/a'} | {note} |"
            )
        lines.append("")

    f = data.get("fail_open_warning_visibility.csv", [])
    if f:
        lines += ["## F. Warning visibility", "", "| spec | mode | stderr lines | exit code |",
                  "|---|---|---:|---:|"]
        for r in f:
            lines.append(f"| {r['spec']} | {r['mode']} | {r['stderr_lines']} | {r['exit_code']} |")
        lines.append("")

    g = data.get("spec_variance.csv", [])
    if g:
        lines += ["## G. Spec variance (public start() + emit() seam)", "",
                  "| spec | reps | median setup (ms) | median feed (ms) | median violations | ok |",
                  "|---|---:|---:|---:|---:|---:|"]
        for spec_name in sorted({r.get("spec", "?") for r in g}):
            rows = [r for r in g if r.get("spec", "?") == spec_name]
            setup = [v for v in (num(r.get("setup_ms")) for r in rows) if v is not None]
            feed = [v for v in (num(r.get("feed_ms")) for r in rows) if v is not None]
            viol = [v for v in (num(r.get("violations")) for r in rows) if v is not None]
            if not (setup or feed):
                continue
            lines.append(
                f"| {spec_name} | {len(rows)} | {statistics.median(setup):.1f} | "
                f"{statistics.median(feed):.1f} | "
                f"{int(statistics.median(viol)) if viol else 'n/a'} | "
                f"{','.join(sorted({r.get('ok', '?') for r in rows}))} |"
            )
        lines.append("")

    figure_info = {
        "overhead.png": ("A — per-fixture overhead by observability mode (median, "
                         "std error bars, individual runs, hatched default-binary reference)",
                         "overhead_textfile.csv"),
        "fail_open_latency.png": ("B — hostile-spec fail-open latency with 1 s reference, "
                                  "std error bars and exit-code annotations", "fail_open_latency.csv"),
        "scrape_latency.png": ("C — sequential vs concurrent GET /metrics latency ECDF "
                               "(constant body size annotated)", "scrape_latency.csv"),
        "process_series.png": ("D — process CPU and RSS vs time under 5 Hz health/status traffic",
                               "process_series.csv"),
        "monitor_drops.png": ("E — drops vs event flood; detached non-draining sink (upper bound) "
                              "vs live consumer, log-x labelled", "monitor_drops.csv"),
        "warning_visibility.png": ("F — fail-open stderr line counts at default verbosity vs -v",
                                   "fail_open_warning_visibility.csv"),
        "spec_variance.png": ("G — monitor setup vs fixed-sequence feed cost per valid spec "
                              "(mean ± std, n and median violations annotated)", "spec_variance.csv"),
    }
    lines += [
        "## Figures", "",
        "Every figure is written to **PNG (300 dpi) and vector PDF** (no rasterization) "
        "for publication import. Publication rcParams: DejaVu Sans 10-11 pt, light grid, "
        "top/right spines removed, Okabe-Ito colorblind-friendly palette, `bbox_inches='tight'`, "
        "error bars (population std) and sample-count annotations on bar charts.", "",
        f"- Data generator: `bash tests/monitoring/experiments/run_experiments.sh --reps 3 --duration 10` "
        "(exact per-measurement commands are in `commands.log`).",
        f"- Figure generator: `python3 tests/monitoring/experiments/plot_results.py --out {out} "
        f"--formats {','.join(FORMATS)}`.", "",
        "| figure | shows | CSV |",
        "|---|---|---|",
    ]
    for png, (description, csv_name) in figure_info.items():
        if (out / png).is_file() or csv_name in data:
            lines.append(f"| `{png}` / `.pdf` | {description} | `{csv_name}` |")
    lines.append("")

    lines += ["## Artifacts", ""]
    for csv_name in PLOTS:
        if csv_name in data:
            lines.append(f"- `{csv_name}` ({len(data[csv_name])} rows)")
    for png, _ in PLOTS.values():
        for fmt in FORMATS:
            figure = out / png.replace(".png", f".{fmt}")
            if figure.is_file():
                lines.append(f"- `{figure.name}`")
    lines.append("")
    (out / "summary.md").write_text("\n".join(lines), encoding="utf-8")


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--out", default="target/monitoring-experiments")
    ap.add_argument("--formats", default="png,pdf",
                    help="comma-separated figure formats (default: png,pdf)")
    ap.add_argument("--no-plots", action="store_true", help="write summary.md without figures")
    args = ap.parse_args(argv)
    global FORMATS
    FORMATS = [f.strip().lower() for f in args.formats.split(",") if f.strip()] or ["png"]
    out = Path(args.out)
    out.mkdir(parents=True, exist_ok=True)

    data = {name: read_csv(out / name) for name in PLOTS}
    summary(out, data)

    if args.no_plots:
        print("plot_results.py: --no-plots; CSVs and summary.md written")
        return 0

    try:
        import matplotlib

        matplotlib.use("Agg")
        import matplotlib.pyplot as plt

        # Publication-quality style: readable at print size, print-safe palette,
        # minimal ink. Error bars and n annotations are added by each plot fn.
        plt.rcParams.update({
            "font.family": "sans-serif",
            "font.sans-serif": ["DejaVu Sans"],
            "font.size": 10.5,
            "axes.titlesize": 11.5,
            "axes.labelsize": 10.5,
            "xtick.labelsize": 9,
            "ytick.labelsize": 9,
            "legend.fontsize": 8,
            "axes.grid": True,
            "grid.alpha": 0.25,
            "grid.linewidth": 0.6,
            "axes.spines.top": False,
            "axes.spines.right": False,
            "axes.prop_cycle": plt.cycler(color=PALETTE),
            "savefig.bbox": "tight",
            "pdf.fonttype": 42,  # TrueType embedded, remains vector
            "figure.dpi": 120,
        })
    except ImportError:
        print("plot_results.py: matplotlib is not installed; CSVs and summary.md were written.")
        print("Install it with: python3 -m pip install matplotlib")
        return 0

    made = []
    for csv_name, (png, plot_fn) in PLOTS.items():
        if csv_name in data and data[csv_name]:
            plot_fn(data[csv_name], out, plt)
            if (out / png).is_file():
                made.append(png)
    print(f"plot_results.py: wrote summary.md and {len(made)} figure(s) in "
          f"{'/'.join(FORMATS)}: {', '.join(made)}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
