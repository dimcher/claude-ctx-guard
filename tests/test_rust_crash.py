"""A real panic inside each compiled hook: exit 0, nothing on stdout or stderr, a crash_error log line.

Needs binaries built with the test-only feature that panics when CTX_GUARD_FORCE_PANIC names the hook:
  cargo build --locked --features ctx-guard-common/crash-test --target-dir <dir>
and CTX_GUARD_CRASH_BIN_DIR=<dir>/debug. Without it the tests are skipped.
"""
import json
import os
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
CRASH_BIN_DIR = Path(os.environ.get("CTX_GUARD_CRASH_BIN_DIR", "/nonexistent"))
RELEASE_BIN_DIR = ROOT / "target" / "release"
HOOKS = ("context-guard", "bash-budget", "output-budget", "ctxwarn", "idle-compact")
FILTER = "context-guard-filter"


def fresh_home(test):
    home = Path(tempfile.mkdtemp())
    test.addCleanup(shutil.rmtree, home, True)
    return home


def run(binary, home, args=(), stream=b"{}"):
    env = {"PATH": os.environ["PATH"], "HOME": str(home), "CTX_GUARD_FORCE_PANIC": binary.name}
    return subprocess.run([str(binary), *args], input=stream, env=env, capture_output=True, timeout=60)


def crash_lines(home):
    log = home / ".claude" / "context-guard" / "log.jsonl"
    rows = [json.loads(line) for line in log.read_text().splitlines()] if log.exists() else []
    return [row for row in rows if row.get("event") == "crash_error"]


@unittest.skipUnless(CRASH_BIN_DIR.is_dir(), "set CTX_GUARD_CRASH_BIN_DIR to a crash-test build")
class TestForcedPanic(unittest.TestCase):
    def test_each_hook_exits_0_silently_and_logs_the_crash(self):
        for hook in HOOKS:
            with self.subTest(hook=hook):
                home = fresh_home(self)
                result = run(CRASH_BIN_DIR / hook, home)
                self.assertEqual((result.returncode, result.stdout, result.stderr), (0, b"", b""))
                [line] = crash_lines(home)
                self.assertEqual((line["hook"], line["result"]), (hook, "error"))
                self.assertIn("forced panic", line["error"])

    def test_the_filter_keeps_all_output_in_the_spill_file_and_writes_its_marker(self):
        home = fresh_home(self)
        spill, marker = home / "spill.txt", home / "spill.txt.done"
        stream = b"line\n" * 5000
        result = run(CRASH_BIN_DIR / FILTER, home, [str(spill), str(marker)], stream)
        self.assertEqual(result.returncode, 0)
        self.assertIn(str(spill).encode(), result.stdout)
        self.assertEqual(spill.read_bytes(), stream)
        self.assertTrue(marker.exists())
        self.assertEqual(len(crash_lines(home)), 1)


@unittest.skipUnless((RELEASE_BIN_DIR / "bash-budget").exists(), "needs cargo build --release")
class TestReleaseBuildIgnoresTheSwitch(unittest.TestCase):
    def test_a_release_hook_does_not_panic_on_the_test_variable(self):
        for hook in HOOKS:
            with self.subTest(hook=hook):
                home = fresh_home(self)
                result = run(RELEASE_BIN_DIR / hook, home)
                self.assertEqual((result.returncode, crash_lines(home)), (0, []))


if __name__ == "__main__":
    unittest.main()
