"""Tests for scripts/next-version.sh — the release version computation.

This is the logic that stalled releases silently at v0.600 (un-prefixed
squash titles) and carried a latent BREAKING 'integer expected' bug.
Every case here is a regression test for one of those failure modes
or a documented bump rule.
"""

import hashlib
import os
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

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
            capture_output=True,
            text=True,
        )
        assert proc.returncode == 0, proc.stderr
        return proc.stdout.strip()

    def write(self, subjects="", footers=""):
        with open(self.subjects, "w") as f:
            f.write(subjects)
        with open(self.footers, "w") as f:
            f.write(footers)

    # --- bump rules ---

    def test_feat_bumps_padded_minor(self):
        self.write("feat: new thing\n")
        assert self.run_script("v0.600") == "0.601.0"

    def test_fix_bumps_patch(self):
        self.write("fix: bug\n")
        assert self.run_script("v0.600") == "0.600.1"

    def test_build_refactor_bump_minor(self):
        for subject in ("build: toolchain", "refactor: tidy"):
            self.write(subject + "\n")
            assert self.run_script("v0.600") == "0.601.0", subject

    def test_feat_bang_bumps_major(self):
        self.write("feat!: break api\n")
        assert self.run_script("v0.600") == "1.000.0"

    def test_breaking_change_footer_bumps_major(self):
        # Regression: BREAKING was a multiline concatenation of two grep
        # counts and made [ "$BREAKING" -gt 0 ] throw 'integer expected'.
        self.write("perf: speed up\n", "BREAKING CHANGE: config format\n")
        assert self.run_script("v0.600") == "1.000.0"

    def test_scoped_bang_bumps_major(self):
        self.write("fix(api)!: new format\n")
        assert self.run_script("v0.600") == "1.000.0"

    def test_bang_on_any_type_bumps_major(self):
        for subject in ("ci!: x", "docs!: x", "chore!: x", "build(deps)!: x"):
            self.write(subject + "\n")
            assert self.run_script("v0.600.12") == "1.000.0", subject

    # --- legacy tag scaling ---

    def test_legacy_short_minor_scales_on_feat(self):
        self.write("feat: x\n")
        assert self.run_script("v0.6") == "0.600.0"

    def test_legacy_short_minor_scales_on_fix(self):
        self.write("fix: x\n")
        assert self.run_script("v0.4") == "0.400.1"

    def test_three_segment_padded_tag_minor_bumps_as_written(self):
        # Three-segment tags (v0.001) use their minor as-is: v0.001 -> 0.002
        # per the documented zero-padding rule, no legacy scaling.
        self.write("feat: x\n")
        assert self.run_script("v0.001") == "0.002.0"

    def test_two_segment_short_minor_still_scales(self):
        # Two-segment legacy tags (v1.2) scale the minor to thousandths.
        self.write("feat: x\n")
        assert self.run_script("v1.2") == "1.200.0"

    # --- skip rules ---

    def test_test_chore_style_only_skips(self):
        self.write("chore: tidy\ntest: add cases\nstyle: fmt\n")
        assert self.run_script("v0.600") == "skip"

    def test_docs_and_ci_only_skip(self):
        for subject in ("docs: readme", "ci: pipeline", "docs(readme): typo", "ci(release): pin"):
            self.write(subject + "\n")
            assert self.run_script("v0.600") == "skip", subject

    def test_docs_with_a_fix_still_bumps_patch(self):
        self.write("docs: readme\nfix: bug\n")
        assert self.run_script("v0.600") == "0.600.1"

    def test_docs_with_a_feat_still_bumps_minor(self):
        self.write("ci: pipeline\nfeat: thing\n")
        assert self.run_script("v0.600") == "0.601.0"

    def test_empty_range_skips(self):
        # Regression: empty subjects made grep -Evq match the empty line
        # and produced a spurious bump.
        self.write("")
        assert self.run_script("v0.600") == "skip"

    def test_merge_only_skips(self):
        self.write("Merge pull request #1 from dimcher/x\n")
        assert self.run_script("v0.600") == "skip"

    # --- the v0.600 stall regression ---

    def test_unprefixed_squash_titles_get_patch_bump(self):
        # The actual history that stalled releases: squash-merged PR
        # titles with no conventional prefix.
        self.write(
            "Optional compiled context-guard-filter (Rust fast path) (#10)\n"
            "Close the calibration loop: calibrated threshold tier, outcome capture, auto-calibration (#9)\n"
            "Wire calibrated thresholds into config resolution as per-project tier (#8)\n"
        )
        assert self.run_script("v0.600") == "0.600.1"

    def test_unprefixed_mixed_with_conventional_uses_best_bump(self):
        # A real feat among un-prefixed titles must still win the minor bump.
        self.write("feat: thing\nSome un-prefixed title (#11)\n")
        assert self.run_script("v0.600") == "0.601.0"

    # --- more tag-base edge cases ---

    def test_major_version_tag_feat_bumps_minor(self):
        self.write("feat: x\n")
        assert self.run_script("v1.2") == "1.200.0"

    def test_full_semver_tag_feat_drops_patch_and_pads(self):
        # feat on v1.2.3 -> minor-only bump, patch dropped, padded to 3
        # digits (minor 2 -> 003), same rule as every other tag form.
        self.write("feat: x\n")
        assert self.run_script("v1.2.3") == "1.003.0"

    def test_placeholder_tag_v0_0_0_feat(self):
        # No tags yet: first release from the v0.0.0 placeholder -> 0.001
        # (minor 0 + 1, padded to three digits).
        self.write("feat: first\n")
        assert self.run_script("v0.0.0") == "0.001.0"

    def test_full_semver_tag_fix_bumps_patch(self):
        self.write("fix: x\n")
        assert self.run_script("v1.2.3") == "1.002.4"

    def test_unprefixed_before_docs_prefix_order_independent(self):
        self.write("docs: readme\nSome un-prefixed title (#11)\n")
        assert self.run_script("v0.600") == "0.600.1"

    # --- patch cap ---

    def test_patch_counts_up_to_nine(self):
        self.write("fix: x\n")
        assert self.run_script("v0.600.8") == "0.600.9"

    def test_patch_after_nine_rolls_to_next_minor(self):
        self.write("fix: x\n")
        assert self.run_script("v0.600.9") == "0.601.0"

    def test_patch_already_over_nine_rolls_to_next_minor(self):
        self.write("fix: x\n")
        assert self.run_script("v0.600.12") == "0.601.0"

    def test_unprefixed_title_on_nine_rolls_to_next_minor(self):
        self.write("Some un-prefixed title (#11)\n")
        assert self.run_script("v0.600.9") == "0.601.0"

    def test_feat_after_patches_resets_patch(self):
        self.write("feat: x\n")
        assert self.run_script("v0.601.4") == "0.602.0"

    # --- wiring guards: workflow must stay bound to the shared script ---

    def test_workflow_calls_shared_script(self):
        with open(os.path.join(REPO, ".github/workflows/auto-release.yml")) as fh:
            wf = fh.read()
        assert "scripts/next-version.sh" in wf

    def test_workflow_has_no_inline_bump_logic_left(self):
        # The stall shipped as duplicated inline logic; ensure it stays gone.
        with open(os.path.join(REPO, ".github/workflows/auto-release.yml")) as fh:
            wf = fh.read()
        assert "bump_minor()" not in wf

    def test_ci_runs_every_test_module_including_release_version(self):
        with open(os.path.join(REPO, ".github/workflows/test.yml")) as fh:
            ci = fh.read()
        assert "python3 scripts/run-tests.py --all" in ci
        assert os.path.isfile(os.path.join(REPO, "tests", "test_release_version.py"))

    # --- script hygiene ---

    def test_script_passes_bash_n(self):
        proc = subprocess.run(["bash", "-n", SCRIPT], capture_output=True, text=True)
        assert proc.returncode == 0, proc.stderr


