"""The helper scripts CI runs: which changes rebuild the macOS binaries, the fuzz issue reporter, the benchmark."""
import os
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SCRIPTS = ROOT / "scripts"


class Repo:
    def __init__(self, test):
        self.path = Path(tempfile.mkdtemp())
        test.addCleanup(shutil.rmtree, self.path, True)
        self.git("init", "-q")

    def git(self, *args):
        command = ["git", "-C", str(self.path), "-c", "user.name=t", "-c", "user.email=t@t", *args]
        return subprocess.run(command, capture_output=True, text=True, check=True).stdout.strip()

    def commit(self, path, text):
        target = self.path / path
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_text(text)
        self.git("add", "-A")
        self.git("commit", "-qm", path)
        return self.git("rev-parse", "HEAD")


def touches(repo, base, head="HEAD"):
    result = subprocess.run([str(SCRIPTS / "touches-compiled.sh"), base, head], cwd=repo.path,
                            capture_output=True, text=True, check=True)
    return result.stdout.strip()


class TestTouchesCompiled(unittest.TestCase):
    def setUp(self):
        self.repo = Repo(self)
        self.first = self.repo.commit("rust/a.rs", "fn a() {}\n")

    def test_a_docs_change_does_not_rebuild(self):
        self.repo.commit("README.md", "docs\n")
        self.assertEqual(touches(self.repo, self.first), "compiled=false")

    def test_a_rust_change_rebuilds(self):
        self.repo.commit("rust/a.rs", "fn b() {}\n")
        self.assertEqual(touches(self.repo, self.first), "compiled=true")

    def test_a_packaging_change_rebuilds(self):
        self.repo.commit("scripts/package-prebuilt.sh", "# v2\n")
        self.assertEqual(touches(self.repo, self.first), "compiled=true")

    def test_an_unreadable_key_rebuilds(self):
        bare = Repo(self)
        first = bare.commit("README.md", "one\n")
        bare.commit("README.md", "two\n")
        self.assertEqual(touches(bare, first), "compiled=true")

    def test_an_unknown_base_rebuilds(self):
        for base in ("", "0000000000000000000000000000000000000000", "deadbeef"):
            with self.subTest(base=base):
                self.assertEqual(touches(self.repo, base), "compiled=true")


FAKE_GH = """#!/bin/sh
echo "$*" >> "$GH_LOG"
case "$1 $2" in
  "issue list") printf '%s' "$GH_OPEN_ISSUE" ;;
  *) cat >> "$GH_LOG" ;;
esac
"""


class TestReportFuzzFailure(unittest.TestCase):
    def setUp(self):
        self.work = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.work, True)
        (self.work / "gh").write_text(FAKE_GH)
        (self.work / "gh").chmod(0o755)
        self.log = self.work / "gh.log"
        self.fuzz_log = self.work / "fuzz.log"
        self.fuzz_log.write_text("FAIL: test_random_payloads_match (x.TestBashBudgetFuzz) [case 7] (payload='{}')\nOK\n")

    def report(self, open_issue=""):
        env = {**os.environ, "PATH": f"{self.work}:{os.environ['PATH']}", "GH_LOG": str(self.log),
               "GH_OPEN_ISSUE": open_issue, "SEED": "123", "CASES": "500", "RUN_URL": "https://example/run"}
        subprocess.run([str(SCRIPTS / "report-fuzz-failure.sh"), str(self.fuzz_log)], env=env, check=True,
                       stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=30)
        return self.log.read_text()

    def test_a_first_failure_opens_an_issue_with_the_replay_command(self):
        log = self.report()
        self.assertIn("issue create --title Nightly fuzz", log)
        self.assertIn("CTX_GUARD_FUZZ_SEED=123 CTX_GUARD_FUZZ_CASES=500", log)
        self.assertIn("[case 7]", log)
        self.assertNotIn("payload=", log)

    def test_a_run_that_stopped_before_the_tests_says_so(self):
        self.fuzz_log.unlink()
        self.assertIn("No fuzz log", self.report())

    def test_a_later_failure_comments_on_the_open_issue(self):
        log = self.report(open_issue="17")
        self.assertIn("issue comment 17", log)
        self.assertNotIn("issue create", log)


class TestBenchHooks(unittest.TestCase):
    def test_it_prints_a_row_for_every_hook_even_without_binaries(self):
        empty = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, empty, True)
        result = subprocess.run([sys.executable, str(SCRIPTS / "bench-hooks.py"), "--runs", "2", "--bin-dir", str(empty)],
                                capture_output=True, text=True, check=True, timeout=120)
        for hook in ("context-guard", "bash-budget", "output-budget", "ctxwarn", "context-guard-filter"):
            self.assertRegex(result.stdout, rf"\| {hook} \| [\d.]+ \| [\d.]+ \| - \|")


if __name__ == "__main__":
    unittest.main()
