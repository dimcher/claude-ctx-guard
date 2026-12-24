"""scripts/rust-binaries.sh only replaces or removes compiled hooks it can prove it installed.

The helpers run in bash against a temp HOME, so the real ~/.claude is never touched. cargo is
replaced by a stub that "builds" small shell scripts into the fake clone's target/release.
"""

import hashlib
import io
import json
import os
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).parent.parent
HELPERS = ROOT / "scripts/rust-binaries.sh"
LOGGERS = 'info() { echo "INFO $*"; }\nok() { echo "OK $*"; }\nwarn() { echo "WARN $*"; }\n'


def listed_binaries():
    return tuple((ROOT / "scripts/rust-binaries.list").read_text().split())


BINARIES = listed_binaries()
NOT_ON_WINDOWS = ("idle-compact",)
WINDOWS_BINARIES = tuple(name for name in BINARIES if name not in NOT_ON_WINDOWS)
WINDOWS_FILES = tuple(f"{name}.exe" for name in WINDOWS_BINARIES)
GIT_BASH = "MINGW64_NT-10.0-26100"


IDLE_COMPACT_SKIP_LOG = (
    'mkdir -p "$HOME/.claude/context-guard"\n'
    'echo \'{"ts": 1, "hook": "idle-compact", "result": "skipped", "tokens": 0}\' '
    '>> "$HOME/.claude/context-guard/log.jsonl"\n'
)


def fake_binary(name, version, exit_code=0):
    """A fake idle-compact also logs a skip, since the install smoke test asks for one."""
    skip_log = IDLE_COMPACT_SKIP_LOG if name == "idle-compact" else ""
    return f"#!/bin/sh\n# {name} {version}\ncat >/dev/null\n{skip_log}exit {exit_code}\n"


FAKE_CURL = r"""#!/bin/sh
echo "$*" >> "$FAKE_SERVER/requests.log"
case " $* " in *" --proto =https "*) ;; *) exit 2 ;; esac
out=""; url=""
while [ $# -gt 0 ]; do
  case "$1" in -o) out="$2"; shift 2 ;; -*) [ "$1" = --max-time ] && shift; shift ;; *) url="$1"; shift ;; esac
done
case "$url" in
  https://api.github.com/repos/dimcher/claude-ctx-guard/releases*) file="$FAKE_SERVER/releases.json" ;;
  https://github.com/dimcher/claude-ctx-guard/releases/download/*) file="$FAKE_SERVER/assets/${url##*/}" ;;
  *) exit 22 ;;
esac
[ -f "$file" ] || exit 22
cp "$file" "$out"
"""

FAKE_GH = r"""#!/bin/sh
case "$1 $2" in
  "auth status") exit "${FAKE_GH_AUTH:-0}" ;;
  "attestation verify") exit "${FAKE_GH_VERIFY:-0}" ;;
esac
exit 1
"""


class BinaryInstallHarness(unittest.TestCase):
    def setUp(self):
        self.root = Path(tempfile.mkdtemp())
        self.home = self.root / "home"
        self.bin_dir = self.home / ".claude/scripts/bin"
        self.state_dir = self.home / ".claude/context-guard"
        self.clone = self.root / "clone"
        self.failing_builds = set()
        self.key = ""
        self.env = {}
        self.server = self.root / "server"
        (self.server / "assets").mkdir(parents=True)
        self.fakes = self.root / "fakes"
        self.fakes.mkdir()
        for name, body in (("curl", FAKE_CURL), ("gh", FAKE_GH)):
            (self.fakes / name).write_text(body)
            (self.fakes / name).chmod(0o755)
        self.pretend_system("Darwin", "arm64")
        self.write_release("new")

    def pretend_system(self, name, machine="x86_64"):
        fake = self.fakes / "uname"
        fake.write_text(f'#!/bin/sh\ncase "$1" in -m) echo {machine} ;; *) echo {name} ;; esac\n')
        fake.chmod(0o755)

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
        return (
            f"rust_cargo_available() {{ return 0; }}\n"
            f'rust_build_binary() {{ case " {failing} " in *" $1 "*) return 1 ;; esac; }}\n'
        )

    def key_stub(self):
        return f'rust_content_key() {{ echo "{self.key}"; }}\n' if self.key else ""

    def run_helpers(self, calls, cargo=True):
        prelude = (
            f'HOME="{self.home}"\nBIN_DIR="$HOME/.claude/scripts/bin"\nCLONE_DIR="{self.clone}"\n'
            f'export PATH="{self.fakes}:$PATH" FAKE_SERVER="{self.server}"\n'
        )
        script = (
            "set -euo pipefail\n"
            + LOGGERS
            + prelude
            + f'source "{HELPERS}"\n'
            + self.build_stub(cargo)
            + self.key_stub()
            + calls
        )
        env = {**os.environ, **self.base_env(), **self.env}
        result = subprocess.run(["bash", "-c", script], capture_output=True, text=True, env=env)
        assert result.returncode == 0, result.stderr + result.stdout
        return result.stdout + result.stderr

    def base_env(self):
        return {}

    def refresh(self, cargo=True):
        return self.run_helpers("rust_refresh_binaries\n", cargo)

    def uninstall(self):
        return self.run_helpers("rust_remove_ours\n")

    def installed(self):
        return (
            sorted(p.name for p in self.bin_dir.iterdir() if p.is_file())
            if self.bin_dir.is_dir()
            else []
        )

    def version_of(self, name):
        return (self.bin_dir / name).read_text().splitlines()[1]

    def stale_files(self):
        stale = self.bin_dir / ".stale"
        return sorted(p.name.split(".", 1)[0] for p in stale.iterdir()) if stale.is_dir() else []

    def manifest_names(self):
        manifest = self.state_dir / "rust-binaries.sha256"
        return (
            sorted(line.split()[1] for line in manifest.read_text().splitlines())
            if manifest.exists()
            else []
        )

    def leftovers(self):
        temp = [
            p.name for p in self.bin_dir.iterdir() if p.name.startswith(".") and p.name != ".stale"
        ]
        return temp + [
            p.name for p in self.state_dir.iterdir() if p.name.startswith(".rust-binaries")
        ]