RELEASE_SH = os.path.join(REPO, "release.sh")
TARBALL_BODY = b"release tarball bytes"

FAKE_RELEASE_GIT = """#!/bin/sh
echo "$*" >> "$FAKE_OUT/git.log"
dir=""
if [ "$1" = -C ]; then dir=$2; shift 2; fi
case "$1" in
  clone)
    for last in "$@"; do :; done
    mkdir -p "$last/.git"
    cp "$FAKE_FORMULA" "$last/claude-ctx-guard.rb"
    ;;
  rev-parse)
    if [ "$2" = --abbrev-ref ]; then echo "${FAKE_BRANCH:-master}"; else echo abc123; fi
    ;;
  status)
    [ -z "${FAKE_DIRTY:-}" ] || echo " M install.sh"
    ;;
  ls-remote)
    case "$*" in
      *refs/tags/*) [ -z "${FAKE_REMOTE_TAG:-}" ] || echo "def456	refs/tags/v1.2.3" ;;
      *) echo "${FAKE_REMOTE_HEAD:-abc123}	refs/heads/master" ;;
    esac
    ;;
  push)
    case "$*" in
      *refs/heads/*) [ -z "${FAKE_TAP_PUSH_FAILS:-}" ] || exit 1 ;;
    esac
    [ -z "$dir" ] || cp "$dir/claude-ctx-guard.rb" "$FAKE_OUT/pushed.rb" 2>/dev/null || true
    ;;
esac
exit 0
"""

