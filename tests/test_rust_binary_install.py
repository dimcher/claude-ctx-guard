"""scripts/rust-binaries.sh only replaces or removes compiled hooks it can prove it installed.

The helpers run in bash against a temp HOME, so the real ~/.claude is never touched. cargo is
replaced by a stub that "builds" small shell scripts into the fake clone's target/release.
"""
import re
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).parent.parent
HELPERS = ROOT / "scripts/rust-binaries.sh"
LOGGERS = 'info() { echo "INFO $*"; }\nok() { echo "OK $*"; }\nwarn() { echo "WARN $*"; }\n'


def listed_binaries():
    match = re.search(r"^RUST_BINARIES=\(([^)]*)\)", HELPERS.read_text(), re.M)
    return tuple(match.group(1).split())


BINARIES = listed_binaries()


def fake_binary(name, version, exit_code=0):
    return f"#!/bin/sh\n# {name} {version}\ncat >/dev/null\nexit {exit_code}\n"


class BinaryInstallCase(unittest.TestCase):

    def setUp(self):
        self.root = Path(tempfile.mkdtemp())
        self.home = self.root / "home"
        self.bin_dir = self.home / ".claude/scripts/bin"
        self.state_dir = self.home / ".claude/context-guard"
        self.clone = self.root / "clone"
        self.failing_builds = set()
        self.write_release("new")

    def tearDown(self):
        shutil.rmtree(self.root, ignore_errors=True)

    def write_release(self, version, broken=()):
        release = self.clone / "target/release"
        release.mkdir(parents=True, exist_ok=True)
        for name in BINARIES:
            (release / name).write_text(fake_binary(name, version, 1 if name in broken else 0))

    def build_stub(self, cargo):
        if not cargo:
            return "rust_cargo_available() { return 1; }\n"
        failing = " ".join(sorted(self.failing_builds))
        return (f'rust_cargo_available() {{ return 0; }}\n'
                f'rust_build_binary() {{ case " {failing} " in *" $1 "*) return 1 ;; esac; }}\n')

    def run_helpers(self, calls, cargo=True):
        prelude = f'HOME="{self.home}"\nBIN_DIR="$HOME/.claude/scripts/bin"\nCLONE_DIR="{self.clone}"\n'
        script = ("set -euo pipefail\n" + LOGGERS + prelude + f'source "{HELPERS}"\n'
                  + self.build_stub(cargo) + calls)
        result = subprocess.run(["bash", "-c", script], capture_output=True, text=True)
        self.assertEqual(result.returncode, 0, result.stderr + result.stdout)
        return result.stdout

    def refresh(self, cargo=True):
        return self.run_helpers("rust_refresh_binaries\n", cargo)

    def uninstall(self):
        return self.run_helpers("rust_remove_ours\n")

    def installed(self):
        return sorted(p.name for p in self.bin_dir.iterdir() if p.is_file()) if self.bin_dir.is_dir() else []

    def version_of(self, name):
        return (self.bin_dir / name).read_text().splitlines()[1]

    def stale_files(self):
        stale = self.bin_dir / ".stale"
        return sorted(p.name.split(".", 1)[0] for p in stale.iterdir()) if stale.is_dir() else []

    def manifest_names(self):
        manifest = self.state_dir / "rust-binaries.sha256"
        return sorted(line.split()[1] for line in manifest.read_text().splitlines()) if manifest.exists() else []

    def leftovers(self):
        temp = [p.name for p in self.bin_dir.iterdir() if p.name.startswith(".") and p.name != ".stale"]
        return temp + [p.name for p in self.state_dir.iterdir() if p.name.startswith(".rust-binaries")]

    def test_install_places_every_binary_and_records_its_checksum(self):
        self.refresh()
        self.assertEqual(self.installed(), sorted(BINARIES))
        self.assertEqual(self.manifest_names(), sorted(BINARIES))
        self.assertEqual(self.leftovers(), [])

    def test_install_moves_a_foreign_file_aside_instead_of_overwriting_it(self):
        self.bin_dir.mkdir(parents=True)
        (self.bin_dir / "bash-budget").write_text("someone else's tool\n")
        out = self.refresh()
        self.assertIn("not installed by us", out)
        self.assertEqual(self.stale_files(), ["bash-budget"])
        self.assertEqual(self.version_of("bash-budget"), "# bash-budget new")

    def test_reinstall_replaces_our_own_binaries_without_moving_them(self):
        self.refresh()
        self.write_release("newer")
        self.refresh()
        self.assertEqual(self.stale_files(), [])
        self.assertEqual(self.version_of("bash-budget"), "# bash-budget newer")

    def test_a_binary_that_fails_its_start_up_check_is_not_installed(self):
        self.write_release("new", broken=("output-budget",))
        out = self.refresh()
        self.assertIn("output-budget failed its start-up check", out)
        self.assertNotIn("output-budget", self.installed())
        self.assertNotIn("output-budget", self.manifest_names())
        self.assertEqual(self.leftovers(), [])

    def test_a_broken_rebuild_moves_the_old_copy_aside_so_python_runs(self):
        self.refresh()
        self.write_release("newer", broken=("output-budget",))
        out = self.refresh()
        self.assertIn("could not be refreshed", out)
        self.assertEqual(self.stale_files(), ["output-budget"])
        self.assertNotIn("output-budget", self.manifest_names())

    def test_a_package_that_does_not_build_is_not_taken_from_old_build_output(self):
        self.failing_builds.add("context-guard")
        out = self.refresh()
        self.assertIn("context-guard did not build", out)
        self.assertNotIn("context-guard", self.installed())

    def test_without_cargo_our_binaries_are_moved_aside_and_the_list_is_emptied(self):
        self.refresh()
        self.refresh(cargo=False)
        self.assertEqual(self.installed(), [])
        self.assertEqual(self.stale_files(), sorted(BINARIES))
        self.assertEqual(self.manifest_names(), [])

    def test_without_cargo_an_unlisted_binary_is_moved_aside_too(self):
        self.bin_dir.mkdir(parents=True)
        (self.bin_dir / "context-guard-filter").write_text("old install\n")
        out = self.refresh(cargo=False)
        self.assertIn("would shadow the Python hook", out)
        self.assertEqual(self.stale_files(), ["context-guard-filter"])

    def test_moving_aside_twice_in_one_second_keeps_both_copies(self):
        self.bin_dir.mkdir(parents=True)
        for text in ("first\n", "second\n"):
            (self.bin_dir / "bash-budget").write_text(text)
            self.refresh(cargo=False)
        kept = sorted(p.read_text() for p in (self.bin_dir / ".stale").iterdir())
        self.assertEqual(kept, ["first\n", "second\n"])

    def test_uninstall_removes_ours_and_keeps_a_changed_file(self):
        self.refresh()
        (self.bin_dir / "bash-budget").write_text("edited by the user\n")
        out = self.uninstall()
        self.assertIn("left as is", out)
        self.assertEqual(self.installed(), ["bash-budget"])
        self.assertEqual(self.manifest_names(), [])

    def test_uninstall_without_a_checksum_list_removes_nothing(self):
        self.bin_dir.mkdir(parents=True)
        (self.bin_dir / "context-guard-filter").write_text("old install\n")
        self.uninstall()
        self.assertEqual(self.installed(), ["context-guard-filter"])

    def test_uninstall_ignores_a_list_entry_that_is_not_a_plain_name(self):
        self.refresh()
        outside = self.home / "keep.txt"
        outside.write_text("x\n")
        sha = subprocess.run(["shasum", "-a", "256", str(outside)], capture_output=True, text=True).stdout.split()[0]
        with (self.state_dir / "rust-binaries.sha256").open("a") as manifest:
            manifest.write(f"{sha}  ../../../keep.txt\n")
        self.uninstall()
        self.assertTrue(outside.exists())

    def test_install_and_update_both_use_the_shared_helpers(self):
        for script in ("install.sh", "update.sh"):
            text = (ROOT / script).read_text()
            self.assertIn('"$CLONE_DIR/scripts/rust-binaries.sh"', text, script)
            self.assertNotIn("RUST_BINARIES=(", text, script)


