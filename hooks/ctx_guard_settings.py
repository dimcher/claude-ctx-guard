"""Merges the context-guard hook entries into a Claude Code settings.json.

Usage: ctx_guard_settings.py <settings.json> <hooks-dir> <python>
       ctx_guard_settings.py --remove <settings.json> [hooks-dir]
An empty <python> wires each hook to its compiled binary alone, for a system without Python.
An entry is ours only when it runs one of our scripts from our hooks dir, or has the guarded
command shape built here. A same-named script anywhere else is left alone.
Entries that already point at our hooks are replaced, so running it again changes nothing.
Scripts named in CTX_GUARD_KEEP_HOOKS (space separated) belong to the user: their entries are
neither wired, replaced nor removed.
Both modes save settings.json.bak.<timestamp> before a change and keep the newest 5.
A symlinked settings.json is written through to its target.
A settings.json that exists but does not parse is never overwritten: the script exits with status 2.
"""

import copy
import json
import os
import re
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
    "session-snapshot",
    "recall",
    "ctx-statusline",
)
HOME_HOOKS_DIR_SUFFIX = "/.claude/scripts/hooks"
FAST_START_SCRIPTS = (
    "context-guard",
    "ctxwarn",
    "bash-budget",
    "output-budget",
    "ctx-status",
    "session-snapshot",
    "recall",
    "ctx-statusline",
)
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
    ("UserPromptSubmit", None, "recall", 10),
    ("Notification", "idle_prompt", "idle-compact", 15),
    ("Stop", None, "session-snapshot", 10),
)


class UnreadableSettings(Exception):
    """settings.json exists but is not a JSON object; writing would wipe the user's settings."""


def load_settings(path):
    if not os.path.exists(path):
        return {}
    try:
        with open(path, encoding="utf-8-sig") as handle:
            text = handle.read()
        settings = json.loads(text) if text.strip() else {}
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
    "ctx-status": "ctx-status",
    "session-snapshot": "session-snapshot",
    "recall": "recall",
}
"""Hook script name -> compiled binary under ~/.claude/scripts/bin, run instead of the script when present."""
EXE_SUFFIX = ".exe" if os.name == "nt" else ""
"""The file name ending of a compiled binary. Hook commands leave it out: Git Bash finds x.exe for x."""


def python_flags(script):
    """-X utf8 on Windows, where stdout and files default to the ANSI code page, not UTF-8."""
    flags = " -S" if script in FAST_START_SCRIPTS else ""
    return flags + " -X utf8" if os.name == "nt" else flags


def python_call(python, hook, script):
    return f"{shlex.quote(python)}{python_flags(script)} {hook}"


def compiled_bin_path(binary):
    return shlex.quote(os.path.expanduser(f"~/.claude/scripts/bin/{binary}").replace(os.sep, "/"))


def compiled_only_command(bin_path):
    """Runs the binary and nothing else; without it, or with CTX_GUARD_COMPILED=off, exits 0."""
    return f'[ "${{CTX_GUARD_COMPILED:-}}" != off ] && [ -x {bin_path} ] && exec {bin_path}; exit 0'


