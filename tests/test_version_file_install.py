"""scripts/version-file.sh writes ~/.claude/scripts/VERSION and removes only the copy it wrote.

The helpers run in bash against a temp HOME, so the real ~/.claude is never touched.
"""

import os
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).parent.parent
HELPERS = ROOT / "scripts/version-file.sh"
LOGGERS = 'info() { echo "INFO $*"; }\nok() { echo "OK $*"; }\nwarn() { echo "WARN $*"; }\n'


@unittest.skipUnless(shutil.which("bash") and shutil.which("git"), "needs bash and git")
class TestVersionFile(unittest.TestCase):
    def setUp(self):
        self.root = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.root, True)
        self.home = self.root / "home"
        self.home.mkdir()
        self.clone = self.root / "clone"
        self.clone.mkdir()
        self.version_file = self.home / ".claude/scripts/VERSION"
        self.manifest = self.home / ".claude/context-guard/installed-version.sha256"

    def helpers(self, call):
        env = {"HOME": str(self.home), "PATH": os.environ["PATH"]}
        script = f'{LOGGERS}source "{HELPERS}"\n{call}\n'
        return subprocess.run(
            ["bash", "-c", script], env=env, capture_output=True, text=True, check=True
        ).stdout

    def tag_clone(self, tag):
        git = ["git", "-C", str(self.clone), "-c", "user.name=t", "-c", "user.email=t@t"]
        subprocess.run(git[:3] + ["init", "-q"], check=True)
        subprocess.run(
            git + ["-c", "commit.gpgsign=false", "commit", "-q", "--allow-empty", "-m", "x"],
            check=True,
        )
        subprocess.run(git + ["tag", tag], check=True)

    def test_writes_the_clone_tag_and_records_it(self):
        self.tag_clone("v2.3.4")
        self.helpers(f'write_version_file "{self.clone}"')
        self.assertEqual(self.version_file.read_text(), "v2.3.4\n")
        self.assertTrue(self.manifest.read_text().strip())

    def test_a_version_file_in_the_clone_wins_over_git(self):
        self.tag_clone("v2.3.4")
        (self.clone / "VERSION").write_text("v7.0.0\nignored\n")
        self.helpers(f'write_version_file "{self.clone}"')
        self.assertEqual(self.version_file.read_text(), "v7.0.0\n")

    def test_rewrites_its_own_file_on_update(self):
        self.tag_clone("v1.0.0")
        self.helpers(f'write_version_file "{self.clone}"')
        subprocess.run(["git", "-C", str(self.clone), "tag", "v1.1.0"], check=True)
        (self.clone / "VERSION").write_text("v1.1.0\n")
        self.helpers(f'write_version_file "{self.clone}"')
        self.assertEqual(self.version_file.read_text(), "v1.1.0\n")

    def test_a_file_that_is_not_ours_is_left_alone(self):
        self.tag_clone("v1.0.0")
        self.version_file.parent.mkdir(parents=True)
        self.version_file.write_text("mine\n")
        out = self.helpers(f'write_version_file "{self.clone}"')
        self.assertIn("WARN", out)
        self.assertEqual(self.version_file.read_text(), "mine\n")
        self.assertFalse(self.manifest.exists())

    def test_a_clone_with_no_name_writes_nothing(self):
        self.helpers(f'write_version_file "{self.clone}"')
        self.assertFalse(self.version_file.exists())

    def test_remove_deletes_only_an_unchanged_file_of_ours(self):
        self.tag_clone("v1.0.0")
        self.helpers(f'write_version_file "{self.clone}"')
        self.helpers("remove_version_file")
        self.assertFalse(self.version_file.exists())
        self.assertFalse(self.manifest.exists())

    def test_remove_keeps_a_file_that_was_edited_after_install(self):
        self.tag_clone("v1.0.0")
        self.helpers(f'write_version_file "{self.clone}"')
        self.version_file.write_text("edited\n")
        out = self.helpers("remove_version_file")
        self.assertIn("WARN", out)
        self.assertEqual(self.version_file.read_text(), "edited\n")

    def test_remove_keeps_a_symlink(self):
        target = self.root / "elsewhere"
        target.write_text("v1\n")
        self.version_file.parent.mkdir(parents=True)
        self.version_file.symlink_to(target)
        self.helpers("remove_version_file")
        self.assertTrue(self.version_file.is_symlink())


if __name__ == "__main__":
    unittest.main()
