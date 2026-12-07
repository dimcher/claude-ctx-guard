"""Tests for scripts/next-version.sh — the release version computation.

This is the logic that stalled releases silently at v0.600 (un-prefixed
squash titles) and carried a latent BREAKING 'integer expected' bug.
Every case here is a regression test for one of those failure modes
or a documented bump rule.
"""
import os
import subprocess
import tempfile
import unittest

REPO = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
SCRIPT = os.path.join(REPO, "scripts", "next-version.sh")


class NextVersionTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.mkdtemp()
        self.subjects = os.path.join(self.tmp, "subjects.txt")
        self.footers = os.path.join(self.tmp, "footers.txt")

    def run_script(self, last_tag):
        with open(self.subjects) as s, open(self.footers) as f:
            proc = subprocess.run(
                ["bash", SCRIPT, last_tag, self.subjects, self.footers],
                capture_output=True, text=True,
            )
        self.assertEqual(proc.returncode, 0, proc.stderr)
        return proc.stdout.strip()

    def write(self, subjects="", footers=""):
        with open(self.subjects, "w") as f:
            f.write(subjects)
        with open(self.footers, "w") as f:
            f.write(footers)

    # --- bump rules ---

    def test_feat_bumps_padded_minor(self):
        self.write("feat: new thing\n")
        self.assertEqual(self.run_script("v0.600"), "0.601")

    def test_fix_bumps_patch(self):
        self.write("fix: bug\n")
        self.assertEqual(self.run_script("v0.600"), "0.600.1")

    def test_ci_build_refactor_bump_minor(self):
        for subject in ("ci: pipeline", "build: toolchain", "refactor: tidy"):
            self.write(subject + "\n")
            self.assertEqual(self.run_script("v0.600"), "0.601", subject)

    def test_feat_bang_bumps_major(self):
        self.write("feat!: break api\n")
        self.assertEqual(self.run_script("v0.600"), "1.0.0")

    def test_breaking_change_footer_bumps_major(self):
        # Regression: BREAKING was a multiline concatenation of two grep
        # counts and made [ "$BREAKING" -gt 0 ] throw 'integer expected'.
        self.write("perf: speed up\n", "BREAKING CHANGE: config format\n")
        self.assertEqual(self.run_script("v0.600"), "1.0.0")

    def test_scoped_bang_bumps_major(self):
        self.write("fix(api)!: new format\n")
        self.assertEqual(self.run_script("v0.600"), "1.0.0")

    # --- legacy tag scaling ---

    def test_legacy_short_minor_scales_on_feat(self):
        self.write("feat: x\n")
        self.assertEqual(self.run_script("v0.6"), "0.600")

    def test_legacy_short_minor_scales_on_fix(self):
        self.write("fix: x\n")
        self.assertEqual(self.run_script("v0.4"), "0.400.1")

    def test_padded_minor_below_100_pads_to_three_digits(self):
        self.write("feat: x\n")
        self.assertEqual(self.run_script("v0.001"), "0.100")

    # --- skip rules ---

    def test_docs_chore_only_skips(self):
        self.write("docs: readme\nchore: tidy\ntest: add cases\nstyle: fmt\n")
        self.assertEqual(self.run_script("v0.600"), "skip")

    def test_empty_range_skips(self):
        # Regression: empty subjects made grep -Evq match the empty line
        # and produced a spurious bump.
        self.write("")
        self.assertEqual(self.run_script("v0.600"), "skip")

    def test_merge_only_skips(self):
        self.write("Merge pull request #1 from dimcher/x\n")
        self.assertEqual(self.run_script("v0.600"), "skip")

    # --- the v0.600 stall regression ---

    def test_unprefixed_squash_titles_get_patch_bump(self):
        # The actual history that stalled releases: squash-merged PR
        # titles with no conventional prefix.
        self.write(
            "Optional compiled context-guard-filter (Rust fast path) (#10)\n"
            "Close the calibration loop: calibrated threshold tier, outcome capture, auto-calibration (#9)\n"
            "Wire calibrated thresholds into config resolution as per-project tier (#8)\n"
        )
        self.assertEqual(self.run_script("v0.600"), "0.600.1")

    def test_unprefixed_mixed_with_conventional_uses_best_bump(self):
        # A real feat among un-prefixed titles must still win the minor bump.
        self.write("feat: thing\nSome un-prefixed title (#11)\n")
        self.assertEqual(self.run_script("v0.600"), "0.601")

    # --- script hygiene ---

    def test_script_passes_bash_n(self):
        proc = subprocess.run(["bash", "-n", SCRIPT], capture_output=True, text=True)
        self.assertEqual(proc.returncode, 0, proc.stderr)


if __name__ == "__main__":
    unittest.main()