class BinaryInstallCase(BinaryInstallHarness):
    def test_install_places_every_binary_and_records_its_checksum(self):
        self.refresh()
        assert self.installed() == sorted(BINARIES)
        assert self.manifest_names() == sorted(BINARIES)
        assert self.leftovers() == []

    def test_uninstall_removes_a_binary_placed_by_an_install_that_was_stopped(self):
        stop_after_first = (
            'mv() { command mv "$@"; case "${@: -1}" in "$BIN_DIR"/*) exit 0 ;; esac; }\n'
        )
        self.run_helpers(stop_after_first + "rust_refresh_binaries\n")
        assert len(self.installed()) == 1
        self.uninstall()
        assert self.installed() == []

    def test_install_moves_a_foreign_file_aside_instead_of_overwriting_it(self):
        self.bin_dir.mkdir(parents=True)
        (self.bin_dir / "bash-budget").write_text("someone else's tool\n")
        out = self.refresh()
        assert "not installed by us" in out
        assert self.stale_files() == ["bash-budget"]
        assert self.version_of("bash-budget") == "# bash-budget new"

    def test_reinstall_replaces_our_own_binaries_without_moving_them(self):
        self.refresh()
        self.write_release("newer")
        self.refresh()
        assert self.stale_files() == []
        assert self.version_of("bash-budget") == "# bash-budget newer"

    def test_a_binary_that_fails_its_start_up_check_is_not_installed(self):
        self.write_release("new", broken=("output-budget",))
        out = self.refresh()
        assert "output-budget failed its start-up check" in out
        assert "output-budget" not in self.installed()
        assert "output-budget" not in self.manifest_names()
        assert self.leftovers() == []

    def test_a_broken_rebuild_moves_the_old_copy_aside_so_python_runs(self):
        self.refresh()
        self.write_release("newer", broken=("output-budget",))
        out = self.refresh()
        assert "could not be refreshed" in out
        assert self.stale_files() == ["output-budget"]
        assert "output-budget" not in self.manifest_names()

    def test_a_package_that_does_not_build_is_not_taken_from_old_build_output(self):
        self.failing_builds.add("context-guard")
        out = self.refresh()
        assert "context-guard did not build" in out
        assert "context-guard" not in self.installed()

    def test_without_cargo_our_binaries_are_moved_aside_and_the_list_is_emptied(self):
        self.refresh()
        self.refresh(cargo=False)
        assert self.installed() == []
        assert self.stale_files() == sorted(BINARIES)
        assert self.manifest_names() == []

    def test_without_cargo_an_unlisted_binary_is_moved_aside_too(self):
        self.bin_dir.mkdir(parents=True)
        (self.bin_dir / "context-guard-filter").write_text("old install\n")
        out = self.refresh(cargo=False)
        assert "would shadow the Python hook" in out
        assert self.stale_files() == ["context-guard-filter"]

    def test_moving_aside_twice_in_one_second_keeps_both_copies(self):
        self.bin_dir.mkdir(parents=True)
        for text in ("first\n", "second\n"):
            (self.bin_dir / "bash-budget").write_text(text)
            self.refresh(cargo=False)
        kept = sorted(p.read_text() for p in (self.bin_dir / ".stale").iterdir())
        assert kept == ["first\n", "second\n"]

    def test_uninstall_removes_ours_and_keeps_a_changed_file(self):
        self.refresh()
        (self.state_dir / "rust-binaries.key").write_text("0123456789abcdef\n")
        (self.bin_dir / "bash-budget").write_text("edited by the user\n")
        out = self.uninstall()
        assert not (self.state_dir / "rust-binaries.key").exists()
        assert "left as is" in out
        assert self.installed() == ["bash-budget"]
        assert self.manifest_names() == []

    def test_uninstall_without_a_checksum_list_removes_nothing(self):
        self.bin_dir.mkdir(parents=True)
        (self.bin_dir / "context-guard-filter").write_text("old install\n")
        self.uninstall()
        assert self.installed() == ["context-guard-filter"]

    def test_uninstall_ignores_a_list_entry_that_is_not_a_plain_name(self):
        self.refresh()
        outside = self.home / "keep.txt"
        outside.write_text("x\n")
        sha = subprocess.run(
            ["shasum", "-a", "256", str(outside)], capture_output=True, text=True
        ).stdout.split()[0]
        with (self.state_dir / "rust-binaries.sha256").open("a") as manifest:
            manifest.write(f"{sha}  ../../../keep.txt\n")
        self.uninstall()
        assert outside.exists()

    def test_install_and_update_both_use_the_shared_helpers(self):
        for script in ("install.sh", "update.sh"):
            text = (ROOT / script).read_text()
            assert '"$CLONE_DIR/scripts/rust-binaries.sh"' in text, script
            assert "RUST_BINARIES=(" not in text, script


