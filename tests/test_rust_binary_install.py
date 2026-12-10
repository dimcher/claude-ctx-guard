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
import tarfile
import subprocess
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).parent.parent
HELPERS = ROOT / "scripts/rust-binaries.sh"
LOGGERS = 'info() { echo "INFO $*"; }\nok() { echo "OK $*"; }\nwarn() { echo "WARN $*"; }\n'


def listed_binaries():
    return tuple((ROOT / "scripts/rust-binaries.list").read_text().split())


BINARIES = listed_binaries()
MACOS_ONLY = ("idle-compact",)
LINUX_BINARIES = tuple(name for name in BINARIES if name not in MACOS_ONLY)


IDLE_COMPACT_SKIP_LOG = ('mkdir -p "$HOME/.claude/context-guard"\n'
                         'echo \'{"ts": 1, "hook": "idle-compact", "result": "skipped", "tokens": 0}\' '
                         '>> "$HOME/.claude/context-guard/log.jsonl"\n')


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
  "auth status") exit "${FAKE_GH_AUTH:-1}" ;;
  "attestation verify") exit "${FAKE_GH_VERIFY:-1}" ;;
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
        return (f'rust_cargo_available() {{ return 0; }}\n'
                f'rust_build_binary() {{ case " {failing} " in *" $1 "*) return 1 ;; esac; }}\n')

    def key_stub(self):
        return f'rust_content_key() {{ echo "{self.key}"; }}\n' if self.key else ""

    def run_helpers(self, calls, cargo=True):
        prelude = (f'HOME="{self.home}"\nBIN_DIR="$HOME/.claude/scripts/bin"\nCLONE_DIR="{self.clone}"\n'
                   f'export PATH="{self.fakes}:$PATH" FAKE_SERVER="{self.server}"\n')
        script = ("set -euo pipefail\n" + LOGGERS + prelude + f'source "{HELPERS}"\n'
                  + self.build_stub(cargo) + self.key_stub() + calls)
        env = {**os.environ, **self.env}
        result = subprocess.run(["bash", "-c", script], capture_output=True, text=True, env=env)
        self.assertEqual(result.returncode, 0, result.stderr + result.stdout)
        return result.stdout + result.stderr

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



class BinaryInstallCase(BinaryInstallHarness):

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
        (self.state_dir / "rust-binaries.key").write_text("0123456789abcdef\n")
        (self.bin_dir / "bash-budget").write_text("edited by the user\n")
        out = self.uninstall()
        self.assertFalse((self.state_dir / "rust-binaries.key").exists())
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


SKIPPING_IDLE_COMPACT = '#!/bin/sh\ncat >/dev/null\n' + IDLE_COMPACT_SKIP_LOG
SKIPPING_IDLE_COMPACT_UNLESS_OFF = SKIPPING_IDLE_COMPACT.replace("cat >/dev/null\n", 'cat >/dev/null\n[ "$IDLE_COMPACT" = off ] && exit 0\n')
CLAIMING_IDLE_COMPACT = SKIPPING_IDLE_COMPACT + 'echo {} > "$HOME/.claude/context-guard/idle-compact.json"\n'


