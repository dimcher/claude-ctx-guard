"""The helper scripts CI runs: which changes rebuild the macOS binaries, the fuzz issue reporter, the benchmark."""

import contextlib
import importlib.util
import io
import os
import re
import shutil
import subprocess
import sys
import tempfile
import unittest
import unittest.mock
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


def load_run_tests():
    spec = importlib.util.spec_from_file_location("run_tests", SCRIPTS / "run-tests.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def touches(repo, base, head="HEAD", script="touches-compiled.sh"):
    result = subprocess.run(
        [str(SCRIPTS / script), base, head],
        cwd=repo.path,
        capture_output=True,
        text=True,
        check=True,
    )
    return result.stdout.strip()


class TestTouchesCompiled(unittest.TestCase):
    def setUp(self):
        self.repo = Repo(self)
        self.first = self.repo.commit("rust/a.rs", "fn a() {}\n")

    def test_a_docs_change_does_not_rebuild(self):
        self.repo.commit("README.md", "docs\n")
        assert touches(self.repo, self.first) == "compiled=false"

    def test_a_rust_change_rebuilds(self):
        self.repo.commit("rust/a.rs", "fn b() {}\n")
        assert touches(self.repo, self.first) == "compiled=true"

    def test_a_packaging_change_rebuilds(self):
        self.repo.commit("scripts/package-prebuilt.sh", "# v2\n")
        assert touches(self.repo, self.first) == "compiled=true"

    def test_an_unreadable_key_rebuilds(self):
        bare = Repo(self)
        first = bare.commit("README.md", "one\n")
        bare.commit("README.md", "two\n")
        assert touches(bare, first) == "compiled=true"

    def test_an_unknown_base_rebuilds(self):
        for base in ("", "0000000000000000000000000000000000000000", "deadbeef"):
            with self.subTest(base=base):
                assert touches(self.repo, base) == "compiled=true"


class TestTouchesInstaller(unittest.TestCase):
    def setUp(self):
        self.repo = Repo(self)
        self.first = self.repo.commit("README.md", "docs\n")

    def touches(self, base):
        return touches(self.repo, base, script="touches-installer.sh")

    def test_a_docs_change_skips_the_macos_tests(self):
        self.repo.commit("docs/a.md", "more docs\n")
        assert self.touches(self.first) == "installer=false"

    def test_installer_updater_bin_hook_list_and_formula_changes_run_them(self):
        for path in (
            "install.sh",
            "update.sh",
            "bin/ctx-guard",
            "scripts/hooks.list",
            "Formula/claude-ctx-guard.rb",
        ):
            with self.subTest(path=path):
                base = self.repo.git("rev-parse", "HEAD")
                self.repo.commit(path, f"{path} changed\n")
                assert self.touches(base) == "installer=true"

    def test_an_unknown_base_runs_them(self):
        for base in ("", "0000000000000000000000000000000000000000", "deadbeef"):
            with self.subTest(base=base):
                assert self.touches(base) == "installer=true"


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
        self.fuzz_log.write_text(
            "FAIL: test_random_payloads_match (x.TestBashBudgetFuzz) [case 7] (payload='{}')\nOK\n"
        )

    def report(self, open_issue=""):
        env = {
            **os.environ,
            "PATH": f"{self.work}:{os.environ['PATH']}",
            "GH_LOG": str(self.log),
            "GH_OPEN_ISSUE": open_issue,
            "SEED": "123",
            "CASES": "500",
            "RUN_URL": "https://example/run",
        }
        subprocess.run(
            [str(SCRIPTS / "report-fuzz-failure.sh"), str(self.fuzz_log)],
            env=env,
            check=True,
            stdin=subprocess.DEVNULL,
            capture_output=True,
            text=True,
            timeout=30,
        )
        return self.log.read_text()

    def test_a_first_failure_opens_an_issue_with_the_replay_command(self):
        log = self.report()
        assert "issue create --title Nightly fuzz" in log
        assert "CTX_GUARD_FUZZ_SEED=123 CTX_GUARD_FUZZ_CASES=500" in log
        assert "[case 7]" in log
        assert "payload=" not in log

    def test_a_run_that_stopped_before_the_tests_says_so(self):
        self.fuzz_log.unlink()
        assert "No fuzz log" in self.report()

    def test_a_later_failure_comments_on_the_open_issue(self):
        log = self.report(open_issue="17")
        assert "issue comment 17" in log
        assert "issue create" not in log


class TestBenchHooks(unittest.TestCase):
    def test_it_prints_a_row_for_every_hook_even_without_binaries(self):
        empty = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, empty, True)
        result = subprocess.run(
            [
                sys.executable,
                str(SCRIPTS / "bench-hooks.py"),
                "--runs",
                "2",
                "--bin-dir",
                str(empty),
            ],
            capture_output=True,
            text=True,
            check=True,
            timeout=120,
        )
        for hook in (
            "context-guard",
            "bash-budget",
            "output-budget",
            "ctxwarn",
            "context-guard-filter",
        ):
            assert re.search(rf"\| {hook} \| [\d.]+ \| [\d.]+ \| - \|", result.stdout)


