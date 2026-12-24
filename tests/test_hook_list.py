"""scripts/hooks.list is the one list of hook files; the Homebrew formula must name the same ones."""

import hashlib
import re
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
HOOK_LIST = ROOT / "scripts" / "hooks.list"
FORMULA = ROOT / "Formula" / "claude-ctx-guard.rb"
KINDS = ("module", "hook", "tool")
SHIPPED_SKILLS = ROOT / "scripts" / "shipped-skills.sha256"
SKILL = ROOT / "skills" / "ctxGuard" / "SKILL.md"


def listed():
    entries = {kind: [] for kind in KINDS}
    for line in HOOK_LIST.read_text().splitlines():
        if line.strip() and not line.startswith("#"):
            kind, name = line.split()
            entries[kind].append(name)
    return entries


def formula_words(constant):
    match = re.search(rf"^\s*{constant} = %w\[(.*?)\]", FORMULA.read_text(), re.M | re.S)
    return match.group(1).split()


class TestHookList(unittest.TestCase):
    def test_every_line_has_a_known_kind_and_one_name(self):
        for line in HOOK_LIST.read_text().splitlines():
            if line.strip() and not line.startswith("#"):
                with self.subTest(line=line):
                    kind, _name = line.split()
                    assert kind in KINDS

    def test_no_name_is_listed_twice(self):
        names = [name for names in listed().values() for name in names]
        assert len(names) == len(set(names))

    def test_every_hook_and_tool_is_in_the_repo(self):
        entries = listed()
        missing = [
            n for n in entries["hook"] + entries["tool"] if not (ROOT / "hooks" / n).is_file()
        ]
        assert missing == []

    def test_modules_end_in_py_and_scripts_do_not(self):
        entries = listed()
        assert all(name.endswith(".py") for name in entries["module"])
        assert not [n for n in entries["hook"] + entries["tool"] if n.endswith(".py")]

    def test_the_formula_installs_the_same_modules(self):
        assert formula_words("HOOK_MODULES") == listed()["module"]

    def test_the_formula_installs_the_same_hooks(self):
        assert formula_words("HOOK_SCRIPTS") == listed()["hook"]

    def test_the_formula_installs_the_same_tools(self):
        assert formula_words("HOOK_TOOLS") == listed()["tool"]

    def test_install_and_update_read_the_list_instead_of_their_own(self):
        for script in ("install.sh", "update.sh"):
            text = (ROOT / script).read_text()
            with self.subTest(script=script):
                assert "scripts/hooks.list" in text
                assert "ctx_guard_compact_points.py" not in text


def shipped_skill_shas():
    lines = SHIPPED_SKILLS.read_text().splitlines()
    return [line.split()[0] for line in lines if line.strip() and not line.startswith("#")]


class TestShippedSkillList(unittest.TestCase):
    def test_the_current_skill_is_listed(self):
        assert hashlib.sha256(SKILL.read_bytes()).hexdigest() in shipped_skill_shas()

    def test_every_line_is_a_sha256(self):
        for sha in shipped_skill_shas():
            assert re.fullmatch(r"[0-9a-f]{64}", sha), sha

    def test_the_formula_ships_the_list_next_to_the_skill(self):
        assert '"scripts/shipped-skills.sha256"' in FORMULA.read_text()


if __name__ == "__main__":
    unittest.main()