class TestIdleCompactSmoke(unittest.TestCase):
    """idle-compact must log a skip for a bare idle payload; exiting 0 alone proves too little."""

    def setUp(self):
        self.root = Path(tempfile.mkdtemp())

    def tearDown(self):
        shutil.rmtree(self.root, ignore_errors=True)

    def passes(self, body, env=None):
        candidate = self.root / "idle-compact"
        candidate.write_text(body)
        candidate.chmod(0o755)
        script = f'source "{HELPERS}"\nrust_smoke_test idle-compact "{candidate}"\n'
        return subprocess.run(["bash", "-c", script], capture_output=True, env={**os.environ, **(env or {})}).returncode == 0

    def test_the_users_idle_compact_switch_does_not_fail_a_good_binary(self):
        self.assertTrue(self.passes(SKIPPING_IDLE_COMPACT_UNLESS_OFF, {"IDLE_COMPACT": "off"}))

    def test_a_binary_that_logs_a_skip_passes(self):
        self.assertTrue(self.passes(SKIPPING_IDLE_COMPACT))

    def test_a_binary_that_exits_0_without_logging_fails(self):
        self.assertFalse(self.passes(fake_binary("bash-budget", "new")))

    def test_a_binary_that_claims_the_session_fails(self):
        self.assertFalse(self.passes(CLAIMING_IDLE_COMPACT))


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
    return "".join(f"{hashlib.sha256(data).hexdigest()}  {name}\n" for name, data in files.items()).encode()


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
        self.assertFalse((self.server / "requests.log").exists())
        self.assertNotIn("prebuilt", set(self.versions().values()))

    def test_linux_installs_the_asset_built_for_its_cpu(self):
        for machine, platform in (("x86_64", "linux-x86_64"), ("aarch64", "linux-aarch64")):
            with self.subTest(machine=machine):
                shutil.rmtree(self.bin_dir, ignore_errors=True)
                self.pretend_system("Linux", machine)
                self.platform = platform
                self.publish(self.prebuilt_files(names=LINUX_BINARIES))
                self.refresh(cargo=False)
                self.assertEqual(self.versions(), dict.fromkeys(LINUX_BINARIES, "prebuilt"))

    def test_linux_does_not_take_the_macos_asset(self):
        self.publish()
        self.pretend_system("Linux", "x86_64")
        self.refresh(cargo=False)
        self.assertEqual(self.installed(), [])

    def asset_name(self, key=None):
        return f"ctx-guard-bin-{key or self.KEY}-{self.platform}.tar.gz"

    def prebuilt_files(self, broken=(), names=BINARIES):
        return {name: fake_binary(name, "prebuilt", 1 if name in broken else 0).encode() for name in names}

    def publish(self, files=None, sums=None, links=(), key=None, url_prefix=ASSET_PREFIX):
        files = self.prebuilt_files() if files is None else files
        archive = {**files, "SHA256SUMS": sums if sums is not None else sums_for(files)}
        name = self.asset_name(key)
        (self.server / "assets" / name).write_bytes(tar_bytes(archive, links))
        release = {"tag_name": "v1.000.0", "draft": False, "prerelease": False,
                   "assets": [{"name": name, "browser_download_url": url_prefix + name}]}
        (self.server / "releases.json").write_text(json.dumps([release]))

    def requests(self):
        log = self.server / "requests.log"
        return log.read_text().splitlines() if log.exists() else []

    def versions(self):
        return {name: self.version_of(name).split()[-1] for name in self.installed()}

    def test_prebuilt_hooks_are_installed_without_cargo(self):
        self.publish()
        self.refresh(cargo=False)
        self.assertEqual(set(self.versions().values()), {"prebuilt"})
        self.assertEqual(self.manifest_names(), sorted(BINARIES))
        self.assertEqual((self.state_dir / "rust-binaries.key").read_text().strip(), self.KEY)
        self.assertEqual(self.leftovers(), [])

    def test_prebuilt_hooks_win_over_cargo(self):
        self.publish()
        self.refresh()
        self.assertEqual(set(self.versions().values()), {"prebuilt"})

    def test_a_release_without_this_key_falls_back_to_cargo(self):
        self.publish(key="ffffffffffffffff")
        out = self.refresh()
        self.assertIn("No release has prebuilt hooks", out)
        self.assertEqual(set(self.versions().values()), {"new"})

    def test_a_bad_checksum_rejects_the_archive(self):
        files = self.prebuilt_files()
        self.publish(files=files, sums=sums_for({**files, "bash-budget": b"other"}))
        out = self.refresh()
        self.assertIn("archive was rejected", out)
        self.assertEqual(set(self.versions().values()), {"new"})

    def test_a_missing_checksum_rejects_the_archive(self):
        files = self.prebuilt_files()
        self.publish(files=files, sums=sums_for({k: v for k, v in files.items() if k != "ctxwarn"}))
        self.refresh()
        self.assertEqual(set(self.versions().values()), {"new"})

    def test_a_symlink_in_the_archive_rejects_it(self):
        self.publish(links=[("bash-budget-link", "/etc/passwd")])
        out = self.refresh(cargo=False)
        self.assertIn("archive was rejected", out)
        self.assertEqual(self.installed(), [])

    def test_a_path_in_the_archive_rejects_it(self):
        files = {**self.prebuilt_files(), "../escape": b"x"}
        self.publish(files=files)
        self.refresh(cargo=False)
        self.assertEqual(self.installed(), [])
        self.assertFalse((self.root / "escape").exists())

    def test_a_prebuilt_hook_that_does_not_run_here_is_built_from_source(self):
        self.publish(files=self.prebuilt_files(broken=("output-budget",)))
        out = self.refresh()
        self.assertIn("prebuilt output-budget failed its start-up check", out)
        self.assertEqual(self.versions()["output-budget"], "new")
        self.assertEqual(self.versions()["bash-budget"], "prebuilt")

    def test_a_prebuilt_hook_that_does_not_run_and_no_cargo_leaves_python(self):
        self.publish(files=self.prebuilt_files(broken=("output-budget",)))
        self.refresh(cargo=False)
        self.assertNotIn("output-budget", self.installed())
        self.assertNotIn("output-budget", self.manifest_names())

    def test_a_download_link_outside_the_repo_is_not_used(self):
        self.publish(url_prefix="https://example.com/")
        self.refresh(cargo=False)
        self.assertEqual(self.installed(), [])

    def test_a_failed_provenance_check_rejects_the_archive(self):
        self.publish()
        self.env = {"FAKE_GH_AUTH": "0", "FAKE_GH_VERIFY": "1"}
        out = self.refresh()
        self.assertIn("provenance check", out)
        self.assertEqual(set(self.versions().values()), {"new"})

    def test_a_passed_provenance_check_keeps_the_archive(self):
        self.publish()
        self.env = {"FAKE_GH_AUTH": "0", "FAKE_GH_VERIFY": "0"}
        self.refresh(cargo=False)
        self.assertEqual(set(self.versions().values()), {"prebuilt"})

    def test_without_cargo_or_asset_hooks_for_the_same_sources_are_kept(self):
        self.refresh()
        out = self.refresh(cargo=False)
        self.assertIn("already up to date", out)
        self.assertEqual(self.stale_files(), [])
        self.assertEqual(self.manifest_names(), sorted(BINARIES))

    def test_without_cargo_or_asset_hooks_for_other_sources_are_moved_aside(self):
        self.refresh()
        self.key = "fedcba9876543210"
        self.refresh(cargo=False)
        self.assertEqual(self.stale_files(), sorted(BINARIES))
        self.assertEqual(self.manifest_names(), [])

    def test_build_source_never_downloads(self):
        self.publish()
        self.env = {"CTX_GUARD_BUILD": "source"}
        self.refresh()
        self.assertEqual(self.requests(), [])
        self.assertEqual(set(self.versions().values()), {"new"})

    def test_build_prebuilt_never_runs_cargo(self):
        self.env = {"CTX_GUARD_BUILD": "prebuilt"}
        self.refresh()
        self.assertEqual(self.installed(), [])

    def test_build_off_moves_our_hooks_aside(self):
        self.refresh()
        log = self.server / "requests.log"
        if log.exists():
            log.unlink()
        self.env = {"CTX_GUARD_BUILD": "off"}
        self.refresh()
        self.assertEqual(self.stale_files(), sorted(BINARIES))
        self.assertEqual(self.requests(), [])

    def test_an_unknown_build_value_warns_and_tries_both(self):
        self.publish()
        self.env = {"CTX_GUARD_BUILD": "fast"}
        out = self.refresh()
        self.assertIn("CTX_GUARD_BUILD=fast", out)
        self.assertEqual(set(self.versions().values()), {"prebuilt"})

    def test_every_download_is_https_only(self):
        self.publish()
        self.refresh()
        self.assertEqual(len(self.requests()), 2)
        self.assertTrue(all("--proto =https" in line for line in self.requests()))


