#!/usr/bin/env python3
"""Runs every hook command the installer wrote into settings.json through bash, the way Claude Code
does, and fails if one exits with an error or if the wrapped Bash command loses its output.

Usage: hook-smoke.py <settings.json>. Run it with HOME (and USERPROFILE on Windows) pointing at the
home the installer used. CI runs it after installing on Windows in Git Bash.
"""

import json
import os
import shutil
import subprocess
import sys
import tempfile

MARKER = "ctx-guard-smoke-output"
ALLOWED_EXIT_CODES = (0,)


def load_hooks(settings_path):
    with open(settings_path) as handle:
        return json.load(handle).get("hooks", {})


def our_commands(hooks):
    for event, entries in hooks.items():
        for entry in entries:
            for hook in entry.get("hooks", []):
                command = hook.get("command", "")
                if "/.claude/scripts/hooks/" in command:
                    yield event, entry.get("matcher"), command


def write_transcript(folder):
    path = os.path.join(folder, "transcript.jsonl")
    line = {"type": "assistant", "message": {"usage": {"input_tokens": 1000, "output_tokens": 10}}}
    with open(path, "w") as handle:
        handle.write(json.dumps(line) + "\n")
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
            "tool_response": {"stdout": "ok"},
        }
    if event == "SessionStart":
        return {**base, "source": "compact"}
    if event == "Notification":
        return {**base, "notification_type": "idle_prompt"}
    return {**base, "prompt": "hello"}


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
        env=env,
        timeout=60,
    )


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
    result = run_bash(command, json.dumps(payload_for(event, matcher, transcript)))
    if result.returncode not in ALLOWED_EXIT_CODES:
        return f"{event} exited {result.returncode}: {result.stderr.strip()[:300]}"
    if event == "PreToolUse":
        return check_wrapper(result.stdout)
    return None


def main(argv):
    hooks = load_hooks(argv[1])
    print(f"bash: {bash_path()}")
    failures = []
    count = 0
    with tempfile.TemporaryDirectory() as folder:
        transcript = write_transcript(folder)
        for event, matcher, command in our_commands(hooks):
            count += 1
            problem = check_hook(event, matcher, command, transcript)
            print(f"{'FAIL' if problem else 'ok  '} {event} {matcher or ''}")
            if problem:
                failures.append(problem)
    for problem in failures:
        print(problem, file=sys.stderr)
    if count == 0:
        print("no ctx-guard hook commands found in settings.json", file=sys.stderr)
        return 1
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
