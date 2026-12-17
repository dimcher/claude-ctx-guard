"""Reads token usage from Claude Code transcript lines, the same way in every hook.

Only main-thread model calls count: a sidechain line belongs to a subagent's context, and a
`<synthetic>` message is written by Claude Code itself with all-zero usage. A count that is not a
finite number reads as 0 and a float is cut toward zero, as the compiled hooks read them.
"""

import json
import math
import sys

I64_MIN, I64_MAX = -(2**63), 2**63 - 1
USAGE_KEYS = ("input_tokens", "cache_creation_input_tokens", "cache_read_input_tokens")
SYNTHETIC_MODEL = "<synthetic>"


def clamp_i64(value):
    return max(I64_MIN, min(I64_MAX, value))


def token_count(mapping, key):
    value = mapping.get(key)
    if isinstance(value, bool) or not isinstance(value, (int, float)):
        return 0
    if isinstance(value, int) and abs(value) > sys.float_info.max:
        return 0
    if isinstance(value, float) and not math.isfinite(value):
        return 0
    return clamp_i64(int(value))


def context_size(usage):
    return clamp_i64(sum(token_count(usage, key) for key in USAGE_KEYS))


def parse_entry(line):
    """The JSON object on a transcript line, or None for anything else."""
    try:
        entry = json.loads(line)
    except ValueError:
        return None
    return entry if isinstance(entry, dict) else None


def is_compact_boundary(entry):
    """True for the system line Claude Code writes where a compact happened."""
    return entry.get("type") == "system" and entry.get("subtype") == "compact_boundary"


def message_of(entry):
    message = entry.get("message") if isinstance(entry, dict) else None
    return message if isinstance(message, dict) else None


def is_main_thread_call(entry, message):
    return not entry.get("isSidechain") and message.get("model") != SYNTHETIC_MODEL


def main_thread_usage(entry):
    """The usage block of a main-thread model call, or None."""
    message = message_of(entry)
    if message is None:
        return None
    usage = message.get("usage")
    if not isinstance(usage, dict) or not usage or not is_main_thread_call(entry, message):
        return None
    return usage


def usage_total(entry):
    """Context size of a main-thread call: input plus cache read plus cache write. None for any other line or a zero total."""
    usage = main_thread_usage(entry)
    return (context_size(usage) or None) if usage else None


def cache_hit_ratio(entry):
    usage = main_thread_usage(entry)
    total = context_size(usage) if usage else 0
    return token_count(usage, "cache_read_input_tokens") / total if total else 0.0


def cache_creation_counts(entry):
    """(1-hour writes, 5-minute writes) from the call's cache_creation block."""
    usage = (message_of(entry) or {}).get("usage")
    creation = usage.get("cache_creation") if isinstance(usage, dict) else None
    if not isinstance(creation, dict):
        return 0, 0
    return token_count(creation, "ephemeral_1h_input_tokens"), token_count(
        creation, "ephemeral_5m_input_tokens"
    )