FAKE_RELEASE_CURL = """#!/bin/sh
out=""
while [ $# -gt 0 ]; do
  case "$1" in -o) out="$2"; shift 2 ;; *) shift ;; esac
done
[ "$FAKE_CURL_MODE" != fail ] || exit 22
count_file="$FAKE_OUT/curl.count"
n=$(cat "$count_file" 2>/dev/null || echo 0)
echo $((n + 1)) > "$count_file"
if [ "$FAKE_CURL_MODE" = late ] && [ "$n" = 0 ]; then exit 22; fi
if [ "$FAKE_CURL_MODE" = flaky ] && [ $((n % 2)) = 1 ]; then printf 'other' > "$out"; exit 0; fi
printf 'release tarball bytes' > "$out"
"""

FORMULA_TEMPLATE = (
    "class ClaudeCtxGuard < Formula\n"
    '  url "https://example.com/old.tar.gz"\n'
    '  version "0.1.0"\n'
    '  sha256 "' + "0" * 64 + '"\n'
    '  resource "x" do\n'
    '    sha256 "keepme"\n'
    "  end\n"
    "end\n"
)


class ReleaseScriptTests(unittest.TestCase):
    def setUp(self):
        self.root = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.root, True)
        self.out = self.root / "out"
        self.tmp = self.root / "tmp"
        self.fakes = self.root / "fakes"
        for folder in (self.out, self.tmp, self.fakes, self.root / "main" / ".git"):
            folder.mkdir(parents=True)
        (self.root / "formula.rb").write_text(FORMULA_TEMPLATE)
        for name, body in (("git", FAKE_RELEASE_GIT), ("curl", FAKE_RELEASE_CURL)):
            (self.fakes / name).write_text(body)
            (self.fakes / name).chmod(0o755)

    def release(self, mode="ok", version="1.2.3", manual=True, **fake):
        env = {
            **os.environ,
            "PATH": f"{self.fakes}:{os.environ['PATH']}",
            "TMPDIR": str(self.tmp),
            "MAIN_REPO": str(self.root / "main"),
            "FAKE_OUT": str(self.out),
            "FAKE_FORMULA": str(self.root / "formula.rb"),
            "FAKE_CURL_MODE": mode,
            "FETCH_PAUSE": "0",
            **fake,
        }
        flags = ["--manual"] if manual else []
        return subprocess.run(
            ["bash", RELEASE_SH, *flags, version, "msg"], capture_output=True, text=True, env=env
        )

    def tag_was_pushed(self):
        log = self.out / "git.log"
        return log.exists() and "push origin refs/tags/v1.2.3" in log.read_text()

    def git_log(self):
        return (self.out / "git.log").read_text()

    def test_a_retried_download_still_writes_a_bare_hash(self):
        result = self.release(mode="late")
        assert result.returncode == 0, result.stderr
        pushed = (self.out / "pushed.rb").read_text()
        digest = hashlib.sha256(TARBALL_BODY).hexdigest()
        assert f'  sha256 "{digest}"\n' in pushed
        assert "INFO" not in pushed

    def test_the_formula_gets_the_url_and_hash_of_the_downloaded_tarball(self):
        result = self.release()
        assert result.returncode == 0, result.stderr
        pushed = (self.out / "pushed.rb").read_text()
        digest = hashlib.sha256(TARBALL_BODY).hexdigest()
        assert f'  sha256 "{digest}"' in pushed
        assert "archive/refs/tags/v1.2.3.tar.gz" in pushed
        assert '  version "' not in pushed
        assert 'sha256 "keepme"' in pushed

    def test_the_tap_push_names_its_branch(self):
        self.release()
        assert "push origin HEAD:refs/heads/main" in self.git_log()

    def test_a_failed_download_never_updates_the_tap(self):
        result = self.release(mode="fail")
        assert result.returncode != 0
        assert not (self.out / "pushed.rb").exists()
        assert "git push origin --delete v1.2.3" in result.stderr

    def test_a_download_that_changes_between_fetches_is_rejected(self):
        result = self.release(mode="flaky")
        assert result.returncode != 0
        assert not (self.out / "pushed.rb").exists()

    def test_temporary_folders_are_removed_on_success_and_failure(self):
        self.release()
        self.release(mode="fail")
        assert list(self.tmp.iterdir()) == []

    def test_no_fixed_tmp_paths_and_no_bsd_only_sed(self):
        text = Path(RELEASE_SH).read_text()
        assert "/tmp/" not in text
        assert "sed -i" not in text

    def test_a_bad_version_is_rejected_before_any_git_call(self):
        result = self.release(version="1.2")
        assert result.returncode != 0
        assert not (self.out / "git.log").exists()

    def test_script_passes_bash_n(self):
        assert subprocess.run(["bash", "-n", RELEASE_SH]).returncode == 0

    def test_without_manual_it_points_to_the_workflow_and_touches_nothing(self):
        result = self.release(manual=False)
        assert result.returncode != 0
        assert "gh workflow run auto-release.yml" in result.stderr
        assert not (self.out / "git.log").exists()

    def test_a_branch_other_than_master_is_refused_before_tagging(self):
        result = self.release(FAKE_BRANCH="feature")
        assert result.returncode != 0
        assert not self.tag_was_pushed()

    def test_uncommitted_changes_are_refused_before_tagging(self):
        result = self.release(FAKE_DIRTY="1")
        assert result.returncode != 0
        assert "uncommitted" in result.stderr
        assert not self.tag_was_pushed()

    def test_a_head_that_is_not_pushed_is_refused_before_tagging(self):
        result = self.release(FAKE_REMOTE_HEAD="fff999")
        assert result.returncode != 0
        assert not self.tag_was_pushed()

    def test_a_tag_that_exists_only_on_origin_is_refused(self):
        result = self.release(FAKE_REMOTE_TAG="1")
        assert result.returncode != 0
        assert "already exists on origin" in result.stderr
        assert not self.tag_was_pushed()

    def test_a_failed_tap_push_says_how_to_finish_by_hand(self):
        result = self.release(FAKE_TAP_PUSH_FAILS="1")
        assert result.returncode != 0
        digest = hashlib.sha256(TARBALL_BODY).hexdigest()
        assert digest in result.stderr
        assert "git push origin --delete v1.2.3" in result.stderr


if __name__ == "__main__":
    unittest.main()
