"""Learns where Claude Code compacts by itself, from the compacts this machine has seen.

context-guard calls record() at SessionStart after a compact. Only automatic compacts count; their
preTokens is where Claude Code's own trigger fired. Samples are kept per CLAUDE_CODE_AUTO_COMPACT_WINDOW
value, because changing the window moves the trigger. learned_trigger() returns a low percentile of
the recent samples: compacts sometimes fire late, so the low end is the one idle-compact must stay under.
"""

import json
import os
import tempfile
import time

import ctx_guard_log

STATE_DIR = os.path.expanduser("~/.claude/context-guard")
POINTS_PATH = os.path.join(STATE_DIR, "compact-points.json")
TRANSCRIPT_TAIL_BYTES = 262144
KEEP_SAMPLES = 20
MIN_SAMPLES = 3
LOW_PERCENTILE = 0.1
MIN_PLAUSIBLE_TOKENS = 20000


def window_key():
    """The window setting the samples belong to; 'default' when CLAUDE_CODE_AUTO_COMPACT_WINDOW is unset."""
    raw = os.environ.get("CLAUDE_CODE_AUTO_COMPACT_WINDOW", "").strip()
    return raw if raw.isdigit() else "default"


def load_points():
    try:
        with open(POINTS_PATH) as handle:
            points = json.load(handle)
    except (OSError, ValueError):
        return {}
    return points if isinstance(points, dict) else {}


def save_points(points):
    os.makedirs(STATE_DIR, exist_ok=True)
    handle, temp_path = tempfile.mkstemp(dir=STATE_DIR, prefix=".compact-points.")
    with os.fdopen(handle, "w") as out:
        json.dump(points, out)
    os.replace(temp_path, POINTS_PATH)


def read_tail(path, size):
    with open(path, "rb") as handle:
        handle.seek(0, os.SEEK_END)
        handle.seek(max(0, handle.tell() - size))
        return handle.read().decode("utf-8", "ignore")


def last_auto_compact(transcript):
    """(uuid, preTokens) of the newest automatic compact_boundary in the transcript tail, or None."""
    found = None
    for line in read_tail(transcript, TRANSCRIPT_TAIL_BYTES).split("\n"):
        if '"compact_boundary"' not in line:
            continue
        try:
            entry = json.loads(line)
        except ValueError:
            continue
        meta = entry.get("compactMetadata") or {}
        tokens = meta.get("preTokens")
        if (
            meta.get("trigger") == "auto"
            and isinstance(tokens, int)
            and tokens >= MIN_PLAUSIBLE_TOKENS
        ):
            found = (entry.get("uuid") or str(tokens), tokens)
    return found


def record(transcript):
    """Add the newest automatic compact to the samples for the current window. Returns the tokens or None."""
    if not transcript or not os.path.isfile(transcript):
        return None
    found = last_auto_compact(transcript)
    if not found:
        return None
    with ctx_guard_log.locked(POINTS_PATH):
        return add_sample(*found)


def add_sample(uuid, tokens):
    points = load_points()
    samples = points.get(window_key(), [])
    if any(sample.get("id") == uuid for sample in samples):
        return None
    points[window_key()] = (samples + [{"id": uuid, "tokens": tokens, "ts": time.time()}])[
        -KEEP_SAMPLES:
    ]
    save_points(points)
    return tokens


def low_percentile(values):
    ordered = sorted(values)
    return ordered[int(LOW_PERCENTILE * (len(ordered) - 1))]


def learned_trigger():
    """Low percentile of the recorded compact points for the current window, or None with too few samples."""
    samples = load_points().get(window_key(), [])
    tokens = [
        sample["tokens"]
        for sample in samples
        if isinstance(sample, dict) and isinstance(sample.get("tokens"), int)
    ]
    return low_percentile(tokens) if len(tokens) >= MIN_SAMPLES else None