SKIPPING_IDLE_COMPACT = "#!/bin/sh\ncat >/dev/null\n" + IDLE_COMPACT_SKIP_LOG
SKIPPING_IDLE_COMPACT_UNLESS_OFF = SKIPPING_IDLE_COMPACT.replace(
    "cat >/dev/null\n", 'cat >/dev/null\n[ "$IDLE_COMPACT" = off ] && exit 0\n'
)
CLAIMING_IDLE_COMPACT = (
    SKIPPING_IDLE_COMPACT + 'echo {} > "$HOME/.claude/context-guard/idle-compact.json"\n'
)


class TestIdleCompactSmoke(unittest.TestCase):
    """idle-compact must log a skip for a bare idle payload; exiting 0 alone proves too little."""

    def setUp(self):
        self.root = Path(tempfile.mkdtemp())

    def tearDown(self):
        shutil.rmtree(self.root, ignore_errors=True)

    def passes(self, body, env=None, folder="."):
        (self.root / folder).mkdir(exist_ok=True)
        candidate = self.root / folder / "idle-compact"
        candidate.write_text(body)
        candidate.chmod(0o755)
        script = f'source "{HELPERS}"\nrust_smoke_test idle-compact "{candidate}"\n'
        return (
            subprocess.run(
                ["bash", "-c", script], capture_output=True, env={**os.environ, **(env or {})}
            ).returncode
            == 0
        )

    def test_the_users_idle_compact_switch_does_not_fail_a_good_binary(self):
        assert self.passes(SKIPPING_IDLE_COMPACT_UNLESS_OFF, {"IDLE_COMPACT": "off"})

    def test_a_binary_that_logs_a_skip_passes(self):
        assert self.passes(SKIPPING_IDLE_COMPACT)

    def test_a_binary_in_a_folder_with_a_space_passes(self):
        assert self.passes(SKIPPING_IDLE_COMPACT, folder="John Smith")

    def test_a_binary_that_exits_0_without_logging_fails(self):
        assert not self.passes(fake_binary("bash-budget", "new"))

    def test_a_binary_that_claims_the_session_fails(self):
        assert not self.passes(CLAIMING_IDLE_COMPACT)


ASSET_PREFIX = "https://github.com/dimcher/claude-ctx-guard/releases/download/v1.000.0/"


def tar_bytes(files, links=()):
    buffer = io.BytesIO()
    with tarfile.open(fileobj=buffer, mode="w:gz") as archive:
        for name, data in files.items():
            info = tarfile.TarInfo(name)
            info.size = len(data)
            info.mode = 0o755
            archive.addfile(info, io.BytesIO(data))
        for name, target in links:
            info = tarfile.TarInfo(name)
            info.type = tarfile.SYMTYPE
            info.linkname = target
            archive.addfile(info)
    return buffer.getvalue()


def sums_for(files):
    return "".join(
        f"{hashlib.sha256(data).hexdigest()}  {name}\n" for name, data in files.items()
    ).encode()


