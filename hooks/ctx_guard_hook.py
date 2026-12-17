"""Small pieces every claude-ctx-guard hook reads the same way: the CONTEXT_GUARD switch, integer
settings from the environment and the spill folder clean-up. The compiled hooks do the same."""

import os
import time

SPILL_KEEP_SECONDS = 3 * 24 * 3600


def context_guard_off():
    """CONTEXT_GUARD=off, in any case and with spaces around it, turns off context-guard, bash-budget and output-budget."""
    return os.environ.get("CONTEXT_GUARD", "").strip().lower() == "off"


I64_MIN = -(2**63)
I64_MAX = 2**63 - 1


def ascii_int(text):
    """int(text) for ASCII text only, or None. Python's int() also reads digits from other scripts, the compiled hooks do not."""
    stripped = text.strip()
    if not stripped.isascii():
        return None
    try:
        value = int(stripped)
    except ValueError:
        return None
    return value if I64_MIN <= value <= I64_MAX else None


def env_int(name, default):
    """An integer from the environment; a missing or invalid value gives the default."""
    value = ascii_int(os.environ.get(name, ""))
    return default if value is None else value


def remove_if_older(path, cutoff):
    try:
        if os.path.getmtime(path) < cutoff:
            os.remove(path)
    except OSError:
        pass


def prune_spill(spill_dir, keep_seconds=SPILL_KEEP_SECONDS):
    """Removes spill files older than keep_seconds. A folder that cannot be listed is left alone."""
    cutoff = time.time() - keep_seconds
    try:
        names = os.listdir(spill_dir)
    except OSError:
        return
    for name in names:
        remove_if_older(os.path.join(spill_dir, name), cutoff)
