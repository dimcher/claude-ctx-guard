"""Checks that Claude Code really uses the Bash output bash-budget hands back.

bash-budget trims Bash output after the call through updatedToolOutput. A Claude Code version that
ignores that field would put the full output into the context without any error. So each trim is
recorded here as pending, with the spill file name (only in the trimmed text) and a probe slice
from the hidden middle (only in the full text). The next Bash call finds the result of that same call
(by tool_use_id) in the transcript tail and writes a verdict per Claude Code version. Other results
are not looked at: they may hold the same text for their own reasons, such as an earlier Read. context-guard turns its PreToolUse wrapper back on for a
version marked not honored, and keeps it on for versions older than VERIFIED_FROM.
"""

import json
import os
import re
import tempfile
import time

import ctx_guard_log

STATE_DIR = os.path.expanduser("~/.claude/context-guard")
STATE_PATH = os.path.join(STATE_DIR, "trim-check.json")
LOG_PATH = os.path.join(STATE_DIR, "log.jsonl")
VERIFIED_FROM = (2, 1, 339)
VERSION_TAIL_BYTES = 65536
RESULT_TAIL_BYTES = 1048576
PENDING_MAX = 5
PENDING_KEEP_SECONDS = 3600
PROBE_CHARS = 64
VERSION_PATTERN = re.compile(r'"version"\s*:\s*"(\d+(?:\.\d+)*)"')


def log_event(event, detail):
    ctx_guard_log.append_line(
        LOG_PATH, json.dumps({"ts": time.time(), "hook": "trim-check", "event": event, **detail})
    )


def read_tail(path, size):
    try:
        with open(path, "rb") as handle:
            handle.seek(0, os.SEEK_END)
            handle.seek(max(0, handle.tell() - size))
            return handle.read().decode("utf-8", "ignore")
    except (OSError, TypeError):
        return ""


def parse_version(text):
    try:
        return tuple(int(part) for part in text.split("."))
    except (AttributeError, ValueError):
        return None


def transcript_version(transcript):
    """Claude Code version from the newest transcript line that names one, as a string, or None."""
    found = VERSION_PATTERN.findall(read_tail(transcript, VERSION_TAIL_BYTES))
    return found[-1] if found else None


def load_state():
    try:
        with open(STATE_PATH) as handle:
            state = json.load(handle)
    except (OSError, ValueError):
        return {"pending": [], "verdicts": {}}
    if not isinstance(state, dict):
        return {"pending": [], "verdicts": {}}
    state.setdefault("pending", [])
    state.setdefault("verdicts", {})
    state["verdicts"] = trusted_verdicts(state["verdicts"])
    return state


def is_untrusted(verdict):
    """An "ignored" verdict from before results were matched by call id: it may be a false alarm."""
    return (
        isinstance(verdict, dict)
        and verdict.get("honored") is False
        and verdict.get("by_call_id") is not True
    )


def trusted_verdicts(verdicts):
    if not isinstance(verdicts, dict):
        return verdicts
    return {version: found for version, found in verdicts.items() if not is_untrusted(found)}


def save_state(state):
    os.makedirs(STATE_DIR, exist_ok=True)
    handle, temp_path = tempfile.mkstemp(dir=STATE_DIR, prefix=".trim-check.")
    with os.fdopen(handle, "w") as out:
        json.dump(state, out)
    os.replace(temp_path, STATE_PATH)


def probe_from(hidden, shown):
    """A slice of the hidden text that does not also appear in what the model was shown, or None."""
    if len(hidden) < PROBE_CHARS:
        return None
    for fraction in (0.5, 0.3, 0.7, 0.15, 0.85):
        start = int((len(hidden) - PROBE_CHARS) * fraction)
        probe = hidden[start : start + PROBE_CHARS]
        if probe.strip() and probe not in shown:
            return probe
    return None


def record_trim(transcript, call_id, spill_path, hidden, shown):
    """Remember one trim so a later call can see what reached the transcript."""
    version = transcript_version(transcript)
    if not transcript or not version or not isinstance(call_id, str) or not call_id:
        return
    with ctx_guard_log.locked(STATE_PATH):
        add_pending(new_entry(transcript, call_id, spill_path, hidden, shown, version))


def new_entry(transcript, call_id, spill_path, hidden, shown, version):
    return {
        "transcript": transcript,
        "tool_use_id": call_id,
        "spill": os.path.basename(spill_path),
        "probe": probe_from(hidden, shown),
        "version": version,
        "ts": time.time(),
    }


def add_pending(entry):
    state = load_state()
    state["pending"] = (state["pending"] + [entry])[-PENDING_MAX:]
    save_state(state)


def result_texts(transcript, call_id):
    for line in read_tail(transcript, RESULT_TAIL_BYTES).split("\n"):
        if '"tool_result"' not in line:
            continue
        try:
            content = json.loads(line).get("message", {}).get("content")
        except (ValueError, AttributeError):
            continue
        for block in content if isinstance(content, list) else []:
            if is_result_of(block, call_id):
                yield json.dumps(block.get("content"), ensure_ascii=False)


def is_result_of(block, call_id):
    return (
        isinstance(block, dict)
        and block.get("type") == "tool_result"
        and block.get("tool_use_id") == call_id
    )


def verdict_for(entry):
    """True when the trimmed text reached the transcript, False when the full text did, None when unseen."""
    probe = entry.get("probe")
    encoded_probe = json.dumps(probe, ensure_ascii=False)[1:-1] if probe else None
    for text in result_texts(entry.get("transcript"), entry["tool_use_id"]):
        if entry["spill"] in text:
            return True
        if encoded_probe and encoded_probe in text:
            return False
    return None


def settle(entry, state):
    if not entry.get("tool_use_id"):
        return True
    honored = verdict_for(entry)
    if honored is None:
        if time.time() - entry.get("ts", 0) > PENDING_KEEP_SECONDS:
            log_event("trim_check_unresolved", {"version": entry["version"]})
            return True
        return False
    previous = state["verdicts"].get(entry["version"], {}).get("honored")
    state["verdicts"][entry["version"]] = {
        "honored": honored,
        "by_call_id": True,
        "ts": time.time(),
    }
    if previous is not honored:
        log_event("trim_honored" if honored else "trim_not_honored", {"version": entry["version"]})
    return True


def check_pending():
    """Settle pending trims whose results are now in a transcript. Returns the verdicts."""
    quick = load_state()
    if not quick["pending"]:
        return quick["verdicts"]
    with ctx_guard_log.locked(STATE_PATH):
        return settle_pending()


def settle_pending():
    state = load_state()
    if not state["pending"]:
        return state["verdicts"]
    remaining = [entry for entry in state["pending"] if not settle(entry, state)]
    state["pending"] = remaining
    save_state(state)
    return state["verdicts"]


def wrapper_needed(transcript):
    """Whether the PreToolUse wrapper must stay on: unknown or old version, or trims seen ignored."""
    version = transcript_version(transcript)
    parsed = parse_version(version)
    if parsed is None:
        return True
    verdict = check_pending().get(version, {}).get("honored")
    if verdict is False:
        return True
    return verdict is not True and parsed < VERIFIED_FROM
