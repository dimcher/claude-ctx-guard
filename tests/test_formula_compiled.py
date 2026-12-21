"""The Homebrew formula builds the compiled hooks and needs no Python."""

import json
import os
import re
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
FORMULA = ROOT / "Formula" / "claude-ctx-guard.rb"
BINARIES = ROOT / "scripts" / "rust-binaries.list"

RUBY_PREAMBLE = r"""
require "pathname"
class Formula
  def self.method_missing(*_args, &_block); end
  def self.test(*_args, &_block); end
  def self.respond_to_missing?(*_args); true; end
  def opoo(message); puts "WARN #{message}"; end
end
load ARGV[0]
class ClaudeCtxGuard
  def libexec; Pathname.new(ARGV[1]); end
end
"""

RUBY_LINK_HARNESS = (
    RUBY_PREAMBLE
    + r"""
ClaudeCtxGuard.new.link_compiled(Pathname.new(ARGV[2]), Pathname.new(ARGV[3]))
"""
)

RUBY_DASHBOARD_HARNESS = (
    RUBY_PREAMBLE
    + r"""
formula = ClaudeCtxGuard.new
formula.link_hook(Pathname.new(ARGV[1]) / "dashboard", Pathname.new(ARGV[2]), {})
"""
)

RUBY_SETTINGS_HARNESS = (
    RUBY_PREAMBLE
    + r"""
formula = ClaudeCtxGuard.new
ok = formula.write_settings(Pathname.new(ARGV[2]), Pathname.new(ARGV[3]), Pathname.new(ARGV[4]))
puts(ok ? "OK" : "FAILED")
"""
)


def formula_text():
    return FORMULA.read_text()


def method_body(name):
    match = re.search(rf"^  def {name}\b.*?^  end$", formula_text(), re.M | re.S)
    assert match, name
    return match.group(0)


def listed_binaries():
    return [line for line in BINARIES.read_text().split() if line]


class TestFormulaNeedsNoPython(unittest.TestCase):
    def test_it_does_not_depend_on_python(self):
        assert not re.search(r'depends_on "python', formula_text())

    def test_it_builds_with_cargo_at_build_time_only(self):
        assert 'depends_on "rust" => :build' in formula_text()
        assert '"cargo", "build", "--release", "--locked"' in method_body("install_compiled")

    def test_it_installs_every_binary_named_in_the_shared_list(self):
        assert "scripts/rust-binaries.list" in method_body("compiled_names")
        assert "compiled_names.each" in method_body("install_compiled")

    def test_no_install_step_or_test_runs_python(self):
        for name in ("install", "post_install", "caveats", "install_compiled"):
            with self.subTest(method=name):
                assert not re.search(r"python3|python@", method_body(name))
        assert not re.search(r'system\s+"python', formula_text())

    def test_settings_are_written_after_the_binaries_are_linked(self):
        body = method_body("post_install")
        assert body.index("link_compiled(") < body.index("write_settings(")
        assert 'hooks_dir.to_s, ""' in method_body("write_settings")

    def test_the_ctx_guard_command_is_the_compiled_cli_from_the_keg(self):
        assert 'bin.install_symlink libexec/"compiled/ctx-guard-cli" => "ctx-guard"' in (
            method_body("install")
        )

    def test_the_uninstall_note_names_the_compiled_tool(self):
        assert "compiled/ctx-guard-settings --remove" in method_body("caveats")

    def test_the_settings_writer_is_in_the_shared_list(self):
        assert "ctx-guard-settings" in listed_binaries()


@unittest.skipUnless(shutil.which("ruby"), "ruby is not installed")
class TestFormulaLinksCompiled(unittest.TestCase):
    def setUp(self):
        self.root = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.root, True)
        self.keg = self.root / "Cellar/claude-ctx-guard/1.0/libexec"
        (self.keg / "compiled").mkdir(parents=True)
        for name in listed_binaries():
            (self.keg / "compiled" / name).write_text("binary\n")
        self.scripts_bin = self.root / "home/.claude/scripts/bin"
        self.scripts_bin.mkdir(parents=True)
        self.manifest = self.root / "home/.claude/context-guard/rust-binaries.sha256"

    def link(self):
        result = subprocess.run(
            [
                "ruby",
                "-e",
                RUBY_LINK_HARNESS,
                str(FORMULA),
                str(self.keg),
                str(self.scripts_bin),
                str(self.manifest),
            ],
            capture_output=True,
            text=True,
        )
        assert result.returncode == 0, result.stderr
        return result.stdout

    def test_every_listed_binary_is_linked_into_the_scripts_bin_folder(self):
        self.link()
        for name in listed_binaries():
            with self.subTest(binary=name):
                target = self.scripts_bin / name
                assert target.is_symlink()
                assert target.resolve() == (self.keg / "compiled" / name).resolve()

    def test_an_upgrade_moves_the_links_to_the_new_keg(self):
        self.link()
        self.keg = self.root / "Cellar/claude-ctx-guard/2.0/libexec"
        (self.keg / "compiled").mkdir(parents=True)
        for name in listed_binaries():
            (self.keg / "compiled" / name).write_text("binary\n")
        self.link()
        target = self.scripts_bin / "ctxwarn"
        assert target.resolve() == (self.keg / "compiled" / "ctxwarn").resolve()

    def test_a_users_own_file_is_left_alone_with_a_warning(self):
        (self.scripts_bin / "ctxwarn").write_text("mine\n")
        out = self.link()
        assert (self.scripts_bin / "ctxwarn").read_text() == "mine\n"
        assert "WARN" in out


