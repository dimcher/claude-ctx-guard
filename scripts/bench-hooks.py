#!/usr/bin/env python3
"""Times each hook as Python and as the compiled binary on the same input, and prints a Markdown table.

Usage: bench-hooks.py [--runs N] [--bin-dir DIR] [--summary FILE]

Each run starts a fresh process the way settings.json does, so the time includes interpreter start.
It only reports; it never fails because one side is slow.
"""

import argparse
import json
import os
import shutil
import statistics
import subprocess
import sys
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
HOOKS_DIR = ROOT / "hooks"
sys.path.insert(0, str(HOOKS_DIR))

from ctx_guard_settings import FAST_START_SCRIPTS  # noqa: E402


def transcript(home):
    path = home / "transcript.jsonl"
    usage = {
        "input_tokens": 1000,
        "cache_read_input_tokens": 50000,
        "cache_creation_input_tokens": 2000,
    }
    path.write_text(json.dumps({"type": "assistant", "message": {"usage": usage}}) + "\n")
    return path


def cases(home):
    """(hook, argv after the command, stdin bytes) for each hook worth timing."""
    small = "".join(f"{index} line of output\n" for index in range(50))
    spill = home / "spill.txt"
    return [
        (
            "context-guard",
            [],
            {"hook_event_name": "PreToolUse", "tool_name": "Bash", "tool_input": {"command": "ls"}},
        ),
        (
            "bash-budget",
            [],
            {"tool_name": "Bash", "tool_response": {"stdout": small, "stderr": ""}},
        ),
        ("output-budget", [], {"tool_name": "mcp__x__fetch", "tool_response": small}),
        (
            "ctxwarn",
            [],
            {"hook_event_name": "UserPromptSubmit", "transcript_path": str(transcript(home))},
        ),
        (
            "recall",
            [],
            {
                "session_id": "bench",
                "transcript_path": str(transcript(home)),
                "prompt": "what did we decide",
            },
        ),
        ("context-guard-filter", [str(spill), str(spill) + ".done"], "x" * 100 + "\n" * 1000),
    ]


def as_bytes(stdin):
    return (stdin if isinstance(stdin, str) else json.dumps(stdin)).encode()


def python_command(hook):
    flags = ["-S"] if hook in FAST_START_SCRIPTS else []
    return [sys.executable, *flags, str(HOOKS_DIR / hook)]


def time_runs(command, stdin, home, runs):
    env = {"HOME": str(home), "PATH": os.environ.get("PATH", "/usr/bin:/bin")}
    times = []
    for _ in range(runs):
        start = time.perf_counter()
        subprocess.run(command, input=stdin, capture_output=True, env=env, timeout=60)
        times.append((time.perf_counter() - start) * 1000)
    return times


def summary(times):
    ordered = sorted(times)
    return statistics.median(ordered), ordered[int(len(ordered) * 0.9) - 1]


def row(hook, python_times, rust_times):
    py_median, py_p90 = summary(python_times)
    if not rust_times:
        return f"| {hook} | {py_median:.1f} | {py_p90:.1f} | - | - | - |"
    rs_median, rs_p90 = summary(rust_times)
    return f"| {hook} | {py_median:.1f} | {py_p90:.1f} | {rs_median:.1f} | {rs_p90:.1f} | {py_median / rs_median:.0f}x |"


def bench(bin_dir, runs):
    home = Path(tempfile.mkdtemp())
    try:
        lines = [
            "| Hook | Python median ms | Python p90 ms | Rust median ms | Rust p90 ms | Faster |",
            "|---|---|---|---|---|---|",
        ]
        for hook, args, stdin in cases(home):
            data = as_bytes(stdin)
            python_times = time_runs([*python_command(hook), *args], data, home, runs)
            binary = bin_dir / hook
            rust_times = (
                time_runs([str(binary), *args], data, home, runs) if binary.exists() else []
            )
            lines.append(row(hook, python_times, rust_times))
        return "\n".join(lines)
    finally:
        shutil.rmtree(home, True)


def parse_args():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--runs", type=int, default=30)
    parser.add_argument("--bin-dir", type=Path, default=ROOT / "target" / "release")
    parser.add_argument("--summary", type=Path, help="also append the table to this file")
    return parser.parse_args()


def main():
    args = parse_args()
    table = bench(args.bin_dir, args.runs)
    heading = f"### Hook start-up time, {args.runs} runs each, Python {sys.version.split()[0]}\n\n"
    print(heading + table)
    if args.summary:
        with open(args.summary, "a") as handle:
            handle.write(heading + table + "\n")


if __name__ == "__main__":
    main()
