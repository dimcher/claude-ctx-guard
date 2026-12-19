#!/usr/bin/env python3
"""Runs every hook and report the way Claude Code and the user do: a fresh process, a JSON
payload on stdin, a temp HOME. Each run must exit 0 and leave no error line in the hook log.

Unit tests call functions directly and missed a crash in idle-compact's run() that hit every
idle prompt, because main() catches the error and only logs it.
"""

import json
import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

HOOKS_DIR = Path(__file__).parent.parent / "hooks"
FAST_START = ("context-guard", "ctxwarn", "bash-budget", "output-budget")


def usage_line(tokens):
    return {
        "type": "assistant",
        "message": {
            "role": "assistant",
            "content": [{"type": "text", "text": "ok"}],
            "usage": {
                "input_tokens": 5,
                "cache_read_input_tokens": tokens,
                "cache_creation_input_tokens": 100,
            },
        },
    }


def big_result_lines():
    use = {
        "type": "assistant",
        "message": {
            "role": "assistant",
            "content": [
                {
                    "type": "tool_use",
                    "id": "t1",
                    "name": "Bash",
                    "input": {"command": "cat big.log"},
                }
            ],
        },
    }
    result = {
        "type": "user",
        "message": {
            "role": "user",
            "content": [{"type": "tool_result", "tool_use_id": "t1", "content": "z" * 20000}],
        },
    }
    return [use, result]


class HookProcessCase(unittest.TestCase):
    def setUp(self):
        self.home_dir = tempfile.TemporaryDirectory()
        self.home = Path(self.home_dir.name)
        self.transcript = self.home / "session.jsonl"
        self.write_transcript([usage_line(30000)])

    def tearDown(self):
        self.home_dir.cleanup()

    def write_transcript(self, lines):
        self.transcript.write_text("".join(json.dumps(line) + "\n" for line in lines))

    def payload(self, **fields):
        return {
            "session_id": "entry-test",
            "transcript_path": str(self.transcript),
            "cwd": str(self.home),
            **fields,
        }

    def run_hook(self, script, payload=None, args=(), env=None):
        flags = ["-S"] if script in FAST_START else []
        command = [sys.executable, *flags, str(HOOKS_DIR / script), *args]
        stdin = json.dumps(payload) if payload is not None else ""
        clean_env = {
            "HOME": str(self.home),
            "PATH": os.environ.get("PATH", "/usr/bin:/bin"),
            **(env or {}),
        }
        result = subprocess.run(
            command, input=stdin, capture_output=True, text=True, env=clean_env, timeout=60
        )
        assert result.returncode == 0, (
            f"{script} exited {result.returncode}: {result.stderr[-500:]}"
        )
        assert self.error_lines() == [], f"{script} logged errors"
        return result

    def log_lines(self):
        rows = []
        for path in self.home.glob(".claude/**/log.jsonl"):
            rows += [json.loads(line) for line in path.read_text().splitlines() if line.strip()]
        return rows

    def error_lines(self):
        return [
            row
            for row in self.log_lines()
            if row.get("result") == "error" or str(row.get("event", "")).endswith("_error")
        ]

    def json_output(self, result):
        return json.loads(result.stdout) if result.stdout.strip() else None


class TestContextGuardProcess(HookProcessCase):
    def test_small_read_passes_through(self):
        small = self.home / "small.txt"
        small.write_text("hello\n")
        result = self.run_hook(
            "context-guard",
            self.payload(
                hook_event_name="PreToolUse", tool_name="Read", tool_input={"file_path": str(small)}
            ),
        )
        assert self.json_output(result) is None

    def test_big_read_is_capped(self):
        big = self.home / "big.txt"
        big.write_text("line of text\n" * 10000)
        result = self.run_hook(
            "context-guard",
            self.payload(
                hook_event_name="PreToolUse", tool_name="Read", tool_input={"file_path": str(big)}
            ),
        )
        updated = self.json_output(result)["hookSpecificOutput"]["updatedInput"]
        assert updated["limit"] == 500

    def test_big_read_in_log_mode_passes_through(self):
        big = self.home / "big.txt"
        big.write_text("line of text\n" * 10000)
        result = self.run_hook(
            "context-guard",
            self.payload(
                hook_event_name="PreToolUse", tool_name="Read", tool_input={"file_path": str(big)}
            ),
            env={"CONTEXT_GUARD_READ": "log"},
        )
        assert self.json_output(result) is None
        events = [row for row in self.log_lines() if row.get("event") == "read_would_trim"]
        assert events and events[-1]["lines"] == 500

    def test_read_guard_off_leaves_read_alone(self):
        big = self.home / "big.txt"
        big.write_text("line of text\n" * 10000)
        result = self.run_hook(
            "context-guard",
            self.payload(
                hook_event_name="PreToolUse", tool_name="Read", tool_input={"file_path": str(big)}
            ),
            env={"CONTEXT_GUARD_READ": "off"},
        )
        assert self.json_output(result) is None
        assert [row for row in self.log_lines() if row.get("hook") == "context-guard"] == []

    def test_bash_with_wrapper_off_passes_through(self):
        result = self.run_hook(
            "context-guard",
            self.payload(
                hook_event_name="PreToolUse", tool_name="Bash", tool_input={"command": "ls"}
            ),
            env={"CONTEXT_GUARD_BASH_WRAP": "off"},
        )
        assert self.json_output(result) is None

    def test_after_compact_names_big_results(self):
        self.write_transcript(big_result_lines() + [usage_line(30000)])
        result = self.run_hook(
            "context-guard", self.payload(hook_event_name="SessionStart", source="compact")
        )
        note = self.json_output(result)["hookSpecificOutput"]["additionalContext"]
        assert "cat big.log" in note


