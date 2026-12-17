#!/usr/bin/env python3
"""Run the test modules one process each: fast set by default, every module with --all."""

import argparse
import os
import re
import subprocess
import sys
import time
from concurrent.futures import ThreadPoolExecutor, as_completed
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
TESTS = ROOT / "tests"
SLOW_PREFIXES = ("test_rust_parity_", "test_rust_crash", "test_rust_binary_install")
MODULE_TIMEOUT_SECONDS = 1800
TIMED_OUT = 124
INTERRUPTED = 130
SKIPPED_COUNT = re.compile(r"^OK \(skipped=(\d+)\)$", re.MULTILINE)
RAN_COUNT = re.compile(r"^Ran (\d+) tests?", re.MULTILINE)


def all_modules(tests_dir=TESTS):
    return sorted(path.stem for path in Path(tests_dir).glob("test_*.py"))


def is_slow(module):
    return module.startswith(SLOW_PREFIXES)


def select_modules(modules, run_all):
    if run_all:
        return list(modules), []
    fast = [m for m in modules if not is_slow(m)]
    return fast, [m for m in modules if is_slow(m)]


def run_module(module):
    start = time.monotonic()
    code, output = run_child([sys.executable, "-m", "unittest", f"tests.{module}"])
    return module, code, time.monotonic() - start, output


def child_env():
    """Some modules import helpers that sit next to them (rust_parity), so tests/ is on the path."""
    paths = [str(TESTS)] + [p for p in os.environ.get("PYTHONPATH", "").split(os.pathsep) if p]
    return {**os.environ, "PYTHONPATH": os.pathsep.join(paths)}


def run_child(command):
    try:
        result = subprocess.run(
            command,
            cwd=ROOT,
            capture_output=True,
            text=True,
            timeout=MODULE_TIMEOUT_SECONDS,
            env=child_env(),
        )
    except subprocess.TimeoutExpired:
        return TIMED_OUT, f"timed out after {MODULE_TIMEOUT_SECONDS}s"
    return result.returncode, result.stdout + result.stderr


def run_all_modules(modules, jobs):
    """Prints each module as it finishes, so a long --all run shows progress."""
    pool = ThreadPoolExecutor(max_workers=jobs)
    futures = [pool.submit(run_module, m) for m in modules]
    try:
        return [print_row(future.result()) for future in as_completed(futures)]
    finally:
        cancel_waiting(futures)
        pool.shutdown(wait=True)


def cancel_waiting(futures):
    """Cancels modules that have not started; shutdown's cancel_futures needs Python 3.9."""
    for future in futures:
        future.cancel()


def print_row(result):
    module, code, seconds, output = result
    print(
        f"{'ok  ' if code == 0 else 'FAIL'} {module} {seconds:.1f}s{skip_note(output)}", flush=True
    )
    return result


def skip_note(output):
    """Flags a module that passed only because its tests were skipped."""
    skipped, ran = SKIPPED_COUNT.search(output), RAN_COUNT.search(output)
    if not skipped:
        return ""
    if ran and ran.group(1) == skipped.group(1):
        return " (all tests skipped)"
    return f" ({skipped.group(1)} skipped)"


def report(results, skipped, elapsed):
    for module in skipped:
        print(f"skipped {module} (slow; use --all)")
    for module, code, _, output in sorted(results):
        if code != 0:
            print(f"\n===== {module} =====\n{output}")
    print(f"\n{len(results)} modules in {elapsed:.1f}s")


def parse_args(argv):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--all", action="store_true", help="run every module, in parallel")
    parser.add_argument("--jobs", type=int, default=4, help="parallel processes (default 4)")
    return parser.parse_args(argv)


def main(argv=None):
    args = parse_args(argv)
    selected, skipped = select_modules(all_modules(), args.all)
    if not selected:
        print(f"no test modules found in {TESTS}")
        return 1
    start = time.monotonic()
    try:
        results = run_all_modules(selected, args.jobs)
    except KeyboardInterrupt:
        print("\ninterrupted")
        return INTERRUPTED
    report(results, skipped, time.monotonic() - start)
    return 1 if any(code != 0 for _, code, _, _ in results) else 0


if __name__ == "__main__":
    sys.exit(main())