class TestPlatformBinaries(unittest.TestCase):
    """idle-compact drives iTerm2, so the Linux installs and assets leave it out."""

    def runs_here(self, system, binary):
        fakes = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, fakes, ignore_errors=True)
        (fakes / "uname").write_text(f'#!/bin/sh\ncase "$1" in -m) echo x86_64 ;; *) echo {system} ;; esac\n')
        (fakes / "uname").chmod(0o755)
        script = f'export PATH="{fakes}:$PATH"\nsource "{HELPERS}"\nrust_runs_here {binary}\n'
        return subprocess.run(["bash", "-c", script], capture_output=True).returncode == 0

    def test_idle_compact_is_macos_only(self):
        self.assertTrue(self.runs_here("Darwin", "idle-compact"))
        self.assertFalse(self.runs_here("Linux", "idle-compact"))

    def test_the_other_hooks_run_on_linux(self):
        for binary in LINUX_BINARIES:
            with self.subTest(binary=binary):
                self.assertTrue(self.runs_here("Linux", binary))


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
        key = lambda: subprocess.run([str(ROOT / "scripts/rust-key.sh"), str(repo)], capture_output=True,
                                     text=True, check=True).stdout.strip()
        first = key()
        (repo / "README.md").write_text("docs\n")
        subprocess.run(git + ["add", "-A"], check=True)
        subprocess.run(git + ["commit", "-qm", "docs"], check=True)
        self.assertEqual(key(), first)
        (repo / "rust/a.rs").write_text("fn b() {}\n")
        subprocess.run(git + ["commit", "-qam", "code"], check=True)
        self.assertNotEqual(key(), first)
        self.assertRegex(first, r"^[0-9a-f]{16}$")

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
        for path, text in (("scripts/rust-binaries.list", "ctxwarn\nidle-compact\n"), ("scripts/package-prebuilt.sh", "# v2\n")):
            (repo / path).write_text(text)
            subprocess.run(git + ["commit", "-qam", path], check=True)
            keys.append(self.key_of(repo))
        self.assertEqual(len(set(keys)), 3)

    def key_of(self, repo):
        return subprocess.run([str(ROOT / "scripts/rust-key.sh"), str(repo)], capture_output=True,
                              text=True, check=True).stdout.strip()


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
        return subprocess.run(["bash", "-c", script], env={**os.environ, "HOME": str(home)}).returncode == 0

    def current_key(self):
        return subprocess.run([str(ROOT / "scripts/rust-key.sh"), str(ROOT)], capture_output=True,
                              text=True, check=True).stdout.strip()

    def test_a_new_install_counts_as_changed(self):
        self.assertTrue(self.sources_changed(None))

    def test_an_older_key_counts_as_changed(self):
        self.assertTrue(self.sources_changed("0000000000000000"))

    def test_the_same_key_is_up_to_date(self):
        self.assertFalse(self.sources_changed(self.current_key()))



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
        return subprocess.run([shutil.which("bash"), "-c", script], capture_output=True, env=env).returncode == 0

    def add_fake_timeout(self):
        marker = self.root / "timeout-used"
        fake = self.tools / "timeout"
        fake.write_text(f'#!/bin/sh\necho "$1" > "{marker}"\nshift\nexec "$@"\n')
        fake.chmod(0o755)
        return marker

    def test_perl_outside_the_clean_path_still_passes(self):
        link_tools(self.tools, ("perl",))
        self.assertTrue(self.smoke_passes())

    def test_without_perl_timeout_is_used(self):
        marker = self.add_fake_timeout()
        self.assertTrue(self.smoke_passes())
        self.assertEqual(marker.read_text().strip(), "10")

    def test_without_perl_or_timeout_the_binary_runs_without_a_limit(self):
        self.assertTrue(self.smoke_passes())

    def test_a_failing_binary_still_fails_without_perl(self):
        self.candidate.write_text("#!/bin/sh\nexit 3\n")
        self.assertFalse(self.smoke_passes())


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
        result = subprocess.run([shutil.which("bash"), "-c", script], capture_output=True, text=True, env=env, cwd=cwd)
        self.assertEqual(result.returncode, 0, result.stderr)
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
        self.assertEqual(self.file_sha(self.with_shasum), expected)
        self.assertEqual(self.file_sha(self.without_shasum), expected)

    def test_sha_tool_uses_sha256sum_when_shasum_is_missing(self):
        script = f'BIN_DIR=/nowhere\nsource "{HELPERS}"\nrust_sha_tool "{self.data}"\n'
        self.assertEqual(self.run_bash(script, self.without_shasum), self.run_bash(script, self.with_shasum))

    def test_content_key_matches_without_shasum(self):
        repo = self.make_repo()
        script = f'"{ROOT / "scripts/rust-key.sh"}" "{repo}"\n'
        expected = self.run_bash(script, self.with_shasum)
        self.assertEqual(len(expected), 16)
        self.assertEqual(self.run_bash(script, self.without_shasum), expected)


if __name__ == "__main__":
    unittest.main()