class TestPrebuiltBinaries(BinaryInstallHarness):
    """Hooks come from the release asset for the same sources first, then cargo, then Python."""

    KEY = "0123456789abcdef"

    def setUp(self):
        super().setUp()
        self.key = self.KEY
        self.platform = "macos"

    def test_other_systems_never_download_and_build_with_cargo(self):
        self.publish()
        self.pretend_system("FreeBSD", "amd64")
        self.refresh()
        assert not (self.server / "requests.log").exists()
        assert "prebuilt" not in set(self.versions().values())

    def test_linux_installs_the_asset_built_for_its_cpu(self):
        for machine, platform in (("x86_64", "linux-x86_64"), ("aarch64", "linux-aarch64")):
            with self.subTest(machine=machine):
                shutil.rmtree(self.bin_dir, ignore_errors=True)
                self.pretend_system("Linux", machine)
                self.platform = platform
                self.publish()
                self.refresh(cargo=False)
                assert self.versions() == dict.fromkeys(BINARIES, "prebuilt")

    def test_windows_installs_the_exe_asset_and_records_bare_names(self):
        self.pretend_system(GIT_BASH, "x86_64")
        self.platform = "windows-x86_64"
        self.publish(self.prebuilt_files(names=WINDOWS_FILES))
        self.refresh(cargo=False)
        assert self.versions() == dict.fromkeys(WINDOWS_FILES, "prebuilt")
        assert self.manifest_names() == sorted(WINDOWS_BINARIES)
        assert self.leftovers() == []

    def test_windows_removes_only_its_own_exe_files(self):
        self.pretend_system(GIT_BASH, "x86_64")
        self.platform = "windows-x86_64"
        self.publish(self.prebuilt_files(names=WINDOWS_FILES))
        self.refresh(cargo=False)
        (self.bin_dir / "bash-budget").write_text("someone else's tool\n")
        self.uninstall()
        assert self.installed() == ["bash-budget"]

    def test_linux_does_not_take_the_macos_asset(self):
        self.publish()
        self.pretend_system("Linux", "x86_64")
        self.refresh(cargo=False)
        assert self.installed() == []

    def asset_name(self, key=None):
        return f"ctx-guard-bin-{key or self.KEY}-{self.platform}.tar.gz"

    def prebuilt_files(self, broken=(), names=BINARIES):
        return {
            name: fake_binary(name, "prebuilt", 1 if name in broken else 0).encode()
            for name in names
        }

    def publish(self, files=None, sums=None, links=(), key=None, url_prefix=ASSET_PREFIX):
        files = self.prebuilt_files() if files is None else files
        archive = {**files, "SHA256SUMS": sums if sums is not None else sums_for(files)}
        name = self.asset_name(key)
        (self.server / "assets" / name).write_bytes(tar_bytes(archive, links))
        release = {
            "tag_name": "v1.000.0",
            "draft": False,
            "prerelease": False,
            "assets": [{"name": name, "browser_download_url": url_prefix + name}],
        }
        (self.server / "releases.json").write_text(json.dumps([release]))

    def requests(self):
        log = self.server / "requests.log"
        return log.read_text().splitlines() if log.exists() else []

    def versions(self):
        return {name: self.version_of(name).split()[-1] for name in self.installed()}

    def test_prebuilt_hooks_are_installed_without_cargo(self):
        self.publish()
        self.refresh(cargo=False)
        assert set(self.versions().values()) == {"prebuilt"}
        assert self.manifest_names() == sorted(BINARIES)
        assert (self.state_dir / "rust-binaries.key").read_text().strip() == self.KEY
        assert self.leftovers() == []

    def test_prebuilt_hooks_win_over_cargo(self):
        self.publish()
        self.refresh()
        assert set(self.versions().values()) == {"prebuilt"}

    def test_a_release_without_this_key_falls_back_to_cargo(self):
        self.publish(key="ffffffffffffffff")
        out = self.refresh()
        assert "No release has prebuilt hooks" in out
        assert set(self.versions().values()) == {"new"}

    def test_a_bad_checksum_rejects_the_archive(self):
        files = self.prebuilt_files()
        self.publish(files=files, sums=sums_for({**files, "bash-budget": b"other"}))
        out = self.refresh()
        assert "archive was rejected" in out
        assert set(self.versions().values()) == {"new"}

    def test_a_missing_checksum_rejects_the_archive(self):
        files = self.prebuilt_files()
        self.publish(files=files, sums=sums_for({k: v for k, v in files.items() if k != "ctxwarn"}))
        self.refresh()
        assert set(self.versions().values()) == {"new"}

    def test_a_symlink_in_the_archive_rejects_it(self):
        self.publish(links=[("bash-budget-link", "/etc/passwd")])
        out = self.refresh(cargo=False)
        assert "archive was rejected" in out
        assert self.installed() == []

    def test_a_path_in_the_archive_rejects_it(self):
        files = {**self.prebuilt_files(), "../escape": b"x"}
        self.publish(files=files)
        self.refresh(cargo=False)
        assert self.installed() == []
        assert not (self.root / "escape").exists()

    def test_a_prebuilt_hook_that_does_not_run_here_is_built_from_source(self):
        self.publish(files=self.prebuilt_files(broken=("output-budget",)))
        out = self.refresh()
        assert "prebuilt output-budget failed its start-up check" in out
        assert self.versions()["output-budget"] == "new"
        assert self.versions()["bash-budget"] == "prebuilt"

    def test_a_prebuilt_hook_that_does_not_run_and_no_cargo_leaves_python(self):
        self.publish(files=self.prebuilt_files(broken=("output-budget",)))
        self.refresh(cargo=False)
        assert "output-budget" not in self.installed()
        assert "output-budget" not in self.manifest_names()

    def test_a_download_link_outside_the_repo_is_not_used(self):
        self.publish(url_prefix="https://example.com/")
        self.refresh(cargo=False)
        assert self.installed() == []

    def test_a_failed_provenance_check_rejects_the_archive(self):
        self.publish()
        self.env = {"FAKE_GH_AUTH": "0", "FAKE_GH_VERIFY": "1"}
        out = self.refresh()
        assert "provenance check" in out
        assert "Not building from source" in out
        assert self.installed() == []

    def test_a_rejected_release_builds_from_source_only_when_opted_in(self):
        self.publish()
        self.env = {
            "FAKE_GH_AUTH": "0",
            "FAKE_GH_VERIFY": "1",
            "CTX_GUARD_ALLOW_SOURCE_FALLBACK": "1",
        }
        out = self.refresh()
        assert "provenance check" in out
        assert "building the hooks from source instead" in out
        assert set(self.versions().values()) == {"new"}

    def test_a_passed_provenance_check_keeps_the_archive(self):
        self.publish()
        self.env = {"FAKE_GH_AUTH": "0", "FAKE_GH_VERIFY": "0"}
        self.refresh(cargo=False)
        assert set(self.versions().values()) == {"prebuilt"}

    def test_prebuilt_hooks_are_not_installed_when_gh_is_not_signed_in(self):
        self.publish()
        self.env = {"FAKE_GH_AUTH": "1"}
        out = self.refresh(cargo=False)
        assert self.installed() == []
        assert "CTX_GUARD_ALLOW_UNVERIFIED=1" in out

    def test_without_a_signed_in_gh_the_hooks_are_built_from_source(self):
        self.publish()
        self.env = {"FAKE_GH_AUTH": "1"}
        self.refresh()
        assert set(self.versions().values()) == {"new"}

    def test_the_opt_in_env_installs_prebuilt_hooks_without_gh(self):
        self.publish()
        self.env = {"FAKE_GH_AUTH": "1", "CTX_GUARD_ALLOW_UNVERIFIED": "1"}
        self.refresh(cargo=False)
        assert set(self.versions().values()) == {"prebuilt"}

    def test_the_opt_in_env_does_not_accept_a_failed_attestation(self):
        self.publish()
        self.env = {"FAKE_GH_VERIFY": "1", "CTX_GUARD_ALLOW_UNVERIFIED": "1"}
        self.refresh(cargo=False)
        assert self.installed() == []

    def test_without_cargo_or_asset_hooks_for_the_same_sources_are_kept(self):
        self.refresh()
        out = self.refresh(cargo=False)
        assert "already up to date" in out
        assert self.stale_files() == []
        assert self.manifest_names() == sorted(BINARIES)

    def test_without_cargo_or_asset_hooks_for_other_sources_are_moved_aside(self):
        self.refresh()
        self.key = "fedcba9876543210"
        self.refresh(cargo=False)
        assert self.stale_files() == sorted(BINARIES)
        assert self.manifest_names() == []

    def test_build_source_never_downloads(self):
        self.publish()
        self.env = {"CTX_GUARD_BUILD": "source"}
        self.refresh()
        assert self.requests() == []
        assert set(self.versions().values()) == {"new"}

    def test_build_prebuilt_never_runs_cargo(self):
        self.env = {"CTX_GUARD_BUILD": "prebuilt"}
        self.refresh()
        assert self.installed() == []

    def test_build_off_moves_our_hooks_aside(self):
        self.refresh()
        log = self.server / "requests.log"
        if log.exists():
            log.unlink()
        self.env = {"CTX_GUARD_BUILD": "off"}
        self.refresh()
        assert self.stale_files() == sorted(BINARIES)
        assert self.requests() == []

    def test_an_unknown_build_value_warns_and_tries_both(self):
        self.publish()
        self.env = {"CTX_GUARD_BUILD": "fast"}
        out = self.refresh()
        assert "CTX_GUARD_BUILD=fast" in out
        assert set(self.versions().values()) == {"prebuilt"}

    def test_every_download_is_https_only(self):
        self.publish()
        self.refresh()
        assert len(self.requests()) == 2
        assert all("--proto =https" in line for line in self.requests())