SKIPPING_IDLE_COMPACT = ('#!/bin/sh\ncat >/dev/null\nmkdir -p "$HOME/.claude/context-guard"\n'
                         'echo \'{"ts": 1, "hook": "idle-compact", "result": "skipped", "tokens": 0}\' '
                         '>> "$HOME/.claude/context-guard/log.jsonl"\n')
CLAIMING_IDLE_COMPACT = SKIPPING_IDLE_COMPACT + 'echo {} > "$HOME/.claude/context-guard/idle-compact.json"\n'


class TestIdleCompactSmoke(unittest.TestCase):
    """idle-compact must log a skip for a bare idle payload; exiting 0 alone proves too little."""

    def setUp(self):
        self.root = Path(tempfile.mkdtemp())

    def tearDown(self):
        shutil.rmtree(self.root, ignore_errors=True)

    def passes(self, body):
        candidate = self.root / "idle-compact"
        candidate.write_text(body)
        candidate.chmod(0o755)
        script = f'source "{HELPERS}"\nrust_smoke_test idle-compact "{candidate}"\n'
        return subprocess.run(["bash", "-c", script], capture_output=True).returncode == 0

    def test_a_binary_that_logs_a_skip_passes(self):
        self.assertTrue(self.passes(SKIPPING_IDLE_COMPACT))

    def test_a_binary_that_exits_0_without_logging_fails(self):
        self.assertFalse(self.passes(fake_binary("idle-compact", "new")))

    def test_a_binary_that_claims_the_session_fails(self):
        self.assertFalse(self.passes(CLAIMING_IDLE_COMPACT))


if __name__ == "__main__":
    unittest.main()
