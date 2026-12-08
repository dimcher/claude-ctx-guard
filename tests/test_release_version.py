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
        self.assertEqual(self.run_script("v0.600"), "0.601.0")

    def test_fix_bumps_patch(self):
        self.write("fix: bug\n")
        self.assertEqual(self.run_script("v0.600"), "0.600.1")

    def test_ci_build_refactor_bump_minor(self):
        for subject in ("ci: pipeline", "build: toolchain", "refactor: tidy"):
            self.write(subject + "\n")
            self.assertEqual(self.run_script("v0.600"), "0.601.0", subject)

    def test_feat_bang_bumps_major(self):
        self.write("feat!: break api\n")
        self.assertEqual(self.run_script("v0.600"), "1.000.0")

    def test_breaking_change_footer_bumps_major(self):
        # Regression: BREAKING was a multiline concatenation of two grep
        # counts and made [ "$BREAKING" -gt 0 ] throw 'integer expected'.
        self.write("perf: speed up\n", "BREAKING CHANGE: config format\n")
        self.assertEqual(self.run_script("v0.600"), "1.000.0")

    def test_scoped_bang_bumps_major(self):
        self.write("fix(api)!: new format\n")
        self.assertEqual(self.run_script("v0.600"), "1.000.0")

    def test_bang_on_any_type_bumps_major(self):
        for subject in ("ci!: x", "docs!: x", "chore!: x", "build(deps)!: x"):
            self.write(subject + "\n")
            self.assertEqual(self.run_script("v0.600.12"), "1.000.0", subject)

    # --- legacy tag scaling ---

    def test_legacy_short_minor_scales_on_feat(self):
        self.write("feat: x\n")
        self.assertEqual(self.run_script("v0.6"), "0.600.0")

    def test_legacy_short_minor_scales_on_fix(self):
        self.write("fix: x\n")
        self.assertEqual(self.run_script("v0.4"), "0.400.1")

    def test_three_segment_padded_tag_minor_bumps_as_written(self):
        # Three-segment tags (v0.001) use their minor as-is: v0.001 -> 0.002
        # per the documented zero-padding rule, no legacy scaling.
        self.write("feat: x\n")
        self.assertEqual(self.run_script("v0.001"), "0.002.0")

    def test_two_segment_short_minor_still_scales(self):
        # Two-segment legacy tags (v1.2) scale the minor to thousandths.
        self.write("feat: x\n")
        self.assertEqual(self.run_script("v1.2"), "1.200.0")

    # --- skip rules ---

    def test_test_chore_style_only_skips(self):
        self.write("chore: tidy\ntest: add cases\nstyle: fmt\n")
        self.assertEqual(self.run_script("v0.600"), "skip")

    def test_docs_only_bumps_patch(self):
        self.write("docs: readme\nchore: tidy\n")
        self.assertEqual(self.run_script("v0.600"), "0.600.1")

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
        self.assertEqual(self.run_script("v0.600"), "0.601.0")

    # --- more tag-base edge cases ---

    def test_major_version_tag_feat_bumps_minor(self):
        self.write("feat: x\n")
        self.assertEqual(self.run_script("v1.2"), "1.200.0")

    def test_full_semver_tag_feat_drops_patch_and_pads(self):
        # feat on v1.2.3 -> minor-only bump, patch dropped, padded to 3
        # digits (minor 2 -> 003), same rule as every other tag form.
        self.write("feat: x\n")
        self.assertEqual(self.run_script("v1.2.3"), "1.003.0")

    def test_placeholder_tag_v0_0_0_feat(self):
        # No tags yet: first release from the v0.0.0 placeholder -> 0.001
        # (minor 0 + 1, padded to three digits).
        self.write("feat: first\n")
        self.assertEqual(self.run_script("v0.0.0"), "0.001.0")

    def test_full_semver_tag_fix_bumps_patch(self):
        self.write("fix: x\n")
        self.assertEqual(self.run_script("v1.2.3"), "1.002.4")

    def test_unprefixed_before_docs_prefix_order_independent(self):
        # The fallback must work regardless of subject ordering.
        self.write("docs: readme\nSome un-prefixed title (#11)\n")
        self.assertEqual(self.run_script("v0.600"), "0.600.1")

    # --- patch cap ---

    def test_patch_counts_up_to_nine(self):
        self.write("fix: x\n")
        self.assertEqual(self.run_script("v0.600.8"), "0.600.9")

    def test_patch_after_nine_rolls_to_next_minor(self):
        self.write("fix: x\n")
        self.assertEqual(self.run_script("v0.600.9"), "0.601.0")

    def test_patch_already_over_nine_rolls_to_next_minor(self):
        self.write("fix: x\n")
        self.assertEqual(self.run_script("v0.600.12"), "0.601.0")

    def test_unprefixed_title_on_nine_rolls_to_next_minor(self):
        self.write("Some un-prefixed title (#11)\n")
        self.assertEqual(self.run_script("v0.600.9"), "0.601.0")

    def test_feat_after_patches_resets_patch(self):
        self.write("feat: x\n")
        self.assertEqual(self.run_script("v0.601.4"), "0.602.0")

    # --- wiring guards: workflow must stay bound to the shared script ---

    def test_workflow_calls_shared_script(self):
        with open(os.path.join(REPO, ".github/workflows/auto-release.yml")) as fh:
            wf = fh.read()
        self.assertIn("scripts/next-version.sh", wf)

    def test_workflow_has_no_inline_bump_logic_left(self):
        # The stall shipped as duplicated inline logic; ensure it stays gone.
        with open(os.path.join(REPO, ".github/workflows/auto-release.yml")) as fh:
            wf = fh.read()
        self.assertNotIn("bump_minor()", wf)

    def test_ci_runs_release_version_tests(self):
        with open(os.path.join(REPO, ".github/workflows/test.yml")) as fh:
            ci = fh.read()
        self.assertIn("tests.test_release_version", ci)

    # --- script hygiene ---

    def test_script_passes_bash_n(self):
        proc = subprocess.run(["bash", "-n", SCRIPT], capture_output=True, text=True)
        self.assertEqual(proc.returncode, 0, proc.stderr)


if __name__ == "__main__":
    unittest.main()