class TestPlatformBinaries(unittest.TestCase):
    """idle-compact drives iTerm2, so the Windows installs and assets leave it out."""

    def runs_here(self, system, binary):
        fakes = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, fakes, ignore_errors=True)
        (fakes / "uname").write_text(
            f'#!/bin/sh\ncase "$1" in -m) echo x86_64 ;; *) echo {system} ;; esac\n'
        )
        (fakes / "uname").chmod(0o755)
        script = f'export PATH="{fakes}:$PATH"\nsource "{HELPERS}"\nrust_runs_here {binary}\n'
        return subprocess.run(["bash", "-c", script], capture_output=True).returncode == 0

    def test_idle_compact_is_left_out_on_windows_only(self):
        assert self.runs_here("Darwin", "idle-compact")
        assert self.runs_here("Linux", "idle-compact")
        assert not self.runs_here(GIT_BASH, "idle-compact")

    def test_the_other_hooks_run_everywhere(self):
        for system in ("Darwin", "Linux", GIT_BASH):
            for binary in WINDOWS_BINARIES:
                with self.subTest(system=system, binary=binary):
                    assert self.runs_here(system, binary)


class TestCargoVersion(unittest.TestCase):
    """A cargo older than the workspace rust-version cannot even read the manifests, so it
    counts as no cargo and the installer says to update it instead of failing every build."""

    def cargo_check(self, cargo_version, call="rust_cargo_available"):
        root = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, root, ignore_errors=True)
        (root / "Cargo.toml").write_text('[workspace.package]\nrust-version = "1.89"\n')
        (root / "cargo").write_text(f'#!/bin/sh\necho "cargo {cargo_version} (abc 2024-01-01)"\n')
        (root / "cargo").chmod(0o755)
        script = f'export PATH="{root}:$PATH"\nCLONE_DIR="{root}"\nsource "{HELPERS}"\n{call}\n'
        return subprocess.run(["bash", "-c", script], capture_output=True, text=True)

    def test_an_older_cargo_is_not_used(self):
        for version in ("1.60.0", "1.88.9", "0.99.0"):
            with self.subTest(version=version):
                assert self.cargo_check(version).returncode != 0

    def test_the_required_or_a_newer_cargo_is_used(self):
        for version in ("1.89.0", "1.90.1", "2.0.0"):
            with self.subTest(version=version):
                assert self.cargo_check(version).returncode == 0

    def test_the_note_names_both_versions_and_the_fix(self):
        note = self.cargo_check("1.60.0", "rust_old_cargo_note").stdout
        assert "cargo 1.60.0 is older than Rust 1.89" in note
        assert "rustup update" in note