class TestRunTests(unittest.TestCase):
    MODULES = [
        "test_budgets",
        "test_rust_parity_fuzz",
        "test_rust_crash",
        "test_rust_binary_install",
        "test_hooks",
    ]

    def setUp(self):
        self.runner = load_run_tests()

    def test_the_default_run_skips_the_slow_modules_and_names_them(self):
        selected, skipped = self.runner.select_modules(self.MODULES, False)
        assert selected == ["test_budgets", "test_hooks"]
        assert skipped == ["test_rust_parity_fuzz", "test_rust_crash", "test_rust_binary_install"]

    def test_all_runs_every_module_and_skips_none(self):
        selected, skipped = self.runner.select_modules(self.MODULES, True)
        assert selected == self.MODULES
        assert skipped == []

    def test_every_test_module_on_disk_is_found(self):
        found = self.runner.all_modules()
        assert "test_ci_scripts" in found
        assert found == sorted(found)

    def test_a_failing_module_gives_a_failing_exit_code(self):
        failing = ("test_x", 1, 0.1, "boom")
        with (
            unittest.mock.patch.object(self.runner, "all_modules", return_value=["test_x"]),
            unittest.mock.patch.object(self.runner, "run_module", return_value=failing),
            contextlib.redirect_stdout(io.StringIO()) as out,
        ):
            code = self.runner.main(["--all"])
        assert code == 1
        assert "boom" in out.getvalue()

    def test_no_modules_found_is_a_failure(self):
        with (
            unittest.mock.patch.object(self.runner, "all_modules", return_value=[]),
            contextlib.redirect_stdout(io.StringIO()),
        ):
            assert self.runner.main([]) == 1

    def test_a_module_that_hangs_times_out(self):
        timeout = subprocess.TimeoutExpired("python", 1)
        with unittest.mock.patch.object(self.runner.subprocess, "run", side_effect=timeout):
            code, output = self.runner.run_child(["python"])
        assert code == self.runner.TIMED_OUT
        assert "timed out" in output

    def test_ctrl_c_stops_the_run(self):
        with (
            unittest.mock.patch.object(self.runner, "all_modules", return_value=["test_x"]),
            unittest.mock.patch.object(self.runner, "run_module", side_effect=KeyboardInterrupt),
            contextlib.redirect_stdout(io.StringIO()),
        ):
            assert self.runner.main(["--all"]) == self.runner.INTERRUPTED

    def test_a_module_whose_tests_were_all_skipped_says_so(self):
        output = "Ran 3 tests in 0.1s\n\nOK (skipped=3)\n"
        assert self.runner.skip_note(output) == " (all tests skipped)"

    def test_some_skipped_tests_are_counted(self):
        output = "Ran 5 tests in 0.1s\n\nOK (skipped=2)\n"
        assert self.runner.skip_note(output) == " (2 skipped)"


if __name__ == "__main__":
    unittest.main()


def shell_functions(script, *names):
    text = (ROOT / script).read_text()
    pattern = r"^ *{}\(\) \{{.*?^ *\}}$"
    return "\n".join(re.search(pattern.format(n), text, re.S | re.M).group(0) for n in names)


CLONE_FUNCTIONS = ("latest_release_tag", "clone_ref", "clone_release")


def environment_without_ref_override():
    """The caller's environment minus CTX_GUARD_REF, so an install run with that override set still tests the default pick."""
    return {key: value for key, value in os.environ.items() if key != "CTX_GUARD_REF"}


