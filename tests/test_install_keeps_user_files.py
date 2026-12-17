"""install.sh, update.sh and uninstall run end to end in a temp HOME that already holds the
user's own session-snapshot hook (wired as a Stop hook) and a SKILL.md from an older release."""

import json
import os
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

from test_install_without_python import FAKE_GIT, copy_checkout, git

OLD_SKILL = "---\nname: ctxGuard\n---\nAn older release of the skill.\n/cg was here\n"
USERS_HOOK = "#!/bin/sh\necho my own snapshot\n"
FAILING_TOOL = "#!/bin/sh\nexit 1\n"
QUIET_TOOL = "#!/bin/sh\nexit 0\n"


def write_tool(directory, name, body):
    path = directory / name
    path.write_text(body)
    path.chmod(0o755)


def fake_tools(directory):
    directory.mkdir(parents=True)
    write_tool(directory, "git", FAKE_GIT.replace("{real}", shutil.which("git")))
    write_tool(directory, "curl", FAILING_TOOL)
    write_tool(directory, "gh", FAILING_TOOL)
    write_tool(directory, "launchctl", QUIET_TOOL)


def commit_old_skill_first(clone):
    skill = clone / "skills/ctxGuard/SKILL.md"
    current = skill.read_text()
    skill.write_text(OLD_SKILL)
    git("commit", "-q", "-am", "old skill", cwd=clone)
    skill.write_text(current)
    git("commit", "-q", "-am", "current skill", cwd=clone)


class FullRun(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.root = Path(tempfile.mkdtemp())
        cls.clone = cls.root / "clone"
        cls.clone.mkdir()
        copy_checkout(cls.clone)
        commit_old_skill_first(cls.clone)
        cls.tools = cls.root / "tools"
        fake_tools(cls.tools)
        cls.home = cls.root / "home"
        cls.hooks = cls.home / ".claude/scripts/hooks"
        cls.settings = cls.home / ".claude/settings.json"
        cls.skill = cls.home / ".claude/skills/ctxGuard/SKILL.md"
        cls.users_hook = cls.hooks / "session-snapshot"
        cls.prepare_home()
        cls.runs = cls.run_cycle()

    @classmethod
    def tearDownClass(cls):
        shutil.rmtree(cls.root, ignore_errors=True)

    @classmethod
    def prepare_home(cls):
        cls.hooks.mkdir(parents=True)
        cls.users_hook.write_text(USERS_HOOK)
        cls.users_hook.chmod(0o755)
        cls.skill.parent.mkdir(parents=True)
        cls.skill.write_text(OLD_SKILL)
        stop = [{"hooks": [{"type": "command", "command": str(cls.users_hook)}]}]
        cls.settings.write_text(json.dumps({"hooks": {"Stop": stop}, "theme": "dark"}))

    @classmethod
    def env(cls):
        kept = {k: v for k, v in os.environ.items() if not k.startswith("CTX_GUARD_")}
        kept.pop("ZDOTDIR", None)
        return {
            **kept,
            "HOME": str(cls.home),
            "PATH": f"{cls.tools}:{os.environ['PATH']}",
            "SHELL": "/bin/bash",
            "TMPDIR": str(cls.root),
            "FAKE_CLONE_SOURCE": str(cls.clone),
            "CTX_GUARD_BUILD": "off",
            "CTX_GUARD_NO_TRAY": "1",
            "CTX_GUARD_NO_PATH": "1",
            "CTX_GUARD_REEXEC": "1",
            "CTX_GUARD_CLONE_DIR": str(cls.clone),
        }

    @classmethod
    def run_script(cls, script, *args):
        result = subprocess.run(
            ["bash", str(cls.clone / script), *args],
            capture_output=True,
            text=True,
            env=cls.env(),
            stdin=subprocess.DEVNULL,
            timeout=300,
        )
        return {
            "code": result.returncode,
            "out": result.stdout + result.stderr,
            "stop": cls.stop_commands(),
            "hook": cls.users_hook.read_text() if cls.users_hook.exists() else None,
            "skill": cls.skill.read_text() if cls.skill.exists() else None,
            "skill_backups": sorted(p.name for p in cls.skill.parent.glob("SKILL.md.bak.*"))
            if cls.skill.parent.exists()
            else [],
            "hook_backups": sorted(p.name for p in cls.hooks.glob("session-snapshot.bak.*")),
        }

    @classmethod
    def stop_commands(cls):
        hooks = json.loads(cls.settings.read_text()).get("hooks", {})
        return [hook["command"] for entry in hooks.get("Stop", []) for hook in entry["hooks"]]

    @classmethod
    def forget_the_skill_record(cls):
        cls.skill.write_text(OLD_SKILL)
        (cls.home / ".claude/context-guard/installed-skill.sha256").unlink()

    @classmethod
    def run_cycle(cls):
        runs = {"install": cls.run_script("install.sh", "--non-interactive", "--with-skill")}
        runs["reinstall"] = cls.run_script("install.sh", "--non-interactive", "--with-skill")
        cls.forget_the_skill_record()
        runs["update"] = cls.run_script("update.sh")
        runs["uninstall"] = cls.run_script("install.sh", "--uninstall")
        return runs

    def current_skill(self):
        return (self.clone / "skills/ctxGuard/SKILL.md").read_text()


class TestUserFilesAcrossInstallUpdateUninstall(FullRun):
    def test_every_step_succeeds(self):
        for name, run in self.runs.items():
            assert run["code"] == 0, (name, run["out"])

    def test_install_leaves_the_users_hook_and_its_stop_entry(self):
        for name in ("install", "reinstall"):
            run = self.runs[name]
            assert run["hook"] == USERS_HOOK, name
            assert run["stop"] == [str(self.users_hook)], name
            assert run["hook_backups"] == [], name
            assert "session-snapshot exists and is not ours; left as is" in run["out"], name

    def test_install_summary_does_not_claim_the_users_hook_was_installed(self):
        for name in ("install", "reinstall"):
            out = self.runs[name]["out"]
            assert "✓ session-snapshot" not in out, name
            assert "- session-snapshot" in out and "(your own copy, left as is)" in out, name
            assert "✓ context-guard" in out, name

    def test_update_leaves_the_users_hook_and_its_stop_entry(self):
        run = self.runs["update"]
        assert "no scripts/hooks.list" not in run["out"]
        assert run["hook"] == USERS_HOOK
        assert run["stop"] == [str(self.users_hook)]
        assert "session-snapshot: " in run["out"] and "is not ours; left as is" in run["out"]

    def test_uninstall_keeps_the_users_hook_and_its_stop_entry(self):
        run = self.runs["uninstall"]
        assert run["hook"] == USERS_HOOK
        assert run["stop"] == [str(self.users_hook)]

    def test_install_replaces_an_older_shipped_skill_without_a_backup(self):
        run = self.runs["install"]
        assert run["skill"] == self.current_skill()
        assert run["skill_backups"] == []

    def test_update_refreshes_an_unrecorded_old_skill(self):
        run = self.runs["update"]
        assert run["skill"] == self.current_skill()
        assert "skill: updated" in run["out"]

    def test_uninstall_removes_the_skill_and_puts_nothing_back(self):
        run = self.runs["uninstall"]
        assert run["skill"] is None
        assert run["skill_backups"] == []


if __name__ == "__main__":
    unittest.main()
