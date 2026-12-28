#!/usr/bin/env python3
"""Turns results/ into summary.json, chart.svg and the result block of the README.

With --check it writes nothing and fails if any of the three is out of date.
"""
import csv
import json
import math
import sys
from pathlib import Path
from statistics import median

ROOT = Path(__file__).resolve().parent.parent
REALISTIC_MB = 64
FORKS = 8
BEGIN, END = "<!-- results: written by scripts/report.py -->\n", "<!-- end of results -->\n"


def spread(values):
    return {"median": median(values), "min": min(values), "max": max(values)}


def summarise():
    rows = list(csv.DictReader((ROOT / "results/forks.csv").open()))
    meta = json.loads((ROOT / "results/machine.json").read_text())
    rounds = sorted({r["round"] for r in rows})
    summary = {"writes": {}}

    def pick(mode, write, round_=None):
        return [r for r in rows if r["mode"] == mode and int(r["write_mb"]) == write and round_ in (None, r["round"])]

    for write in sorted({int(r["write_mb"]) for r in rows if r["mode"] == "fork"}):
        entry = {}
        for mode in ("fork", "copy"):
            every = pick(mode, write)
            entry[mode] = {
                # The number: all 8 forks of a round, added up.
                "total_ms": spread([sum(int(r["total_ns"]) for r in pick(mode, write, i)) / 1e6 for i in rounds]),
                "write_ms": median(int(r["write_ns"]) for r in every) / 1e6,
                "extra_mb": median(int(r["extra_bytes"]) for r in every) / 2**20,
            }
        entry["speedup"] = entry["copy"]["total_ms"]["median"] / entry["fork"]["total_ms"]["median"]
        summary["writes"][str(write)] = entry

    original = pick("original", REALISTIC_MB)
    summary["original_write_ms"] = {
        name: spread([int(r["write_ns"]) / 1e6 for r in original if r["prepare_ns"] == held])
        for name, held in (("no_fork", "0"), ("fork_held", "1"))
    }
    first = [r for r in pick("fork", REALISTIC_MB) if r["fork"] == "0"]
    summary["first_fork_ms"] = spread([int(r["total_ns"]) / 1e6 for r in first])
    loads = [r["load_1_5_15"][0] for r in meta["rounds"]]
    summary["load_1min"] = {"min": min(loads), "max": max(loads)}
    summary["gain_at_realistic_writes"] = summary["writes"][str(REALISTIC_MB)]["speedup"] > 1
    checks = (ROOT / "results/checks.txt").read_text()
    intact = checks.split("$ forkable-microvm isolate\n")[1].split("$ ")[0]
    summary["no_leak"] = "FAIL" not in intact and "exit 0" in intact
    return summary, meta


def range_(s, digits=0):
    return f"{s['median']:.{digits}f} ms ({s['min']:.{digits}f} to {s['max']:.{digits}f})"


def block(summary, meta):
    n = summary["writes"][str(REALISTIC_MB)]
    ok = summary["gain_at_realistic_writes"] and summary["no_leak"]
    lines = [
        f"**8 forks that each write {REALISTIC_MB} MB are {n['speedup']:.1f} times faster than 8 plain copies.**",
        "",
        f"| 8 copies of a {meta['guest_mb']} MB guest, {REALISTIC_MB} MB written in each | time, median (min to max) | extra physical memory per copy |",
        "|---|---|---|",
        f"| fork | {range_(n['fork']['total_ms'])} | {n['fork']['extra_mb']:.0f} MB |",
        f"| plain copy (baseline) | {range_(n['copy']['total_ms'])} | {n['copy']['extra_mb']:.0f} MB |",
        "",
        f"Failure rule: {'not triggered' if ok else 'TRIGGERED'}.",
        f"Leak seen: {'no' if summary['no_leak'] else 'YES'}.",
        f"Gain at {REALISTIC_MB} MB of writes: {'yes' if summary['gain_at_realistic_writes'] else 'NO'}.",
        "",
        "![Time of one fork against the MB it writes later](results/chart.svg)",
        "",
        "| MB written by each copy | 8 forks, median ms | 8 plain copies, median ms | times faster |",
        "|---|---|---|---|",
    ]
    for write, e in summary["writes"].items():
        lines.append(f"| {write} | {e['fork']['total_ms']['median']:.0f} | {e['copy']['total_ms']['median']:.0f} | {e['speedup']:.1f} |")
    o = summary["original_write_ms"]
    lines += [
        "",
        "The original pays too, and the number above does not include it.",
        f"Writing {REALISTIC_MB} MB takes the original {range_(o['no_fork'], 1)} with no fork,",
        f"and {range_(o['fork_held'], 1)} while a fork holds its memory.",
        f"The first fork of a run is the slow one: {range_(summary['first_fork_ms'])} with {REALISTIC_MB} MB of writes.",
        "",
        f"Measured on an {meta['chip']} with {meta['memory_gb']} GB, macOS {meta['macos']}, on {meta['when_utc']} UTC.",
        f"{len(meta['rounds']) - 1} rounds.",
        f"The Mac was busy with other work: the 1 minute load average was {summary['load_1min']['min']} to {summary['load_1min']['max']}.",
        "Raw rows are in [results/forks.csv](results/forks.csv).",
        "",
        "## Paper and ours",
        "",
        "The paper is picoVMs (arXiv 2612.16603): Linux and KVM on x86, 4 KB pages, a server with 256 GB.",
        "Ours is a tiny guest on a busy laptop with 16 KB pages, so the two columns are not a ranking.",
        "",
        "| item | paper | ours | gap |",
        "|---|---|---|---|",
        f"| fork of a 512 MB environment | 2.5 ms (Table 3) | {summary['writes']['1']['fork']['total_ms']['median'] / FORKS:.1f} ms with 1 MB written, new process included | ours starts a new process for every copy |",
        f"| writing 64 MB after a fork | 99 ms, against 10 ms before (section 5.3) | {o['fork_held']['median']:.1f} ms against {o['no_fork']['median']:.1f} ms for the original, {n['fork']['write_ms']:.1f} ms in the copy | 4 times fewer pages here (16 KB, not 4 KB) |",
        f"| memory of one more fork | 0.78 MB idle (section 5.3) | {summary['writes']['1']['fork']['extra_mb']:.0f} MB with 1 MB written | ours includes a whole host process |",
        "| new random numbers in a copy | reseed by a write to `/dev/urandom` (section 4.3.1) | a generation id and seed in guest memory | ours has no guest kernel |",
        "| exact replay | yes (section 5.4) | not built | |",
    ]
    return BEGIN + "\n".join(lines) + "\n" + END


