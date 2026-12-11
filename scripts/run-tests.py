#!/usr/bin/env python3
"""Run the test modules one process each: fast set by default, every module with --all."""
import argparse
import subprocess
import sys
import time
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
TESTS = ROOT / "tests"
SLOW_PREFIXES = ("test_rust_parity_", "test_rust_crash", "test_rust_binary_install")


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
    command = [sys.executable, "-m", "unittest", f"tests.{module}"]
    result = subprocess.run(command, cwd=ROOT, capture_output=True, text=True)
    return module, result.returncode, time.monotonic() - start, result.stdout + result.stderr


def run_all_modules(modules, jobs):
    with ThreadPoolExecutor(max_workers=jobs) as pool:
        return list(pool.map(run_module, modules))


def report(results, skipped, elapsed):
    for module, code, seconds, _ in results:
        print(f"{'ok  ' if code == 0 else 'FAIL'} {module} {seconds:.1f}s")
    for module in skipped:
        print(f"skipped {module} (slow; use --all)")
    for module, code, _, output in results:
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
    start = time.monotonic()
    results = run_all_modules(selected, args.jobs)
    report(results, skipped, time.monotonic() - start)
    return 1 if any(code != 0 for _, code, _, _ in results) else 0


if __name__ == "__main__":
    sys.exit(main())