class TestContentKey(unittest.TestCase):
    """The release job and the installer must name the same sources with the same key."""

    def test_the_key_changes_only_with_the_rust_sources(self):
        repo = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, repo, ignore_errors=True)
        git = ["git", "-C", str(repo), "-c", "user.name=t", "-c", "user.email=t@t"]
        subprocess.run(git[:3] + ["init", "-q"], check=True)
        (repo / "rust").mkdir()
        (repo / "rust/a.rs").write_text("fn a() {}\n")
        (repo / "Cargo.lock").write_text("x\n")
        subprocess.run(git + ["add", "-A"], check=True)
        subprocess.run(git + ["commit", "-qm", "one"], check=True)

        def key():
            return subprocess.run(
                [str(ROOT / "scripts/rust-key.sh"), str(repo)],
                capture_output=True,
                text=True,
                check=True,
            ).stdout.strip()

        first = key()
        (repo / "README.md").write_text("docs\n")
        subprocess.run(git + ["add", "-A"], check=True)
        subprocess.run(git + ["commit", "-qm", "docs"], check=True)
        assert key() == first
        (repo / "rust/a.rs").write_text("fn b() {}\n")
        subprocess.run(git + ["commit", "-qam", "code"], check=True)
        assert key() != first
        assert re.search(r"^[0-9a-f]{16}$", first)

    def test_the_key_changes_with_the_binary_list_and_the_packaging_script(self):
        repo = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, repo, ignore_errors=True)
        git = ["git", "-C", str(repo), "-c", "user.name=t", "-c", "user.email=t@t"]
        subprocess.run(git[:3] + ["init", "-q"], check=True)
        (repo / "scripts").mkdir()
        (repo / "Cargo.lock").write_text("x\n")
        (repo / "scripts/rust-binaries.list").write_text("ctxwarn\n")
        (repo / "scripts/package-prebuilt.sh").write_text("# v1\n")
        subprocess.run(git + ["add", "-A"], check=True)
        subprocess.run(git + ["commit", "-qm", "one"], check=True)
        keys = [self.key_of(repo)]
        for path, text in (
            ("scripts/rust-binaries.list", "ctxwarn\nidle-compact\n"),
            ("scripts/package-prebuilt.sh", "# v2\n"),
        ):
            (repo / path).write_text(text)
            subprocess.run(git + ["commit", "-qam", path], check=True)
            keys.append(self.key_of(repo))
        assert len(set(keys)) == 3

    def key_of(self, repo):
        return subprocess.run(
            [str(ROOT / "scripts/rust-key.sh"), str(repo)],
            capture_output=True,
            text=True,
            check=True,
        ).stdout.strip()


class TestUpdateNoticesCompiledHooks(unittest.TestCase):
    """update.sh must refresh the compiled hooks when only their sources changed."""

    def sources_changed(self, recorded):
        home = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, home, ignore_errors=True)
        if recorded is not None:
            (home / ".claude/context-guard").mkdir(parents=True)
            (home / ".claude/context-guard/rust-binaries.key").write_text(recorded + "\n")
        text = (ROOT / "update.sh").read_text()
        function = re.search(r"^rust_sources_changed\(\) \{.*?^\}", text, re.M | re.S).group(0)
        script = f'RUST_KEY_FILE="$HOME/.claude/context-guard/rust-binaries.key"\nCLONE_DIR="{ROOT}"\n{function}\nrust_sources_changed'
        return (
            subprocess.run(["bash", "-c", script], env={**os.environ, "HOME": str(home)}).returncode
            == 0
        )

    def current_key(self):
        return subprocess.run(
            [str(ROOT / "scripts/rust-key.sh"), str(ROOT)],
            capture_output=True,
            text=True,
            check=True,
        ).stdout.strip()

    def test_a_new_install_counts_as_changed(self):
        assert self.sources_changed(None)

    def test_an_older_key_counts_as_changed(self):
        assert self.sources_changed("0000000000000000")

    def test_the_same_key_is_up_to_date(self):
        assert not self.sources_changed(self.current_key())


TOOLS_FOR_SMOKE = ("env", "mktemp", "rm", "cat", "grep")


def link_tools(directory, names):
    """Symlink the named tools from the real PATH into a directory."""
    directory.mkdir(exist_ok=True)
    for name in names:
        (directory / name).symlink_to(shutil.which(name))