class TestBudgetProcesses(HookProcessCase):
    def bash_payload(self, stdout):
        return self.payload(
            hook_event_name="PostToolUse",
            tool_name="Bash",
            tool_input={"command": "x"},
            tool_response={"stdout": stdout, "stderr": "", "interrupted": False},
        )

    def test_bash_budget_leaves_small_output(self):
        assert self.json_output(self.run_hook("bash-budget", self.bash_payload("short"))) is None

    def test_bash_budget_trims_long_output(self):
        result = self.run_hook("bash-budget", self.bash_payload("row\n" * 4000))
        updated = self.json_output(result)["hookSpecificOutput"]["updatedToolOutput"]
        assert len(updated["stdout"]) < 8000

    def test_output_budget_cuts_big_mcp_result(self):
        result = self.run_hook(
            "output-budget",
            self.payload(
                hook_event_name="PostToolUse",
                tool_name="mcp__fake__read",
                tool_response="y" * 30000,
            ),
        )
        assert self.json_output(result) is not None


class TestPromptAndIdleProcesses(HookProcessCase):
    def test_ctxwarn_runs_quietly_on_a_small_session(self):
        result = self.run_hook(
            "ctxwarn", self.payload(hook_event_name="UserPromptSubmit", prompt="hi")
        )
        assert result.stdout.strip() == ""

    def test_idle_compact_skip_records_an_outcome(self):
        self.run_hook(
            "idle-compact",
            self.payload(hook_event_name="Notification", notification_type="idle_prompt"),
            env={"IDLE_COMPACT_TOKENS": "190000"},
        )
        outcomes = self.home / ".claude" / "context-guard" / "session-outcomes.jsonl"
        record = json.loads(outcomes.read_text().splitlines()[-1])
        assert not record["compacted"]
        assert record["threshold"] == 190000

    def test_idle_compact_ignores_other_notifications(self):
        self.run_hook(
            "idle-compact",
            self.payload(hook_event_name="Notification", notification_type="permission_prompt"),
        )


class TestReportProcesses(HookProcessCase):
    def test_health_dashboard_json(self):
        report = json.loads(self.run_hook("health-dashboard", args=["--json"]).stdout)
        assert "anomalies" in report

    def test_context_base_json(self):
        projects = self.home / ".claude" / "projects"
        projects.mkdir(parents=True)
        report = json.loads(
            self.run_hook("context-base", args=["--json", "--projects", str(projects)]).stdout
        )
        assert isinstance(report, dict)

    def test_calibrate_thresholds_with_no_data(self):
        self.run_hook("calibrate-thresholds", args=["--dry-run"])


if __name__ == "__main__":
    unittest.main()


class TestCtxStatus(HookProcessCase):
    def test_ctx_status_returns_nothing_on_normal_prompt(self):
        result = self.run_hook(
            "ctx-status", self.payload(hook_event_name="UserPromptSubmit", prompt="hello")
        )
        assert result.stdout.strip() == ""

    def test_ctx_status_responds_to_command(self):
        import time as _time

        signals_dir = self.home / ".claude" / "context-guard" / "signals"
        (signals_dir / "sessions").mkdir(parents=True, exist_ok=True)
        import json as _json

        (signals_dir / "sessions" / "entry-test.json").write_text(
            _json.dumps(
                {
                    "tokens": 42000,
                    "compactions": 1,
                    "growth": {"rate_per_turn": 500},
                    "ts": _time.time(),
                }
            )
        )
        result = self.run_hook(
            "ctx-status", self.payload(hook_event_name="UserPromptSubmit", prompt="/ctx-status")
        )
        output = self.json_output(result)
        assert output is not None
        msg = output.get("systemMessage", "")
        assert "42k tokens" in msg
        assert "Compactions: 1" in msg
        assert "Confidence:" in msg
        assert "Signal:" in msg

    def test_ctx_status_handles_missing_signals(self):
        result = self.run_hook(
            "ctx-status", self.payload(hook_event_name="UserPromptSubmit", prompt="/ctx-status")
        )
        output = self.json_output(result)
        assert output is not None
        msg = output.get("systemMessage", "")
        assert "no data for this session yet" in msg
        assert "no signal" in msg  # staleness reported when no signal file

    def test_ctx_status_verbose_shows_per_hook(self):
        import time as _time

        signals_dir = self.home / ".claude" / "context-guard" / "signals"
        (signals_dir / "sessions").mkdir(parents=True, exist_ok=True)
        import json as _json

        (signals_dir / "sessions" / "entry-test.json").write_text(
            _json.dumps(
                {
                    "tokens": 30000,
                    "compactions": 0,
                    "growth": {"rate_per_turn": 200},
                    "ts": _time.time(),
                }
            )
        )
        result = self.run_hook(
            "ctx-status",
            self.payload(hook_event_name="UserPromptSubmit", prompt="/ctx-status --verbose"),
        )
        output = self.json_output(result)
        assert output is not None
        msg = output.get("systemMessage", "")
        assert "Per-hook" in msg

    def test_ctx_status_detects_stale_signal(self):
        import time as _time

        signals_dir = self.home / ".claude" / "context-guard" / "signals"
        (signals_dir / "sessions").mkdir(parents=True, exist_ok=True)
        import json as _json

        # Signal from 10 minutes ago
        (signals_dir / "sessions" / "entry-test.json").write_text(
            _json.dumps(
                {
                    "tokens": 50000,
                    "compactions": 2,
                    "growth": {"rate_per_turn": 300},
                    "ts": _time.time() - 600,
                }
            )
        )
        result = self.run_hook(
            "ctx-status", self.payload(hook_event_name="UserPromptSubmit", prompt="/ctx-status")
        )
        output = self.json_output(result)
        assert output is not None
        msg = output.get("systemMessage", "")
        assert "10m ago" in msg
