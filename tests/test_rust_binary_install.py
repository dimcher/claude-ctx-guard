"""install.sh and update.sh only replace or remove compiled hooks they can prove they installed.

The helper functions are cut out of each script and run in bash against a temp HOME, so the real
~/.claude is never touched.
"""
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).parent.parent
BINARIES = ("context-guard-filter", "context-guard", "bash-budget", "output-budget", "ctxwarn")
LOGGERS = 'info() { echo "INFO $*"; }\nok() { echo "OK $*"; }\nwarn() { echo "WARN $*"; }\n'


def script_block(script, start, end):
    text = (ROOT / script).read_text()
    return text[text.index(start):text.index(end)]


def install_helpers():
    return script_block("install.sh", "RUST_BINARIES=(", "install_rust_filter() {")


def update_helpers():
    return script_block("update.sh", "RUST_BINARIES=(", "OLD_MLX_PLIST=")


class BinaryInstallCase(unittest.TestCase):

    def setUp(self):
        self.root = Path(tempfile.mkdtemp())
        self.home = self.root / "home"
        self.bin_dir = self.home / ".claude/scripts/bin"
        self.state_dir = self.home / ".claude/context-guard"
        self.clone = self.root / "clone"
        self.build_fake_release("new")

    def tearDown(self):
        shutil.rmtree(self.root, ignore_errors=True)

    def build_fake_release(self, version):
        release = self.clone / "target/release"
        release.mkdir(parents=True, exist_ok=True)
        for name in BINARIES:
            (release / name).write_text(f"{name} {version}\n")

    def run_bash(self, helpers, calls):
        prelude = (f'HOME="{self.home}"\nBIN_DIR="$HOME/.claude/scripts/bin"\nSTATE_DIR="$HOME/.claude/context-guard"\n'
                   f'CLONE_DIR="{self.clone}"\n')
        script = "set -euo pipefail\n" + LOGGERS + prelude + helpers + calls
        result = subprocess.run(["bash", "-c", script], capture_output=True, text=True)
        self.assertEqual(result.returncode, 0, result.stderr + result.stdout)
        return result.stdout

    def install(self):
        return self.run_bash(install_helpers(), 'mkdir -p "$BIN_DIR"\nfor b in "${RUST_BINARIES[@]}"; do place_binary "$b"; done\nrecord_binaries\n')

    def uninstall(self):
        return self.run_bash(install_helpers(), "remove_our_binaries\n")

    def update_without_cargo(self):
        return self.run_bash(update_helpers(), "set_aside_stale_binaries\n")

    def update_with_build(self):
        return self.run_bash(update_helpers(), "install_rust_binaries\n")

    def stale_files(self):
        stale = self.bin_dir / ".stale"
        return sorted(p.name.rsplit(".", 1)[0] for p in stale.iterdir()) if stale.is_dir() else []

    def manifest_names(self):
        manifest = self.state_dir / "rust-binaries.sha256"
        return sorted(line.split()[1] for line in manifest.read_text().splitlines()) if manifest.exists() else []

    def test_install_copies_every_binary_and_records_its_checksum(self):
        self.install()
        self.assertEqual(sorted(p.name for p in self.bin_dir.iterdir() if p.is_file()), sorted(BINARIES))
        self.assertEqual(self.manifest_names(), sorted(BINARIES))

    def test_install_moves_a_foreign_file_aside_instead_of_overwriting_it(self):
        self.bin_dir.mkdir(parents=True)
        (self.bin_dir / "ctxwarn").write_text("someone else's tool\n")
        out = self.install()
        self.assertIn("not installed by us", out)
        self.assertEqual(self.stale_files(), ["ctxwarn"])
        self.assertEqual((self.bin_dir / "ctxwarn").read_text(), "ctxwarn new\n")

    def test_reinstall_overwrites_our_own_binaries_without_moving_them(self):
        self.install()
        self.build_fake_release("newer")
        self.install()
        self.assertEqual(self.stale_files(), [])
        self.assertEqual((self.bin_dir / "bash-budget").read_text(), "bash-budget newer\n")

    def test_uninstall_removes_ours_and_keeps_a_changed_file(self):
        self.install()
        (self.bin_dir / "ctxwarn").write_text("edited by the user\n")
        out = self.uninstall()
        self.assertIn("left as is", out)
        self.assertEqual([p.name for p in self.bin_dir.iterdir() if p.is_file()], ["ctxwarn"])
        self.assertEqual(self.manifest_names(), [])

    def test_uninstall_without_a_checksum_list_removes_nothing(self):
        self.bin_dir.mkdir(parents=True)
        (self.bin_dir / "context-guard-filter").write_text("old install\n")
        self.uninstall()
        self.assertTrue((self.bin_dir / "context-guard-filter").exists())

    def test_update_without_cargo_moves_our_binaries_aside_so_python_runs(self):
        self.install()
        out = self.update_without_cargo()
        self.assertIn("moved 5 old binaries", out)
        self.assertEqual([p for p in self.bin_dir.iterdir() if p.is_file()], [])
        self.assertEqual(self.stale_files(), sorted(BINARIES))

    def test_update_without_cargo_leaves_an_unlisted_binary_and_says_so(self):
        self.bin_dir.mkdir(parents=True)
        (self.bin_dir / "context-guard-filter").write_text("old install\n")
        out = self.update_without_cargo()
        self.assertIn("not on our checksum list", out)
        self.assertTrue((self.bin_dir / "context-guard-filter").exists())
        self.assertEqual(self.stale_files(), [])

    def test_update_with_a_build_replaces_ours_and_refreshes_the_list(self):
        self.install()
        self.build_fake_release("newer")
        self.update_with_build()
        self.assertEqual((self.bin_dir / "ctxwarn").read_text(), "ctxwarn newer\n")
        self.assertEqual(self.stale_files(), [])
        self.assertEqual(self.manifest_names(), sorted(BINARIES))

    def test_install_and_update_list_the_same_binaries(self):
        self.assertEqual(install_helpers().splitlines()[0], update_helpers().splitlines()[0])


if __name__ == "__main__":
    unittest.main()
