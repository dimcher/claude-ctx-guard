"""Merges the claude-ctx-guard hook entries into a Claude Code settings.json.

Usage: ctx_guard_settings.py <settings.json> <hooks-dir> <python>
       ctx_guard_settings.py --remove <settings.json> [hooks-dir]
An entry is ours only when it runs one of our scripts from our hooks dir, or has the guarded
command shape built here. A same-named script anywhere else is left alone.
Entries that already point at our hooks are replaced, so running it again changes nothing.
--remove saves settings.json.bak.<epoch> first.
A settings.json that exists but does not parse is never overwritten: the script exits with status 2.
"""

import json
import os
import shlex
import shutil
import sys
import tempfile
import time

OUR_SCRIPTS = (
    "context-guard",
    "ctxwarn",
    "idle-compact",
    "bash-budget",
    "output-budget",
    "ctx-status",
)
HOME_HOOKS_DIR_SUFFIX = "/.claude/scripts/hooks"
FAST_START_SCRIPTS = ("context-guard", "ctxwarn", "bash-budget", "output-budget", "ctx-status")
"""Hooks that run on every prompt or tool call. They import only the standard library, so they
start with -S (no site module), which saves about 10 ms per call."""
READ_ONLY_MATCHER = "Read"
"""context-guard does nothing on Bash when CONTEXT_GUARD_BASH_WRAP=off, so it is not started for Bash."""

HOOK_SPECS = (
    ("PreToolUse", "Bash|Read", "context-guard", 30),
    ("PostToolUse", "Bash", "bash-budget", 15),
    ("PostToolUse", "mcp__.*", "output-budget", 15),
    ("SessionStart", "compact", "context-guard", 15),
    ("UserPromptSubmit", None, "ctxwarn", 15),
    ("UserPromptSubmit", None, "ctx-status", 10),
    ("Notification", "idle_prompt", "idle-compact", 15),
)


class UnreadableSettings(Exception):
    """settings.json exists but is not a JSON object; writing would wipe the user's settings."""


def load_settings(path):
    if not os.path.exists(path):
        return {}
    try:
        with open(path) as handle:
            settings = json.load(handle)
    except (OSError, ValueError) as error:
        raise UnreadableSettings(f"{path}: {error}") from error
    if not isinstance(settings, dict):
        raise UnreadableSettings(f"{path}: top level is not an object")
    return settings


COMPILED = {
    "context-guard": "context-guard",
    "bash-budget": "bash-budget",
    "output-budget": "output-budget",
    "ctxwarn": "ctxwarn",
    "idle-compact": "idle-compact",
}
"""Hook script name -> compiled binary under ~/.claude/scripts/bin, run instead of the script when present."""


def python_call(python, hook, script):
    flags = " -S" if script in FAST_START_SCRIPTS else ""
    return f"{shlex.quote(python)}{flags} {hook}"


def hook_command(python, hooks_dir, script):
    """Runs the compiled binary when present, else the Python hook. Skips a missing
    script with exit 0: Python exits 2 on it, and exit 2 blocks the prompt or tool.
    CTX_GUARD_COMPILED=off forces the Python hook without removing any binary."""
    binary = COMPILED.get(script)
    compiled = ""
    if binary:
        bin_path = shlex.quote(os.path.expanduser(f"~/.claude/scripts/bin/{binary}"))
        compiled = (
            f'[ "${{CTX_GUARD_COMPILED:-}}" != off ] && [ -x {bin_path} ] && exec {bin_path}; '
        )
    hook = shlex.quote(f"{hooks_dir}/{script}")
    return f"[ -f {hook} ] || exit 0; {compiled}exec {python_call(python, hook, script)}"


def bash_wrap_off(settings):
    env = settings.get("env") if isinstance(settings, dict) else None
    value = env.get("CONTEXT_GUARD_BASH_WRAP", "") if isinstance(env, dict) else ""
    return str(value).strip().lower() == "off"


def spec_matcher(spec, settings):
    event, matcher, script, _timeout = spec
    if event == "PreToolUse" and script == "context-guard" and bash_wrap_off(settings):
        return READ_ONLY_MATCHER
    return matcher


def build_entry(spec, hooks_dir, python, settings=None):
    _event, _matcher, script, timeout = spec
    entry = {}
    matcher = spec_matcher(spec, settings or {})
    if matcher:
        entry["matcher"] = matcher
    command = {
        "type": "command",
        "command": hook_command(python, hooks_dir, script),
        "timeout": timeout,
    }
    entry["hooks"] = [command]
    return entry


def split_command(command):
    try:
        return shlex.split(command)
    except ValueError:
        return command.split()


def command_tokens(hook):
    command = hook.get("command", "")
    return split_command(command) if isinstance(command, str) else []


def script_path(hook):
    tokens = command_tokens(hook)
    return tokens[-1] if tokens else ""


def is_our_script_name(path):
    return os.path.basename(path) in OUR_SCRIPTS


def is_brew_hooks_dir(normal):
    return normal.endswith("/libexec/hooks") and "claude-ctx-guard" in normal


