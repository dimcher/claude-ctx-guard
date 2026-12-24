"""The component diagram in dashboard/src/techTab.ts must name exactly the hooks in scripts/hooks.list."""

import re
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
HOOK_LIST = ROOT / "scripts" / "hooks.list"
TECH_TAB = ROOT / "dashboard" / "src" / "techTab.ts"


def listed_hooks():
    names = set()
    for line in HOOK_LIST.read_text().splitlines():
        if line.strip() and not line.startswith("#"):
            kind, name = line.split()
            if kind == "hook":
                names.add(name)
    return names


def diagram_hooks():
    block = re.search(r"HOOK_GROUPS[^=]*=\s*\[(.*?)\n\];", TECH_TAB.read_text(), re.S)
    assert block, "HOOK_GROUPS constant not found in techTab.ts"
    names = set()
    for group in re.findall(r"hooks:\s*\[(.*?)\]", block.group(1), re.S):
        names.update(re.findall(r"'([^']+)'", group))
    return names


class TestTechTabComponents(unittest.TestCase):
    def test_every_listed_hook_is_in_the_diagram(self):
        assert listed_hooks() - diagram_hooks() == set()

    def test_every_diagram_hook_is_in_the_list(self):
        assert diagram_hooks() - listed_hooks() == set()


if __name__ == "__main__":
    unittest.main()