class TestCloneLatestRelease(unittest.TestCase):
    def setUp(self):
        self.upstream = Repo(self)
        self.upstream.commit("marker", "v1.9.0\n")
        self.upstream.git("tag", "v1.9.0")
        self.upstream.commit("marker", "v1.10.0\n")
        self.upstream.git("tag", "v1.10.0")
        self.upstream.commit("marker", "v2.0.0-rc1\n")
        self.upstream.git("tag", "v2.0.0-rc1")
        self.upstream.commit("marker", "main\n")
        self.work = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.work, True)

    def clone(self, script, env=None, url=None):
        source = shell_functions(script, *CLONE_FUNCTIONS)
        url = url or f"file://{self.upstream.path}"
        result = subprocess.run(
            ["bash", "-c", f'REPO_URL="{url}"\n{source}\nclone_release "{self.work}/out"'],
            capture_output=True,
            text=True,
            env={**environment_without_ref_override(), **(env or {})},
        )
        marker = self.work / "out" / "marker"
        return result.returncode, marker.read_text().strip() if marker.exists() else ""

    def test_install_clones_the_highest_release_tag_not_main(self):
        assert self.clone("install.sh") == (0, "v1.10.0")

    def test_update_clones_the_highest_release_tag_not_main(self):
        assert self.clone("update.sh") == (0, "v1.10.0")

    def test_the_ref_override_picks_another_tag(self):
        assert self.clone("install.sh", {"CTX_GUARD_REF": "v1.9.0"}) == (0, "v1.9.0")

    def test_the_ref_override_can_pick_a_branch(self):
        branch = self.upstream.git("branch", "--show-current")
        assert self.clone("update.sh", {"CTX_GUARD_REF": branch}) == (0, "main")

    def test_an_unknown_ref_override_fails_instead_of_falling_back(self):
        assert self.clone("install.sh", {"CTX_GUARD_REF": "v9.9.9"})[0] != 0

    def test_without_any_release_tag_the_default_branch_is_cloned(self):
        bare = Repo(self)
        bare.commit("marker", "main\n")
        assert self.clone("install.sh", url=f"file://{bare.path}") == (0, "main")


WORKFLOWS = ROOT / ".github/workflows"


def workflow_text(name):
    return (WORKFLOWS / name).read_text()


class TestWorkflowSafety(unittest.TestCase):
    def test_every_action_is_pinned_to_a_commit_sha(self):
        for workflow in sorted(WORKFLOWS.glob("*.yml")):
            for line in workflow.read_text().splitlines():
                match = re.search(r"uses:\s*(\S+)", line)
                if match and not match.group(1).startswith("./"):
                    assert re.search(r"@[0-9a-f]{40}$", match.group(1)), (workflow.name, line)

    def test_a_pinned_action_keeps_its_version_in_a_trailing_note(self):
        for workflow in sorted(WORKFLOWS.glob("*.yml")):
            for line in workflow.read_text().splitlines():
                if re.search(r"uses:\s*\S+@[0-9a-f]{40}", line):
                    assert re.search(r"@[0-9a-f]{40} # v\d+(\.\d+)*$", line), (workflow.name, line)

    def test_macos_jobs_ask_for_a_fixed_runner_version(self):
        for workflow in sorted(WORKFLOWS.glob("*.yml")):
            assert "macos-latest" not in workflow.read_text(), workflow.name

    def test_the_release_plan_runs_only_on_master(self):
        plan = (
            workflow_text("auto-release.yml").split("  plan:\n", 1)[1].split("\n    runs-on", 1)[0]
        )
        assert "if: github.ref == 'refs/heads/master'" in plan

    def test_an_existing_draft_is_found_before_creating_another(self):
        text = workflow_text("auto-release.yml")
        assert "gh release view" not in text
        assert "releases?per_page=100" in text

    def test_a_reused_draft_is_retargeted_to_this_commit(self):
        assert (
            '--target "$GITHUB_SHA"' in workflow_text("auto-release.yml").split("DRAFT=$(jq", 1)[1]
        )


def found_archives_script():
    """The shell of the attest job's "See which builds produced an archive" step."""
    step = workflow_text("auto-release.yml").split("        id: found\n        run: |\n", 1)[1]
    lines = step.split("\n\n", 1)[0].splitlines()
    return "\n".join(line[10:] for line in lines)


