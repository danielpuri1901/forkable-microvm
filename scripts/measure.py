#!/usr/bin/env python3
"""Runs every measurement on this Mac and writes results/. Standard library only."""
import json
import os
import platform
import subprocess
from datetime import datetime, timezone
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
BINARY = str(ROOT / "target/release/forkable-microvm")
GUEST_MB = 512
WRITE_MB = [1, 2, 4, 8, 16, 32, 64, 128, 256]
FORKS = 8
ROUNDS = 7


def out(*args, ok=(0,)):
    done = subprocess.run(args, capture_output=True, text=True)
    if done.returncode not in ok:
        raise SystemExit(f"{args} failed:\n{done.stdout}{done.stderr}")
    return done.stdout.strip()


def load():
    return {"load_1_5_15": [round(x, 2) for x in os.getloadavg()], "swap": out("sysctl", "-n", "vm.swapusage")}


def main():
    out(str(ROOT / "scripts/sign.sh"))
    checks = ""
    for args, code in [(["check"], 0), (["isolate"], 0), (["isolate", "--leak"], 1), (["rng"], 0)]:
        checks += f"$ forkable-microvm {' '.join(args)}\n{out(BINARY, *args, ok=(code,))}\nexit {code}\n\n"
    (ROOT / "results/checks.txt").write_text(checks)

    meta = {
        "when_utc": datetime.now(timezone.utc).strftime("%Y-%m-%d %H:%M"),
        "chip": out("sysctl", "-n", "machdep.cpu.brand_string"),
        "memory_gb": int(out("sysctl", "-n", "hw.memsize")) // 2**30,
        "macos": platform.mac_ver()[0],
        "commit": out("git", "-C", str(ROOT), "rev-parse", "--short", "HEAD"),
        "guest_mb": GUEST_MB,
        "forks": FORKS,
        "rounds": [],
    }
    rows = ["round,mode,guest_mb,write_mb,fork,prepare_ns,total_ns,write_ns,extra_bytes"]
    for round_ in range(ROUNDS):
        meta["rounds"].append(load())
        for write in WRITE_MB:
            # Swap the order every round, so that a change in load hits both.
            for mode in ["fork", "copy"][:: 1 if round_ % 2 == 0 else -1]:
                text = out(BINARY, "bench", mode, str(GUEST_MB), str(write), str(FORKS))
                rows += [f"{round_},{line}" for line in text.splitlines()]
        text = out(BINARY, "bench", "original", str(GUEST_MB), "64", str(FORKS))
        rows += [f"{round_},{line}" for line in text.splitlines()]
        print(f"round {round_ + 1} of {ROUNDS} done", flush=True)
    meta["rounds"].append(load())
    (ROOT / "results/forks.csv").write_text("\n".join(rows) + "\n")
    (ROOT / "results/machine.json").write_text(json.dumps(meta, indent=1) + "\n")
    out("python3", str(ROOT / "scripts/report.py"))
    print(out("python3", str(ROOT / "scripts/report.py"), "--check"))


if __name__ == "__main__":
    main()
