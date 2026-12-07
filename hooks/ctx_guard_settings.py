"""Merges the claude-ctx-guard hook entries into a Claude Code settings.json.

Usage: ctx_guard_settings.py <settings.json> <hooks-dir> <python>
Entries that already point at our hooks are replaced, so running it again changes nothing.
"""
import json
import sys

OUR_MARKERS = ("context-guard", "ctxwarn", "idle-compact")

HOOK_SPECS = (
    ("PreToolUse", "Bash|Read", "context-guard", 30),
    ("SessionStart", "compact", "context-guard", 15),
    ("UserPromptSubmit", None, "ctxwarn", 15),
    ("Notification", "idle_prompt", "idle-compact", 15),
)


def load_settings(path):
    try:
        with open(path) as handle:
            settings = json.load(handle)
    except (OSError, ValueError):
        return {}
    return settings if isinstance(settings, dict) else {}


def build_entry(spec, hooks_dir, python):
    _event, matcher, script, timeout = spec
    entry = {}
    if matcher:
        entry["matcher"] = matcher
    command = {"type": "command", "command": f"{python} {hooks_dir}/{script}", "timeout": timeout}
    entry["hooks"] = [command]
    return entry


def is_ours(hook):
    return any(marker in hook.get("command", "") for marker in OUR_MARKERS)


def without_our_hooks(entries):
    kept_entries = []
    for entry in entries:
        kept = [hook for hook in entry.get("hooks", []) if not is_ours(hook)]
        if kept:
            entry["hooks"] = kept
            kept_entries.append(entry)
    return kept_entries


def merge_hooks(settings, hooks_dir, python):
    hooks = settings.setdefault("hooks", {})
    for spec in HOOK_SPECS:
        event = spec[0]
        hooks[event] = without_our_hooks(hooks.get(event, [])) + [build_entry(spec, hooks_dir, python)]
    return settings


def write_settings(path, settings):
    with open(path, "w") as handle:
        json.dump(settings, handle, indent=2)
        handle.write("\n")


def main(argv):
    path, hooks_dir, python = argv[1:4]
    write_settings(path, merge_hooks(load_settings(path), hooks_dir, python))


if __name__ == "__main__":
    main(sys.argv)
