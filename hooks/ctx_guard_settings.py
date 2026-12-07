"""Merges the claude-ctx-guard hook entries into a Claude Code settings.json.

Usage: ctx_guard_settings.py <settings.json> <hooks-dir> <python>
       ctx_guard_settings.py --remove <settings.json>
Entries that already point at our hooks are replaced, so running it again changes nothing.
"""
import json
import os
import sys

OUR_SCRIPTS = ("context-guard", "ctxwarn", "idle-compact")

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


def command_basename(hook):
    command = hook.get("command", "")
    tokens = command.split() if isinstance(command, str) else []
    return os.path.basename(tokens[-1]) if tokens else ""


def is_ours(hook):
    return isinstance(hook, dict) and command_basename(hook) in OUR_SCRIPTS


def without_our_hooks_in_entry(entry):
    if not isinstance(entry, dict) or not isinstance(entry.get("hooks"), list):
        return entry
    kept = [hook for hook in entry["hooks"] if not is_ours(hook)]
    if not kept:
        return None
    entry["hooks"] = kept
    return entry


def without_our_hooks(entries):
    cleaned = (without_our_hooks_in_entry(entry) for entry in entries)
    return [entry for entry in cleaned if entry is not None]


def hooks_section(settings):
    hooks = settings.setdefault("hooks", {})
    return hooks if isinstance(hooks, dict) else None


def merge_event(hooks, spec, hooks_dir, python):
    event = spec[0]
    existing = hooks.get(event, [])
    if not isinstance(existing, list):
        return
    hooks[event] = without_our_hooks(existing) + [build_entry(spec, hooks_dir, python)]


def merge_hooks(settings, hooks_dir, python):
    hooks = hooks_section(settings)
    if hooks is None:
        return settings
    for spec in HOOK_SPECS:
        merge_event(hooks, spec, hooks_dir, python)
    return settings


def remove_event(hooks, event):
    entries = hooks[event]
    if not isinstance(entries, list):
        return
    kept = without_our_hooks(entries)
    if kept:
        hooks[event] = kept
    else:
        del hooks[event]


def remove_hooks(settings):
    hooks = settings.get("hooks")
    if not isinstance(hooks, dict):
        return settings
    for event in list(hooks):
        remove_event(hooks, event)
    return settings


def write_settings(path, settings):
    with open(path, "w") as handle:
        json.dump(settings, handle, indent=2)
        handle.write("\n")


def main(argv):
    if argv[1] == "--remove":
        write_settings(argv[2], remove_hooks(load_settings(argv[2])))
        return
    path, hooks_dir, python = argv[1:4]
    write_settings(path, merge_hooks(load_settings(path), hooks_dir, python))


if __name__ == "__main__":
    main(sys.argv)