@unittest.skipUnless(shutil.which("ruby"), "ruby is not installed")
class TestFormulaDashboardLink(unittest.TestCase):
    def setUp(self):
        self.root = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.root, True)
        self.keg = self.root / "Cellar/claude-ctx-guard/1.0/libexec"
        (self.keg / "dashboard").mkdir(parents=True)
        self.scripts = self.root / "home/.claude/scripts"
        self.scripts.mkdir(parents=True)

    def link(self):
        result = subprocess.run(
            ["ruby", "-e", RUBY_DASHBOARD_HARNESS, str(FORMULA), str(self.keg), str(self.scripts)],
            capture_output=True,
            text=True,
        )
        assert result.returncode == 0, result.stderr
        return result.stdout

    def test_the_dashboard_folder_is_linked_into_the_scripts_folder(self):
        self.link()
        target = self.scripts / "dashboard"
        assert target.is_symlink() and target.resolve() == (self.keg / "dashboard").resolve()

    def test_a_dashboard_folder_of_the_users_is_left_alone_with_a_warning(self):
        (self.scripts / "dashboard").mkdir()
        out = self.link()
        assert not (self.scripts / "dashboard").is_symlink()
        assert "WARN" in out


def settings_binary():
    candidates = [
        os.environ.get("CTX_GUARD_SETTINGS_BIN", ""),
        str(ROOT / "target/release/ctx-guard-settings"),
    ]
    cargo_target = os.environ.get("CARGO_TARGET_DIR")
    if cargo_target:
        candidates.append(str(Path(cargo_target) / "release/ctx-guard-settings"))
    return next((path for path in candidates if path and os.access(path, os.X_OK)), None)


@unittest.skipUnless(shutil.which("ruby"), "ruby is not installed")
@unittest.skipUnless(settings_binary(), "ctx-guard-settings is not built")
class TestFormulaSettingsStep(unittest.TestCase):
    def setUp(self):
        self.root = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.root, True)
        self.keg = self.root / "Cellar/claude-ctx-guard/1.0/libexec"
        (self.keg / "compiled").mkdir(parents=True)
        (self.keg / "compiled/ctx-guard-settings").symlink_to(settings_binary())
        (self.keg / "hooks").mkdir()
        self.home = self.root / "home"
        self.hooks = self.home / ".claude/scripts/hooks"
        self.hooks.mkdir(parents=True)
        self.settings = self.home / ".claude/settings.json"
        self.manifest = self.home / ".claude/context-guard/installed-hooks.sha256"

    def run_step(self):
        env = {**os.environ, "HOME": str(self.home)}
        result = subprocess.run(
            [
                "ruby",
                "-e",
                RUBY_SETTINGS_HARNESS,
                str(FORMULA),
                str(self.keg),
                str(self.settings),
                str(self.hooks),
                str(self.manifest),
            ],
            capture_output=True,
            text=True,
            env=env,
        )
        assert result.returncode == 0, result.stderr
        assert "OK" in result.stdout, result.stdout
        return json.loads(self.settings.read_text())

    def commands(self, settings):
        return [
            hook["command"]
            for entries in settings["hooks"].values()
            for entry in entries
            for hook in entry["hooks"]
        ]

    def python_wired_settings(self):
        script = f"{self.hooks}/ctxwarn"
        command = f"[ -f {script} ] || exit 0; exec /opt/homebrew/bin/python3 -S {script}"
        entry = {"hooks": [{"type": "command", "command": command, "timeout": 15}]}
        self.settings.write_text(json.dumps({"hooks": {"UserPromptSubmit": [entry]}}))

    def test_a_python_wired_settings_file_ends_with_compiled_commands_only(self):
        self.python_wired_settings()
        commands = self.commands(self.run_step())
        assert not any("python" in command for command in commands)
        assert sum("scripts/bin/ctxwarn" in command for command in commands) == 1
        assert len(commands) == 9

    def test_a_second_run_changes_nothing(self):
        self.python_wired_settings()
        first = self.run_step()
        assert self.run_step() == first

    def test_a_hook_file_of_the_users_stays_unwired(self):
        (self.keg / "hooks/ctxwarn").write_text("shipped\n")
        (self.hooks / "ctxwarn").write_text("my own script\n")
        commands = self.commands(self.run_step())
        assert not any("scripts/bin/ctxwarn" in command for command in commands)


if __name__ == "__main__":
    unittest.main()