def is_known_hooks_dir(directory, hooks_dir):
    normal = os.path.normpath(directory)
    if hooks_dir and normal == os.path.normpath(hooks_dir):
        return True
    return normal.endswith(HOME_HOOKS_DIR_SUFFIX) or is_brew_hooks_dir(normal)


def ends_with_interpreter_exec(tokens):
    if "exec" not in tokens:
        return False
    last_exec = len(tokens) - 1 - tokens[::-1].index("exec")
    call = tokens[last_exec + 1 :]
    if len(call) < 2 or call[0] == call[-1]:
        return False
    return all(flag.startswith("-") for flag in call[1:-1])


def has_guarded_shape(hook):
    """True only for the exact command hook_command() builds:
    `[ -f path ] || exit 0; ... exec <python> [flags] path`."""
    tokens = command_tokens(hook)
    return (
        len(tokens) > 9
        and tokens[:2] == ["[", "-f"]
        and tokens[3:7] == ["]", "||", "exit", "0;"]
        and tokens[2] == tokens[-1]
        and ends_with_interpreter_exec(tokens)
    )


def is_ours(hook, hooks_dir=None):
    if not isinstance(hook, dict):
        return False
    path = script_path(hook)
    if not is_our_script_name(path):
        return False
    return has_guarded_shape(hook) or is_known_hooks_dir(os.path.dirname(path), hooks_dir)


def without_our_hooks_in_entry(entry, hooks_dir=None):
    if not isinstance(entry, dict) or not isinstance(entry.get("hooks"), list):
        return entry
    kept = [hook for hook in entry["hooks"] if not is_ours(hook, hooks_dir)]
    if not kept:
        return None
    entry["hooks"] = kept
    return entry


def without_our_hooks(entries, hooks_dir=None):
    cleaned = (without_our_hooks_in_entry(entry, hooks_dir) for entry in entries)
    return [entry for entry in cleaned if entry is not None]


def hooks_section(settings):
    hooks = settings.setdefault("hooks", {})
    return hooks if isinstance(hooks, dict) else None


def specs_by_event():
    """Groups the specs per event, so two specs on one event (PostToolUse) do not remove each other."""
    grouped = {}
    for spec in HOOK_SPECS:
        grouped.setdefault(spec[0], []).append(spec)
    return grouped


def merge_event(hooks, event, specs, hooks_dir, python, settings):
    existing = hooks.get(event, [])
    if not isinstance(existing, list):
        return
    hooks[event] = without_our_hooks(existing, hooks_dir) + [
        build_entry(spec, hooks_dir, python, settings) for spec in specs
    ]


def merge_hooks(settings, hooks_dir, python):
    hooks = hooks_section(settings)
    if hooks is None:
        return settings
    for event, specs in specs_by_event().items():
        merge_event(hooks, event, specs, hooks_dir, python, settings)
    return settings


def remove_event(hooks, event, hooks_dir=None):
    entries = hooks[event]
    if not isinstance(entries, list):
        return
    kept = without_our_hooks(entries, hooks_dir)
    if kept:
        hooks[event] = kept
    else:
        del hooks[event]


def remove_hooks(settings, hooks_dir=None):
    hooks = settings.get("hooks")
    if not isinstance(hooks, dict):
        return settings
    for event in list(hooks):
        remove_event(hooks, event, hooks_dir)
    return settings


def write_settings(path, settings):
    """Writes through a temp file and a rename, so a crash never leaves a half-written settings.json."""
    directory = os.path.dirname(os.path.abspath(path))
    os.makedirs(directory, exist_ok=True)
    mode = os.stat(path).st_mode & 0o777 if os.path.exists(path) else 0o644
    fd, tmp_path = tempfile.mkstemp(dir=directory, prefix=".settings.", suffix=".tmp")
    try:
        with os.fdopen(fd, "w") as handle:
            json.dump(settings, handle, indent=2)
            handle.write("\n")
        os.chmod(tmp_path, mode)
        os.replace(tmp_path, path)
    except BaseException:
        if os.path.exists(tmp_path):
            os.unlink(tmp_path)
        raise


def backup_settings(path):
    backup = f"{path}.bak.{int(time.time())}"
    shutil.copy2(path, backup)
    return backup


def remove_from_file(path, hooks_dir):
    if not os.path.exists(path):
        return
    settings = load_settings(path)
    backup_settings(path)
    write_settings(path, remove_hooks(settings, hooks_dir))


def run(argv):
    if argv[1] == "--remove":
        remove_from_file(argv[2], argv[3] if len(argv) > 3 else None)
        return
    path, hooks_dir, python = argv[1:4]
    write_settings(path, merge_hooks(load_settings(path), hooks_dir, python))


def main(argv):
    try:
        run(argv)
    except UnreadableSettings as error:
        print(
            f"ctx_guard_settings: not touching settings.json, it does not parse ({error})",
            file=sys.stderr,
        )
        sys.exit(2)


if __name__ == "__main__":
    main(sys.argv)
