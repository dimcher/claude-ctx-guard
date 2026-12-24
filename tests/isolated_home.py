import os
import shutil
import tempfile
from unittest.mock import patch

HOOK_ENV_PREFIXES = (
    "IDLE_COMPACT",
    "CTXWARN",
    "CONTEXT_GUARD",
    "BASH_BUDGET",
    "OUTPUT_BUDGET",
    "CLAUDE_CODE_AUTO_COMPACT_WINDOW",
    "BASH_MAX_OUTPUT_LENGTH",
)


class IsolatedHome:
    """Points HOME at a temp dir and clears hook env vars so tests never touch the real state dir."""

    def __init__(self):
        self.home = tempfile.mkdtemp()
        env = {"HOME": self.home}
        if os.name == "nt":
            # expanduser reads USERPROFILE on Windows, not HOME.
            env["USERPROFILE"] = self.home
        self.patcher = patch.dict(os.environ, env)

    def start(self):
        self.patcher.start()
        for name in [n for n in os.environ if n.startswith(HOOK_ENV_PREFIXES)]:
            del os.environ[name]

    def stop(self):
        self.patcher.stop()
        shutil.rmtree(self.home, ignore_errors=True)