class TestSmokeTimeLimiter(unittest.TestCase):
    """The smoke test finds perl or timeout on the caller's PATH, not on the clean one."""

    def setUp(self):
        self.root = Path(tempfile.mkdtemp())
        self.tools = self.root / "tools"
        link_tools(self.tools, TOOLS_FOR_SMOKE)
        self.candidate = self.root / "hook"
        self.candidate.write_text("#!/bin/sh\ncat >/dev/null\nexit 0\n")
        self.candidate.chmod(0o755)

    def tearDown(self):
        shutil.rmtree(self.root, ignore_errors=True)

    def smoke_passes(self):
        script = f'source "{HELPERS}"\nrust_smoke_test hook "{self.candidate}"\n'
        env = {"PATH": str(self.tools), "HOME": str(self.root)}
        return (
            subprocess.run(
                [shutil.which("bash"), "-c", script], capture_output=True, env=env
            ).returncode
            == 0
        )

    def add_fake_timeout(self):
        marker = self.root / "timeout-used"
        fake = self.tools / "timeout"
        fake.write_text(f'#!/bin/sh\necho "$1" > "{marker}"\nshift\nexec "$@"\n')
        fake.chmod(0o755)
        return marker

    def test_perl_outside_the_clean_path_still_passes(self):
        link_tools(self.tools, ("perl",))
        assert self.smoke_passes()

    def test_without_perl_timeout_is_used(self):
        marker = self.add_fake_timeout()
        assert self.smoke_passes()
        assert marker.read_text().strip() == "10"

    def test_without_perl_or_timeout_the_binary_runs_without_a_limit(self):
        assert self.smoke_passes()

    def test_a_failing_binary_still_fails_without_perl(self):
        self.candidate.write_text("#!/bin/sh\nexit 3\n")
        assert not self.smoke_passes()


class TestShaFallback(unittest.TestCase):
    """With shasum missing, sha256sum gives the same digests."""

    def setUp(self):
        self.root = Path(tempfile.mkdtemp())
        self.with_shasum = self.root / "with-shasum"
        self.without_shasum = self.root / "without-shasum"
        names = ("bash", "cut", "git", "awk", "sed", "tr")
        link_tools(self.with_shasum, names + ("shasum",))
        link_tools(self.without_shasum, names)
        self.wrap_sha256sum(self.without_shasum)
        self.data = self.root / "data.txt"
        self.data.write_text("hello\n")

    def tearDown(self):
        shutil.rmtree(self.root, ignore_errors=True)

    def wrap_sha256sum(self, directory):
        fake = directory / "sha256sum"
        fake.write_text(f'#!/bin/sh\nexec "{shutil.which("shasum")}" -a 256 "$@"\n')
        fake.chmod(0o755)

    def run_bash(self, script, path, cwd=None):
        env = {"PATH": str(path), "HOME": str(self.root), "GIT_CONFIG_GLOBAL": "/dev/null"}
        result = subprocess.run(
            [shutil.which("bash"), "-c", script], capture_output=True, text=True, env=env, cwd=cwd
        )
        assert result.returncode == 0, result.stderr
        return result.stdout.strip()

    def file_sha(self, path):
        script = f'BIN_DIR=/nowhere\nsource "{HELPERS}"\nrust_file_sha "{self.data}"\n'
        return self.run_bash(script, path)

    def make_repo(self):
        repo = self.root / "repo"
        repo.mkdir()
        (repo / "Cargo.toml").write_text("[package]\n")
        git = ["git", "-c", "user.name=t", "-c", "user.email=t@t", "-C", str(repo)]
        env = {**os.environ, "HOME": str(self.root), "GIT_CONFIG_GLOBAL": "/dev/null"}
        for args in (["init", "-q"], ["add", "."], ["commit", "-q", "-m", "x"]):
            subprocess.run(git + args, check=True, capture_output=True, env=env)
        return repo

    def test_file_sha_matches_without_shasum(self):
        expected = hashlib.sha256(b"hello\n").hexdigest()
        assert self.file_sha(self.with_shasum) == expected
        assert self.file_sha(self.without_shasum) == expected

    def test_sha_tool_uses_sha256sum_when_shasum_is_missing(self):
        script = f'BIN_DIR=/nowhere\nsource "{HELPERS}"\nrust_sha_tool "{self.data}"\n'
        assert self.run_bash(script, self.without_shasum) == self.run_bash(script, self.with_shasum)

    def test_content_key_matches_without_shasum(self):
        repo = self.make_repo()
        script = f'"{ROOT / "scripts/rust-key.sh"}" "{repo}"\n'
        expected = self.run_bash(script, self.with_shasum)
        assert len(expected) == 16
        assert self.run_bash(script, self.without_shasum) == expected


class TestPrebuiltBinariesWithoutPython(TestPrebuiltBinaries):
    """The same prebuilt checks with RUST_PYTHON empty, so scripts/prebuilt.sh reads the
    release listing and the archive instead of scripts/prebuilt.py."""

    def base_env(self):
        return {"RUST_PYTHON": ""}

    def publish_releases(self, releases, pretty=False):
        text = json.dumps(releases, indent=2 if pretty else None)
        (self.server / "releases.json").write_text(text)

    def release(self, tag, assets, **flags):
        return {
            "tag_name": tag,
            "body": 'notes with "quotes", {braces} and [brackets]',
            "author": {"login": "x", "name": "draft"},
            "draft": flags.get("draft", False),
            "prerelease": flags.get("prerelease", False),
            "assets": [
                {
                    "name": name,
                    "uploader": {"name": name},
                    "size": 12,
                    "browser_download_url": f"{ASSET_PREFIX.replace('v1.000.0', tag)}{name}",
                }
                for name in assets
            ],
        }

    def test_drafts_and_prereleases_are_skipped(self):
        self.publish()
        name = self.asset_name()
        for pretty in (False, True):
            with self.subTest(pretty=pretty):
                shutil.rmtree(self.bin_dir, ignore_errors=True)
                releases = [
                    self.release("v9.0.0", [name], draft=True),
                    self.release("v8.0.0", [name], prerelease=True),
                    self.release("v1.000.0", ["other.tar.gz", name]),
                ]
                self.publish_releases(releases, pretty)
                self.refresh(cargo=False)
                assert set(self.versions().values()) == {"prebuilt"}
                assert any("/v1.000.0/" + name in line for line in self.requests())

    def test_a_listing_without_the_asset_falls_back_to_cargo(self):
        self.publish()
        self.publish_releases([self.release("v1.000.0", ["other.tar.gz"])])
        out = self.refresh()
        assert "No release has prebuilt hooks" in out
        assert set(self.versions().values()) == {"new"}