def chart(summary):
    """Median time of one fork (a round's 8 forks divided by 8), with min and max."""
    width, height, left, right, top, bottom = 720, 420, 62, 20, 56, 52
    sizes = [int(w) for w in summary["writes"]]
    highest = max(e[m]["total_ms"]["max"] / 8 for e in summary["writes"].values() for m in ("fork", "copy"))
    step = next(s for s in (10, 20, 25, 50, 100, 200, 250, 500, 1000) if highest / s <= 7)
    ceiling = math.ceil(highest / step) * step

    def x(mb):
        return left + (width - left - right) * math.log2(mb / sizes[0]) / math.log2(sizes[-1] / sizes[0])

    def y(ms):
        return height - bottom - (height - top - bottom) * ms / ceiling

    svg = [
        f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {width} {height}" width="{width}" height="{height}" font-family="Helvetica, Arial, sans-serif" font-size="13" fill="#222">',
        f'<rect width="{width}" height="{height}" fill="#fff"/>',
        f'<text x="{left}" y="22" font-size="16">Time of one fork of a 512 MB guest, including the writes of the copy</text>',
    ]
    for tick in range(0, ceiling + 1, step):
        svg.append(f'<path d="M{left} {y(tick):.1f}H{width - right}" stroke="#ddd"/><text x="{left - 8}" y="{y(tick) + 4:.1f}" text-anchor="end">{tick}</text>')
    for mb in sizes:
        svg.append(f'<text x="{x(mb):.1f}" y="{height - bottom + 18}" text-anchor="middle">{mb}</text>')
    svg.append(f'<text x="{(width + left) / 2}" y="{height - 12}" text-anchor="middle">MB the copy writes after the fork (log scale)</text>')
    svg.append(f'<text transform="translate(16 {(height - bottom + top) / 2}) rotate(-90)" text-anchor="middle">milliseconds, median (bar: min to max)</text>')
    for i, (mode, colour, name) in enumerate([("copy", "#b45309", "plain copy of all memory"), ("fork", "#1d4ed8", "fork")]):
        points = [(int(w), e[mode]["total_ms"]) for w, e in summary["writes"].items()]
        svg.append(f'<polyline fill="none" stroke="{colour}" stroke-width="2" points="{" ".join(f"{x(w):.1f},{y(s["median"] / 8):.1f}" for w, s in points)}"/>')
        for w, s in points:
            svg.append(f'<path d="M{x(w):.1f} {y(s["min"] / 8):.1f}V{y(s["max"] / 8):.1f}" stroke="{colour}"/><circle cx="{x(w):.1f}" cy="{y(s["median"] / 8):.1f}" r="3.5" fill="{colour}"/>')
        svg.append(f'<rect x="{left + i * 230}" y="34" width="12" height="12" fill="{colour}"/><text x="{left + 18 + i * 230}" y="45">{name}</text>')
    return "\n".join(svg) + "\n</svg>\n"


def main():
    summary, meta = summarise()
    readme = (ROOT / "README.md").read_text()
    head, rest = readme.split(BEGIN)
    wanted = {
        "results/summary.json": json.dumps(summary, indent=1) + "\n",
        "results/chart.svg": chart(summary),
        "README.md": head + block(summary, meta) + rest.split(END)[1],
    }
    if "--check" in sys.argv:
        stale = [name for name, text in wanted.items() if (ROOT / name).read_text() != text]
        if stale:
            raise SystemExit(f"out of date: {', '.join(stale)}. Run scripts/report.py")
        print("README, summary and chart match the result files")
    else:
        for name, text in wanted.items():
            (ROOT / name).write_text(text)


if __name__ == "__main__":
    main()