def hook_command(python, hooks_dir, script):
    """Runs the compiled binary when present, else the Python hook. Skips a missing
    script with exit 0: Python exits 2 on it, and exit 2 blocks the prompt or tool.
    CTX_GUARD_COMPILED=off forces the Python hook without removing any binary.
    A binary that cannot be started (shell status 126 or 127, with stdin still unread)
    falls back to the Python hook; any other status from the binary is passed on.
    An empty python gives the compiled-only command."""
    binary = COMPILED.get(script)
    if binary and not python:
        return compiled_only_command(compiled_bin_path(binary))
    compiled = ""
    if binary:
        bin_path = compiled_bin_path(binary)
        compiled = (
            f'[ "${{CTX_GUARD_COMPILED:-}}" != off ] && [ -x {bin_path} ] && '
            f"{{ {bin_path}; s=$?; [ $s -eq 126 ] || [ $s -eq 127 ] || exit $s; }}; "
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


COMPILED_ONLY_HEAD = ["[", "${CTX_GUARD_COMPILED:-}", "!=", "off", "]", "&&", "[", "-x"]


def compiled_only_binary(tokens):
    """The binary path when the tokens are exactly the command compiled_only_command() builds."""
    if len(tokens) != 15 or tokens[:8] != COMPILED_ONLY_HEAD:
        return None
    binary = tokens[8]
    tail = ["]", "&&", "exec", f"{binary};", "exit", "0"]
    return binary if tokens[9:] == tail else None


def script_path(hook):
    """The script a command runs: the binary of a compiled-only command, else the last token."""
    tokens = command_tokens(hook)
    return compiled_only_binary(tokens) or (tokens[-1] if tokens else "")


def kept_scripts():
    return set(os.environ.get("CTX_GUARD_KEEP_HOOKS", "").split())


def is_our_script_name(path):
    name = os.path.basename(path)
    return name in OUR_SCRIPTS and name not in kept_scripts()


def is_brew_hooks_dir(normal):
    return normal.endswith("/libexec/hooks") and "context-guard" in normal


def comparable_dir(directory):
    """normpath with forward slashes, without case on Windows, where C:\\x and c:/X are one folder."""
    normal = os.path.normpath(directory).replace("\\", "/")
    return normal.lower() if os.name == "nt" else normal


def is_known_hooks_dir(directory, hooks_dir):
    normal = comparable_dir(directory)
    if hooks_dir and normal == comparable_dir(hooks_dir):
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


def has_compiled_only_shape(hook):
    return compiled_only_binary(command_tokens(hook)) is not None


def is_ours(hook, hooks_dir=None):
    if not isinstance(hook, dict):
        return False
    path = script_path(hook)
    if not is_our_script_name(path):
        return False
    if has_guarded_shape(hook) or has_compiled_only_shape(hook):
        return True
    return is_known_hooks_dir(os.path.dirname(path), hooks_dir)


def warn_skipped(what):
    print(f"ctx_guard_settings: skipped {what}: expected a list", file=sys.stderr)


def our_script_names(entry, hooks_dir):
    return [
        os.path.basename(script_path(hook)) for hook in entry["hooks"] if is_ours(hook, hooks_dir)
    ]


def without_our_hooks_in_entry(entry, hooks_dir=None):
    if not isinstance(entry, dict):
        return entry
    if not isinstance(entry.get("hooks"), list):
        warn_skipped("an entry whose hooks is not a list")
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
    if isinstance(hooks, dict):
        return hooks
    warn_skipped('"hooks"')
    return None


def runnable_specs(python):
    """Without Python only the hooks that have a compiled binary can run."""
    kept = kept_scripts()
    return [spec for spec in HOOK_SPECS if (python or spec[2] in COMPILED) and spec[2] not in kept]


def specs_by_event(python="python3"):
    """Groups the specs per event, so two specs on one event (PostToolUse) do not remove each other.
    An event with nothing runnable stays listed with no specs, so our old entries there are removed."""
    grouped = {spec[0]: [] for spec in HOOK_SPECS}
    for spec in runnable_specs(python):
        grouped[spec[0]].append(spec)
    return grouped


def replaced_scripts(entry, hooks_dir):
    if isinstance(entry, dict) and isinstance(entry.get("hooks"), list):
        return our_script_names(entry, hooks_dir)
    return []


def merged_entries(existing, specs, hooks_dir, python, settings):
    """Our new entry takes the place of the old one; an entry is appended only when we had none."""
    pending = {spec[2]: spec for spec in specs}
    merged = []
    for entry in existing:
        scripts = replaced_scripts(entry, hooks_dir)
        cleaned = without_our_hooks_in_entry(entry, hooks_dir)
        if cleaned is not None:
            merged.append(cleaned)
        for script in dict.fromkeys(scripts):
            if script in pending:
                merged.append(build_entry(pending.pop(script), hooks_dir, python, settings))
    return merged + [build_entry(spec, hooks_dir, python, settings) for spec in pending.values()]


def merge_event(hooks, event, specs, hooks_dir, python, settings):
    existing = hooks.get(event, [])
    if not isinstance(existing, list):
        warn_skipped(f"hooks.{event}")
        return
    merged = merged_entries(existing, specs, hooks_dir, python, settings)
    if merged:
        hooks[event] = merged
    elif existing:
        del hooks[event]


def merge_hooks(settings, hooks_dir, python):
    hooks = hooks_section(settings)
    if hooks is None:
        return settings
    for event, specs in specs_by_event(python).items():
        merge_event(hooks, event, specs, hooks_dir, python, settings)
    return settings


def remove_event(hooks, event, hooks_dir=None):
    entries = hooks[event]
    if not isinstance(entries, list):
        warn_skipped(f"hooks.{event}")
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
    if not hooks:
        del settings["hooks"]
    return settings


def write_settings(path, settings):
    """Writes through a temp file and a rename, so a crash never leaves a half-written settings.json.
    A symlinked settings.json keeps its link: the real file is replaced."""
    target = os.path.realpath(path)
    directory = os.path.dirname(target)
    os.makedirs(directory, exist_ok=True)
    mode = os.stat(target).st_mode & 0o777 if os.path.exists(target) else 0o644
    fd, tmp_path = tempfile.mkstemp(dir=directory, prefix=".settings.", suffix=".tmp")
    try:
        with os.fdopen(fd, "w", encoding="utf-8") as handle:
            json.dump(settings, handle, indent=2, ensure_ascii=False)
            handle.write("\n")
        os.chmod(tmp_path, mode)
        os.replace(tmp_path, target)
    except BaseException:
        if os.path.exists(tmp_path):
            os.unlink(tmp_path)
        raise


BACKUP_KEEP = 5


def backup_stamp(name, filename):
    match = re.fullmatch(re.escape(name) + r"\.bak\.(\d+)", filename)
    return int(match.group(1)) if match else None


def existing_backups(target):
    directory, name = os.path.split(target)
    stamped = ((backup_stamp(name, entry), entry) for entry in os.listdir(directory))
    return [
        (stamp, os.path.join(directory, entry)) for stamp, entry in stamped if stamp is not None
    ]


def prune_backups(target, keep=BACKUP_KEEP):
    """The oldest backup is the settings from before the first install, so it is always kept."""
    for _stamp, old in sorted(existing_backups(target))[1:-keep]:
        os.unlink(old)


def free_backup_name(target):
    stamp = time.time_ns()
    while os.path.exists(f"{target}.bak.{stamp}"):
        stamp += 1
    return f"{target}.bak.{stamp}"


def backup_settings(path):
    target = os.path.realpath(path)
    backup = free_backup_name(target)
    shutil.copy2(target, backup)
    prune_backups(target)
    return backup


def remove_from_file(path, hooks_dir):
    if not os.path.exists(path):
        return
    settings = load_settings(path)
    backup_settings(path)
    settings = remove_statusline(settings, hooks_dir)
    write_settings(path, remove_hooks(settings, hooks_dir))


def statusline_command(hooks_dir, python):
    """The statusLine entry for our ctx-statusline hook, in the same guarded shape."""
    return {"type": "command", "command": hook_command(python, hooks_dir, "ctx-statusline")}


def is_our_statusline(entry, hooks_dir=None):
    if not isinstance(entry, dict) or entry.get("type") != "command":
        return False
    path = script_path(entry)
    if not path or not is_our_script_name(path):
        return False
    return (
        has_guarded_shape(entry)
        or has_compiled_only_shape(entry)
        or is_known_hooks_dir(os.path.dirname(path), hooks_dir)
    )


def merge_statusline(settings, hooks_dir, python):
    """Set our statusLine only when the user has none; never overwrite theirs.
    Without Python there is no compiled statusline, so there is nothing to wire."""
    if not python or "statusLine" in settings:
        return settings
    settings["statusLine"] = statusline_command(hooks_dir, python)
    return settings


def remove_statusline(settings, hooks_dir=None):
    entry = settings.get("statusLine")
    if is_our_statusline(entry, hooks_dir):
        del settings["statusLine"]
    return settings


def merge_into_file(path, hooks_dir, python):
    settings = load_settings(path)
    merged = merge_hooks(copy.deepcopy(settings), hooks_dir, python)
    merged = merge_statusline(merged, hooks_dir, python)
    if os.path.exists(path) and merged == settings:
        return
    if os.path.exists(path):
        backup_settings(path)
    write_settings(path, merged)


def run(argv):
    if argv[1] == "--remove":
        remove_from_file(argv[2], argv[3] if len(argv) > 3 else None)
        return
    path, hooks_dir, python = argv[1:4]
    merge_into_file(path, hooks_dir, python)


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