def run_found_archives(archives):
    """Run that step in a folder holding `archives` and return its GITHUB_OUTPUT text."""
    with tempfile.TemporaryDirectory() as temp:
        dist = Path(temp) / "dist"
        dist.mkdir()
        for name in archives:
            (dist / name).write_text("x")
        output = Path(temp) / "output"
        env = {**os.environ, "KEY": "abc", "GITHUB_OUTPUT": str(output)}
        subprocess.run(["bash", "-e", "-c", found_archives_script()], cwd=temp, env=env, check=True)
        return output.read_text()


class TestReleaseUploadsWhatWasBuilt(unittest.TestCase):
    def test_a_missing_tray_zip_still_uploads_the_hook_archives(self):
        output = run_found_archives(["ctx-guard-bin-abc-linux-x86_64.tar.gz"])
        assert "any=true" in output
        assert "dist/ctx-guard-bin-abc-linux-x86_64.tar.gz" in output
        assert "tray-macos.zip" not in output

    def test_every_archive_is_listed_when_all_were_built(self):
        output = run_found_archives(["ctx-guard-bin-abc-macos.tar.gz", "ctx-guard-tray-macos.zip"])
        assert "dist/ctx-guard-bin-abc-macos.tar.gz\ndist/ctx-guard-tray-macos.zip\n" in output

    def test_nothing_built_means_nothing_to_upload(self):
        assert "any=false" in run_found_archives([])

    def test_upload_and_provenance_use_the_found_list(self):
        attest = (
            workflow_text("auto-release.yml").split("  attest:\n", 1)[1].split("\n  publish:", 1)[0]
        )
        assert "subject-path: ${{ steps.found.outputs.files }}" in attest
        assert 'gh release upload "$TAG" "${files[@]}"' in attest


def bin_scripts_installed_by_install_sh():
    match = re.search(r"^BIN_SCRIPTS=\((.*?)\)", (ROOT / "install.sh").read_text(), re.M)
    return match.group(1).split()


class TestInstallerScripts(unittest.TestCase):
    def test_update_refreshes_every_bin_script_install_sh_installs(self):
        loop = re.search(r"^for script in (.*?); do", (ROOT / "update.sh").read_text(), re.M)
        assert sorted(loop.group(1).split()) == sorted(bin_scripts_installed_by_install_sh())

    def run_old_helper_backup(self, script, helper_text):
        home = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, home, True)
        settings = home / "settings.json"
        settings.write_text("{}")
        helper = home / "ctx_guard_settings.py"
        helper.write_text(helper_text)
        functions = shell_functions(
            ROOT / script, "helper_backs_up_settings", "backup_settings_for_old_helper"
        )
        subprocess.run(
            [
                "bash",
                "-c",
                f'{functions}\nSETTINGS_FILE="$1"; HOOKS_DIR="$2"; backup_settings_for_old_helper',
                "_",
                str(settings),
                str(home),
            ],
            check=True,
        )
        return sorted(p.name for p in home.glob("settings.json.bak.*"))

    def test_settings_are_backed_up_when_the_cloned_helper_cannot_back_up(self):
        for script in ("install.sh", "update.sh"):
            assert len(self.run_old_helper_backup(script, "def merge(): pass\n")) == 1, script

    def test_no_shell_backup_when_the_helper_backs_up_itself(self):
        for script in ("install.sh", "update.sh"):
            assert self.run_old_helper_backup(script, "BACKUP_KEEP = 5\n") == [], script

    @unittest.skipUnless(shutil.which("shellcheck"), "shellcheck is not installed")
    def test_shellcheck_reports_no_warnings(self):
        result = subprocess.run(
            [
                "shellcheck",
                "-S",
                "warning",
                "-e",
                "SC1091",
                "install.sh",
                "update.sh",
                "release.sh",
                "bin/claude-roomy",
                "scripts/touches-installer.sh",
            ],
            cwd=ROOT,
            capture_output=True,
            text=True,
        )
        assert result.returncode == 0, result.stdout

    def test_every_rm_rf_on_the_tray_app_guards_against_empty_variables(self):
        text = (ROOT / "install.sh").read_text()
        section = text[
            text.index("# ─── Tray app (macOS only)") : text.index("# ─── Merge settings.json")
        ]
        lines = [line for line in section.splitlines() if "rm -rf" in line]
        assert lines
        for line in lines:
            assert re.search(r'rm -rf -- "\$\{\w+:\?\}"', line), line