class TestShellPrebuiltMatchesPython(unittest.TestCase):
    """scripts/prebuilt.sh gives the same answers as scripts/prebuilt.py."""

    REPO = "dimcher/claude-ctx-guard"
    ASSET = "ctx-guard-bin-k-macos.tar.gz"

    def setUp(self):
        self.root = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.root, True)

    def run_shell(self, call):
        script = f'set -euo pipefail\nsource "{ROOT / "scripts/prebuilt.sh"}"\n{call}\n'
        result = subprocess.run(["bash", "-c", script], capture_output=True, text=True)
        return result.returncode, result.stdout

    def run_python(self, *args):
        result = subprocess.run(
            [sys.executable, "-I", str(ROOT / "scripts/prebuilt.py"), *args],
            capture_output=True,
            text=True,
        )
        return result.returncode, result.stdout

    def find_both(self, releases):
        listing = self.root / "releases.json"
        listing.write_text(json.dumps(releases, indent=1))
        shell = self.run_shell(f'prebuilt_find "{listing}" "{self.REPO}" "{self.ASSET}"')
        return shell, self.run_python("find", str(listing), self.REPO, self.ASSET)

    def asset(self, url_prefix=ASSET_PREFIX, name=ASSET):
        return {"name": name, "browser_download_url": url_prefix + name}

    def test_find_answers_match(self):
        cases = [
            [],
            [{"assets": [self.asset()]}],
            [{"draft": True, "assets": [self.asset()]}, {"assets": [self.asset(name="x")]}],
            [{"prerelease": True, "assets": [self.asset()]}, {"assets": [self.asset()]}],
            [{"assets": [self.asset("https://example.com/")]}],
            [{"assets": [self.asset(), self.asset()]}, {"assets": []}],
            [{"assets": [{"name": self.ASSET}]}],
            [{"x": [1, -2.5e3, None, {"assets": [self.asset()]}], "assets": [self.asset()]}],
        ]
        for releases in cases:
            with self.subTest(releases=releases):
                shell, python = self.find_both(releases)
                self.assertEqual(shell, python)

    def extract_both(self, files, links=()):
        archive = self.root / "hooks.tar.gz"
        archive.write_bytes(tar_bytes(files, links))
        names = ("ctxwarn", "bash-budget")
        shell_dest, python_dest = self.root / "shell", self.root / "python"
        for dest in (shell_dest, python_dest):
            shutil.rmtree(dest, ignore_errors=True)
        joined = " ".join(names)
        shell = self.run_shell(f'prebuilt_extract "{archive}" "{shell_dest}" {joined}')
        python = self.run_python("extract", str(archive), str(python_dest), *names)
        return (shell, self.listing(shell_dest)), (python, self.listing(python_dest))

    def listing(self, dest):
        if not dest.is_dir():
            return []
        return sorted((p.name, p.read_bytes(), p.stat().st_mode & 0o777) for p in dest.iterdir())

    def test_extract_answers_match(self):
        good = {"ctxwarn": b"a\n", "bash-budget": b"b\n"}
        cases = [
            ({**good, "SHA256SUMS": sums_for(good)}, ()),
            ({"ctxwarn": b"a\n", "SHA256SUMS": sums_for({"ctxwarn": b"a\n"})}, ()),
            ({**good, "SHA256SUMS": sums_for({"ctxwarn": b"a\n"})}, ()),
            ({**good, "SHA256SUMS": sums_for({**good, "ctxwarn": b"z"})}, ()),
            (good, ()),
            ({**good, "SHA256SUMS": sums_for(good), "other": b"x"}, ()),
            ({**good, "SHA256SUMS": sums_for(good), "./ctxwarn": b"x"}, ()),
            ({**good, "SHA256SUMS": sums_for(good)}, (("ctxwarn-link", "/etc/passwd"),)),
            ({**good, "SHA256SUMS": b"  " + sums_for(good) + b"\nbad line\n"}, ()),
        ]
        for files, links in cases:
            with self.subTest(files=sorted(files), links=links):
                shell, python = self.extract_both(files, links)
                self.assertEqual(shell, python)

    def test_a_file_that_is_not_an_archive_is_rejected(self):
        archive = self.root / "hooks.tar.gz"
        archive.write_bytes(b"not a tar")
        code, _out = self.run_shell(f'prebuilt_extract "{archive}" "{self.root}/d" ctxwarn')
        assert code == 1
        assert not (self.root / "d").exists()


if __name__ == "__main__":
    unittest.main()
