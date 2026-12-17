#!/usr/bin/env python3
"""Runs every hook command the installer wrote into settings.json through bash, the way Claude Code
does. Fails when a hook file is missing, a hook is wired twice, a hook exits with an error or prints a
traceback, the wrapped Bash command loses its output, or ctxwarn writes no signal file.

The payloads carry non-ASCII text, which a hook reading stdin in the Windows code page fails on.

Usage: hook-smoke.py <settings.json>. Run it with HOME (and USERPROFILE on Windows) pointing at the
home the installer used. CI runs it after installing and after updating on Windows in Git Bash.
"""

import json
import os
import re
import shlex
import shutil
import subprocess
import sys
import tempfile

MARKER = "ctx-guard-smoke-output"
ALLOWED_EXIT_CODES = (0,)
NON_ASCII = "caf\u00e9 \u2014 \u65e5\u672c\u8a9e \U0001f642 \u043f\u0440\u0438\u0432\u0435\u0442"
HOOK_FILE_TEST = re.compile(r"\[ -f (\S+) \]")
COMPILED_ONLY_TEST = re.compile(r"\[ -x (\S+) \] && exec \1; exit 0$")
NOT_BUILT_ON_WINDOWS = ("idle-compact",)
"""Compiled-only hooks with no Windows build: their command finds no binary and exits 0."""
CTXWARN_SIGNAL = os.path.join("~", ".claude", "context-guard", "signals", "ctxwarn.json")


def load_hooks(settings_path):
    with open(settings_path, encoding="utf-8") as handle:
        return json.load(handle).get("hooks", {})


def our_commands(hooks):
    for event, entries in hooks.items():
        for entry in entries:
            for hook in entry.get("hooks", []):
                command = hook.get("command", "")
                if "/.claude/scripts/hooks/" in command or COMPILED_ONLY_TEST.search(command):
                    yield event, entry.get("matcher"), command


def write_transcript(folder):
    path = os.path.join(folder, "transcript.jsonl")
    line = {
        "type": "assistant",
        "message": {
            "content": [{"type": "text", "text": NON_ASCII}],
            "usage": {"input_tokens": 1000, "output_tokens": 10},
        },
    }
    with open(path, "w", encoding="utf-8") as handle:
        handle.write(json.dumps(line, ensure_ascii=False) + "\n")
    return path


def payload_for(event, matcher, transcript):
    base = {
        "hook_event_name": event,
        "session_id": "smoke",
        "transcript_path": transcript,
        "cwd": os.getcwd(),
    }
    if event == "PreToolUse":
        return {**base, "tool_name": "Bash", "tool_input": {"command": f"echo {MARKER}"}}
    if event == "PostToolUse":
        tool = "Bash" if matcher == "Bash" else "mcp__smoke__tool"
        return {
            **base,
            "tool_name": tool,
            "tool_input": {"command": "true"},
            "tool_response": {"stdout": NON_ASCII},
        }
    if event == "SessionStart":
        return {**base, "source": "compact"}
    if event == "Notification":
        return {**base, "notification_type": "idle_prompt"}
    return {**base, "prompt": NON_ASCII}


def bash_path():
    """The bash found on PATH. A bare "bash" on Windows starts System32's WSL launcher before
    PATH is searched, and Claude Code runs hooks with Git Bash, not WSL."""
    return os.environ.get("SMOKE_BASH") or shutil.which("bash") or "bash"


def run_bash(command, stdin_text=""):
    env = {**os.environ, "CONTEXT_GUARD_BASH_WRAP": "on"}
    return subprocess.run(
        [bash_path(), "-c", command],
        input=stdin_text,
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        env=env,
        timeout=60,
    )


def hook_file(command):
    found = HOOK_FILE_TEST.search(command) or COMPILED_ONLY_TEST.search(command)
    return shlex.split(found.group(1))[0] if found else ""


def binary_exists(path):
    return os.path.isfile(path) or (os.name == "nt" and os.path.isfile(path + ".exe"))


def not_built_here(path):
    return os.name == "nt" and os.path.basename(path) in NOT_BUILT_ON_WINDOWS


def missing_compiled_binary(path):
    if binary_exists(path) or not_built_here(path):
        return None
    return f"compiled hook does not exist: {path}"


def missing_hook_file(command):
    path = hook_file(command)
    if not path:
        return f"no hook file test in: {command[:200]}"
    if COMPILED_ONLY_TEST.search(command):
        return missing_compiled_binary(path)
    if not os.path.isfile(path):
        return f"hook file does not exist: {path}"
    return None


def duplicate_hooks(commands):
    seen = set()
    duplicates = []
    for event, matcher, command in commands:
        key = (event, matcher, os.path.basename(hook_file(command)))
        if key in seen:
            duplicates.append(f"{event} {matcher or ''} {key[2]} is wired more than once")
        seen.add(key)
    return duplicates


def missing_ctxwarn_signal():
    path = os.path.expanduser(CTXWARN_SIGNAL)
    return None if os.path.isfile(path) else f"ctxwarn wrote no signal file at {path}"


def wrapped_command(stdout):
    try:
        output = json.loads(stdout).get("hookSpecificOutput", {})
    except ValueError:
        return None
    return output.get("updatedInput", {}).get("command")


def check_wrapper(stdout):
    command = wrapped_command(stdout)
    if not command:
        return "PreToolUse Bash did not return a wrapped command"
    result = run_bash(command)
    if MARKER not in result.stdout:
        return f"wrapped Bash command lost its output (exit {result.returncode}): {result.stderr.strip()[:300]}"
    return None


def check_hook(event, matcher, command, transcript):
    missing = missing_hook_file(command)
    if missing:
        return missing
    payload = json.dumps(payload_for(event, matcher, transcript), ensure_ascii=False)
    result = run_bash(command, payload)
    if result.returncode not in ALLOWED_EXIT_CODES:
        return f"{event} exited {result.returncode}: {result.stderr.strip()[:300]}"
    if "Traceback" in result.stderr:
        return f"{event} printed a traceback: {result.stderr.strip()[-300:]}"
    if event == "PreToolUse":
        return check_wrapper(result.stdout)
    return None


def run_all(commands):
    failures = []
    with tempfile.TemporaryDirectory() as folder:
        transcript = write_transcript(folder)
        for event, matcher, command in commands:
            problem = check_hook(event, matcher, command, transcript)
            print(f"{'FAIL' if problem else 'ok  '} {event} {matcher or ''}")
            if problem:
                failures.append(problem)
    return failures


def main(argv):
    commands = list(our_commands(load_hooks(argv[1])))
    print(f"bash: {bash_path()}")
    if not commands:
        print("no ctx-guard hook commands found in settings.json", file=sys.stderr)
        return 1
    failures = duplicate_hooks(commands) + run_all(commands)
    signal = missing_ctxwarn_signal() if any("ctxwarn" in c for _, _, c in commands) else None
    failures += [signal] if signal else []
    for problem in failures:
        print(problem, file=sys.stderr)
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
