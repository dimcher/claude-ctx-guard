"""The Rust ctxwarn must match the Python hook on exit code, stdout and every state file it writes."""

import hashlib
import json
import os
import shutil
import sys
import tempfile
import time
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).parent))

from rust_parity import (
    HOOKS_DIR,
    ParityCase,
    binary_path,
    normalize_value,
    run_side,
    skip_without,
    snapshot_state,
)

SCRIPT = HOOKS_DIR / "ctxwarn"
STATE_REL = Path(".claude") / "scripts" / "hooks" / ".ctxwarn-state"
NO_COOLDOWN = {"CTXWARN_COOLDOWN": "0"}


def usage_line(tokens, cache_read=0, cache_creation=0):
    usage = {
        "input_tokens": tokens,
        "cache_read_input_tokens": cache_read,
        "cache_creation_input_tokens": cache_creation,
    }
    return json.dumps({"message": {"usage": usage}}) + "\n"


def compact_boundary_line():
    return json.dumps({"type": "system", "subtype": "compact_boundary"}) + "\n"


def summary_line():
    return (
        json.dumps({"isCompactSummary": True, "type": "user", "message": {"content": "x"}}) + "\n"
    )


def compaction_pair():
    return compact_boundary_line() + summary_line()


def continued_line():
    text = "This session is being continued from a previous conversation"
    return json.dumps({"type": "user", "message": {"content": text}}) + "\n"


def mask_cooldowns(value):
    if isinstance(value, dict):
        return {
            k: ("<T>" if k == "warning_cooldowns" and isinstance(v, dict) else mask_cooldowns(v))
            for k, v in value.items()
        }
    return value


def snapshot_scan_state(home):
    directory = home / STATE_REL
    if not directory.is_dir():
        return {}
    files = sorted(p for p in directory.iterdir() if p.is_file())
    parsed = {p.name: normalize_value(json.loads(p.read_text()), home) for p in files}
    return {name: mask_cooldowns(data) for name, data in parsed.items()}


def cooldown_categories(home):
    directory = home / STATE_REL
    if not directory.is_dir():
        return {}
    return {
        p.name: sorted(json.loads(p.read_text()).get("warning_cooldowns", {}))
        for p in directory.iterdir()
        if p.is_file()
    }


class Workspace:
    """A transcript outside both homes, so the state file name is the same on both sides."""

    def __init__(self, test):
        self.dir = Path(tempfile.mkdtemp())
        test.addCleanup(shutil.rmtree, self.dir, True)
        self.transcript = self.dir / "transcript.jsonl"
        self.baseline = None
        test.workspaces.append(self)

    def reset(self):
        if self.transcript.exists():
            self.transcript.unlink()
        if self.baseline:
            self.write(*self.baseline, keep_baseline=True)

    def write(self, text, binary=False, keep_baseline=False):
        if self.baseline is None and not keep_baseline:
            self.baseline = (text, binary)
        if binary:
            self.transcript.write_bytes(text)
        else:
            self.transcript.write_text(text, encoding="utf-8", newline="\n")

    def append(self, text):
        with open(self.transcript, "a", encoding="utf-8", newline="\n") as handle:
            handle.write(text)

    def payload(self, **extra):
        return {
            "transcript_path": str(self.transcript),
            "hook_event_name": "UserPromptSubmit",
            **extra,
        }


DAY = 24 * 3600
GOOD_HEX = "0123456789abcdef0123456789abcdef"
SESSIONS_REL = "signals/sessions"


def write_aged(path, days):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text("{}", encoding="utf-8", newline="\n")
    stamp = time.time() - days * DAY
    os.utime(path, (stamp, stamp))


def plant_old_files(home):
    write_aged(home / STATE_REL / GOOD_HEX, 20)
    write_aged(home / ".claude" / "scripts" / "hooks" / ".ctxwarn-state" / GOOD_HEX, 20)
    write_aged(home / ".claude" / "context-guard" / "signals" / "sessions" / "old.json", 5)
    write_aged(home / ".claude" / "context-guard" / "signals" / "sessions" / "young.json", 1)


def write_config(home, config):
    directory = home / ".claude" / "context-guard"
    directory.mkdir(parents=True, exist_ok=True)
    (directory / "config.json").write_text(json.dumps(config), encoding="utf-8", newline="\n")


@skip_without("ctxwarn")
class TestCtxwarnParity(ParityCase):
    def setUp(self):
        self.workspaces = []

    def homes(self):
        homes = [Path(tempfile.mkdtemp()), Path(tempfile.mkdtemp())]
        for home in homes:
            self.addCleanup(shutil.rmtree, home, True)
        return homes

    def commands(self):
        return [[sys.executable, str(SCRIPT)], [str(binary_path("ctxwarn"))]]

    def run_steps(self, steps, env=None, setup=None):
        """Each step is (payload, before_callable_or_None); both sides share one HOME across the steps."""
        homes = self.homes()
        results = [[], []]
        for index, (command, home) in enumerate(zip(self.commands(), homes)):
            for ws in self.workspaces:
                ws.reset()
            if setup:
                setup(home)
            for payload, before in steps:
                if before:
                    before()
                results[index].append(run_side(command, home, payload, env, ()))
        self.compare_steps(results, homes)
        return results[0]

    def compare_steps(self, results, homes):
        for python, rust in zip(*results):
            assert rust.returncode == python.returncode, rust.stderr[-500:]
            assert rust.stdout == python.stdout
        assert snapshot_state(homes[1]) == snapshot_state(homes[0])
        assert snapshot_scan_state(homes[1]) == snapshot_scan_state(homes[0])
        assert cooldown_categories(homes[1]) == cooldown_categories(homes[0])

    def check(self, payload, env=None, setup=None):
        return self.run_steps([(payload, None)], env, setup)[0]

    def message_of(self, side):
        return side.stdout["systemMessage"] if side.stdout else None

    def test_below_threshold_is_silent(self):
        ws = Workspace(self)
        ws.write(usage_line(1000))
        assert self.check(ws.payload()).stdout is None

    def test_just_above_threshold_warns(self):
        ws = Workspace(self)
        ws.write(usage_line(60001))
        assert "Context is 60K tokens" in self.message_of(self.check(ws.payload()))

    def test_exactly_at_threshold_is_silent(self):
        ws = Workspace(self)
        ws.write(usage_line(60000))
        assert self.check(ws.payload()).stdout is None

    def test_cache_tokens_count_towards_size(self):
        ws = Workspace(self)
        ws.write(usage_line(100, cache_read=50000, cache_creation=20000))
        assert "Context is 70K" in self.message_of(self.check(ws.payload()))

    def test_last_usage_line_wins(self):
        ws = Workspace(self)
        ws.write(usage_line(90000) + usage_line(5000))
        assert self.check(ws.payload()).stdout is None

    def test_env_threshold_override(self):
        ws = Workspace(self)
        ws.write(usage_line(15000))
        assert self.check(ws.payload(), env={"IDLE_COMPACT_TOKENS": "12000"}).stdout is not None

    def test_an_out_of_range_env_threshold_is_ignored(self):
        ws = Workspace(self)
        ws.write(usage_line(5000))
        assert self.check(ws.payload(), env={"IDLE_COMPACT_TOKENS": "4000"}).stdout is None

    def test_ctxwarn_tokens_env_comes_before_the_shared_threshold(self):
        ws = Workspace(self)
        ws.write(usage_line(70000))
        assert self.check(ws.payload(), env={"CTXWARN_TOKENS": "80000"}).stdout is None
        lower = {"CTXWARN_TOKENS": "4000", "IDLE_COMPACT_TOKENS": "100000"}
        assert "Context is 70K" in self.message_of(self.check(ws.payload(), env=lower))

    def test_a_bad_ctxwarn_tokens_env_falls_back_to_the_shared_threshold(self):
        ws = Workspace(self)
        ws.write(usage_line(70000))
        for bad in ("abc", "-5", "0", "\u0664\u0660\u0660\u0660"):
            with self.subTest(bad=bad):
                assert self.check(ws.payload(), env={"CTXWARN_TOKENS": bad}).stdout is not None

    def test_config_json_threshold(self):
        ws = Workspace(self)
        ws.write(usage_line(30000))
        side = self.check(
            ws.payload(), setup=lambda home: write_config(home, {"idle_compact_tokens": 20000})
        )
        assert "Context is 30K" in self.message_of(side)

    def test_config_json_higher_threshold_silences(self):
        ws = Workspace(self)
        ws.write(usage_line(70000))
        side = self.check(
            ws.payload(), setup=lambda home: write_config(home, {"idle_compact_tokens": 100000})
        )
        assert side.stdout is None

    def test_second_run_is_held_back_by_cooldown(self):
        ws = Workspace(self)
        ws.write(usage_line(90000))
        first, second = self.run_steps([(ws.payload(), None), (ws.payload(), None)])
        assert first.stdout is not None
        assert second.stdout is None

    def test_zero_cooldown_repeats_the_warning(self):
        ws = Workspace(self)
        ws.write(usage_line(90000))
        first, second = self.run_steps(
            [(ws.payload(), None), (ws.payload(), None)], env=NO_COOLDOWN
        )
        assert first.stdout == second.stdout
        assert second.stdout is not None

    def test_new_lines_between_runs_are_scanned_incrementally(self):
        ws = Workspace(self)
        ws.write(usage_line(1000))
        steps = [(ws.payload(), None), (ws.payload(), lambda: ws.append(usage_line(90000)))]
        first, second = self.run_steps(steps)
        assert first.stdout is None
        assert second.stdout is not None

    def test_growth_warning_after_three_fast_samples(self):
        ws = Workspace(self)
        ws.write(usage_line(10000))
        steps = [(ws.payload(), None)]
        for tokens in (20000, 30000, 40000):
            steps.append((ws.payload(), lambda t=tokens: ws.append(usage_line(t))))
        results = self.run_steps(steps, env=NO_COOLDOWN)
        assert "Growth rate is" in self.message_of(results[-1])

    def test_growth_message_uses_ceiling_env(self):
        ws = Workspace(self)
        ws.write(usage_line(10000))
        steps = [(ws.payload(), None)]
        for tokens in (15000, 20000, 25000):
            steps.append((ws.payload(), lambda t=tokens: ws.append(usage_line(t))))
        results = self.run_steps(steps, env={**NO_COOLDOWN, "IDLE_COMPACT_CEILING": "50000"})
        assert "50K ceiling" in self.message_of(results[-1])

    def test_growth_with_fractional_rate_rounds_like_python(self):
        ws = Workspace(self)
        ws.write(usage_line(1000))
        steps = [(ws.payload(), None)]
        for tokens in (5000, 9001, 13002, 17003):
            steps.append((ws.payload(), lambda t=tokens: ws.append(usage_line(t))))
        self.run_steps(steps, env=NO_COOLDOWN)

    def test_bad_ceiling_env_means_the_default_when_growth_is_due(self):
        ws = Workspace(self)
        ws.write(usage_line(10000))
        steps = [(ws.payload(), None)]
        for tokens in (20000, 30000, 40000):
            steps.append((ws.payload(), lambda t=tokens: ws.append(usage_line(t))))
        results = self.run_steps(steps, env={**NO_COOLDOWN, "IDLE_COMPACT_CEILING": "abc"})
        assert "120K ceiling" in self.message_of(results[-1])

    def test_two_compaction_boundaries_warn(self):
        ws = Workspace(self)
        ws.write(compact_boundary_line() + compact_boundary_line())
        assert "compacted 2 times" in self.message_of(self.check(ws.payload()))

    def test_one_compaction_is_silent(self):
        ws = Workspace(self)
        ws.write(compact_boundary_line())
        assert self.check(ws.payload()).stdout is None

    def test_compact_summary_and_continued_messages_count(self):
        ws = Workspace(self)
        ws.write(summary_line() + continued_line() + continued_line())
        assert "compacted 3 times" in self.message_of(self.check(ws.payload()))

    def test_a_message_that_only_quotes_the_compaction_text_does_not_count(self):
        quote = "This session is being continued from a previous conversation"
        contents = [
            f"why do I see '{quote}'?",
            [{"type": "tool_result", "content": quote}],
            [{"type": "tool_result", "content": [{"type": "text", "text": quote}]}],
        ]
        lines = [json.dumps({"type": "user", "message": {"content": c}}) + "\n" for c in contents]
        ws = Workspace(self)
        ws.write(usage_line(90000) + "".join(lines))
        message = self.message_of(self.check(ws.payload()))
        assert "Context is 90K tokens" in message
        assert "compacted" not in message

    def test_compaction_resets_size_to_zero(self):
        ws = Workspace(self)
        ws.write(usage_line(90000) + compact_boundary_line())
        assert self.check(ws.payload()).stdout is None

    def test_compaction_warning_is_not_repeated_in_adaptive_mode_after_cooldown(self):
        ws = Workspace(self)
        ws.write(compact_boundary_line() * 3)
        first, second = self.run_steps(
            [(ws.payload(), None), (ws.payload(), None)], env=NO_COOLDOWN
        )
        assert first.stdout is not None
        assert second.stdout is None

    def test_one_compaction_with_boundary_and_summary_counts_once(self):
        ws = Workspace(self)
        ws.write(compaction_pair())
        assert self.check(ws.payload()).stdout is None

    def test_two_compactions_with_boundary_and_summary_count_twice(self):
        ws = Workspace(self)
        ws.write(compaction_pair() * 2)
        assert "compacted 2 times" in self.message_of(self.check(ws.payload()))

    def test_attachments_between_boundary_and_summary_count_once_each(self):
        attachment = json.dumps({"type": "attachment", "attachment": {"type": "file"}}) + "\n"
        pair = compact_boundary_line() + attachment * 3 + summary_line()
        ws = Workspace(self)
        ws.write(pair * 2)
        assert "compacted 2 times" in self.message_of(self.check(ws.payload()))

    def test_summary_only_legacy_compactions_are_counted(self):
        ws = Workspace(self)
        ws.write(summary_line() + usage_line(1000) + summary_line())
        assert "compacted 2 times" in self.message_of(self.check(ws.payload()))

    def test_boundary_and_summary_split_across_scans_count_once(self):
        ws = Workspace(self)
        ws.write(compact_boundary_line())
        steps = [(ws.payload(), None), (ws.payload(), lambda: ws.append(summary_line()))]
        results = self.run_steps(steps)
        assert results[-1].stdout is None

    def test_split_pair_after_an_earlier_compaction_counts_two(self):
        ws = Workspace(self)
        ws.write(compaction_pair() + compact_boundary_line())
        steps = [(ws.payload(), None), (ws.payload(), lambda: ws.append(summary_line()))]
        first, second = self.run_steps(steps, env=NO_COOLDOWN)
        assert "compacted 2 times" in self.message_of(first)
        assert second.stdout is None

    def test_compaction_limit_env(self):
        ws = Workspace(self)
        ws.write(compact_boundary_line())
        assert self.check(ws.payload(), env={"CTXWARN_COMPACTIONS": "1"}).stdout is not None

    def test_legacy_mode_size_message_uses_lowercase_k(self):
        ws = Workspace(self)
        ws.write(usage_line(90000))
        side = self.check(ws.payload(), env={"SMART_WARNINGS": "off"})
        assert "Context is 90k tokens" in self.message_of(side)

    def test_legacy_mode_has_no_cooldown(self):
        ws = Workspace(self)
        ws.write(usage_line(90000))
        first, second = self.run_steps(
            [(ws.payload(), None), (ws.payload(), None)], env={"SMART_WARNINGS": "off"}
        )
        assert first.stdout == second.stdout
        assert second.stdout is not None

    def test_legacy_mode_warns_about_compactions_once(self):
        ws = Workspace(self)
        ws.write(compact_boundary_line() * 2)
        first, second = self.run_steps(
            [(ws.payload(), None), (ws.payload(), None)], env={"SMART_WARNINGS": "off"}
        )
        assert first.stdout is not None
        assert second.stdout is None

    def test_legacy_mode_warns_again_when_compactions_grow(self):
        ws = Workspace(self)
        ws.write(compact_boundary_line() * 2)
        steps = [(ws.payload(), None), (ws.payload(), lambda: ws.append(compact_boundary_line()))]
        first, second = self.run_steps(steps, env={"SMART_WARNINGS": "off"})
        assert "compacted 3 times" in self.message_of(second)

    def test_size_and_compaction_warnings_join_with_a_space(self):
        ws = Workspace(self)
        ws.write(usage_line(90000) + compact_boundary_line() * 2 + usage_line(95000))
        message = self.message_of(self.check(ws.payload()))
        assert (
            "Consider /compact, or /clear if this is a new task. This session has compacted"
            in message
        )

    def test_missing_transcript_is_silent(self):
        ws = Workspace(self)
        assert self.check(ws.payload()).stdout is None

    def test_empty_transcript_is_silent(self):
        ws = Workspace(self)
        ws.write("")
        assert self.check(ws.payload()).stdout is None

    def test_empty_transcript_path(self):
        assert self.check({"transcript_path": ""}).stdout is None

    def test_payload_without_transcript_path(self):
        assert self.check({"hook_event_name": "UserPromptSubmit"}).stdout is None

    def test_transcript_path_that_is_not_a_string_is_treated_as_empty_by_rust(self):
        homes = self.homes()
        side = run_side(self.commands()[1], homes[1], {"transcript_path": 5}, None, ())
        assert side.returncode == 0
        assert side.stdout is None

    def test_transcript_path_is_a_directory(self):
        ws = Workspace(self)
        self.check({"transcript_path": str(ws.dir)})

    def test_bad_json_on_stdin(self):
        side = self.check("{not json")
        assert side.returncode == 0
        assert side.stdout is None

    def test_empty_stdin(self):
        assert self.check(None).stdout is None

    def test_non_object_event_does_not_crash_the_rust_side(self):
        homes = self.homes()
        side = run_side(self.commands()[1], homes[1], [1, 2], None, ())
        assert side.returncode == 0
        assert side.stdout is None

    def test_line_still_being_written_is_not_counted(self):
        ws = Workspace(self)
        ws.write(usage_line(1000) + usage_line(90000).rstrip("\n"))
        assert self.check(ws.payload()).stdout is None

    def test_partial_line_is_read_once_it_is_finished(self):
        ws = Workspace(self)
        partial = usage_line(90000)
        ws.write(partial[:20])
        steps = [(ws.payload(), None), (ws.payload(), lambda: ws.write(partial))]
        first, second = self.run_steps(steps)
        assert first.stdout is None
        assert second.stdout is not None

    def test_truncated_transcript_resets_state(self):
        ws = Workspace(self)
        ws.write(usage_line(90000) * 10)
        steps = [(ws.payload(), None), (ws.payload(), lambda: ws.write(usage_line(100)))]
        first, second = self.run_steps(steps, env=NO_COOLDOWN)
        assert first.stdout is not None
        assert second.stdout is None

    def test_garbage_lines_are_skipped(self):
        ws = Workspace(self)
        ws.write('not json "usage"\n[1,2]\n{"message": {}}\n' + usage_line(90000))
        assert self.check(ws.payload()).stdout is not None

    def test_usage_in_non_object_message_is_skipped(self):
        ws = Workspace(self)
        ws.write(json.dumps({"message": {"usage": {}}}) + "\n" + usage_line(70000))
        assert self.check(ws.payload()).stdout is not None

    def test_invalid_utf8_bytes_are_ignored(self):
        ws = Workspace(self)
        line = usage_line(90000).encode().replace(b"message", b"mess\xffage\xfe")
        ws.write(b"\xff\xfe junk\n" + line.replace(b"mess\xffage\xfe", b"message"), binary=True)
        assert self.check(ws.payload()).stdout is not None

    def test_non_ascii_text_in_lines(self):
        ws = Workspace(self)
        ws.write(
            json.dumps({"type": "user", "message": {"content": "héllo wörld ☃"}})
            + "\n"
            + usage_line(70000)
        )
        assert self.check(ws.payload()).stdout is not None

    def test_usage_line_with_a_lone_surrogate_is_still_counted(self):
        ws = Workspace(self)
        line = json.dumps(
            {"message": {"content": "cut emoji \ud83d", "usage": {"input_tokens": 70000}}}
        )
        ws.write(line + "\n")
        assert "Context is 70K tokens" in self.message_of(self.check(ws.payload()))

    def test_zero_time_budget_stops_before_scanning(self):
        ws = Workspace(self)
        ws.write(usage_line(90000))
        assert self.check(ws.payload(), env={"HOOK_TIME_BUDGET_MS": "0"}).stdout is None

    def test_odd_usage_lines_count_as_no_usage_on_both_sides(self):
        odd_lines = [
            "[1]",
            '"text"',
            "7",
            "null",
            '{"message": "x"}',
            '{"message": null}',
            '{"message": [1]}',
            '{"message": {"usage": "x"}}',
            '{"message": {"usage": [1, 2]}}',
            '{"message": {"usage": null}}',
            '{"message": {"usage": {"input_tokens": null}}}',
            '{"message": {"usage": {"input_tokens": "90000"}}}',
            '{"message": {"usage": {"input_tokens": true}}}',
            '{"message": {"usage": {"input_tokens": 90000.9}}}',
            '{"message": {"usage": {"input_tokens": -5}}}',
            '{"message": {"usage": {"input_tokens": NaN}}}',
            '{"message": {"usage": {"input_tokens": Infinity}}}',
            '{"message": {"usage": {"input_tokens": 1e400}}}',
            '{"message": {"usage": {"input_tokens": 99999999999999999999, "cache_read_input_tokens": 9223372036854775807}}}',
            '{"message": {"usage": {"input_tokens": {"a": 1}, "cache_read_input_tokens": 80000}}}',
            '{"message": {"usage": {"input_tokens": 1' + "0" * 400 + "}}}",
        ]
        for odd in odd_lines:
            with self.subTest(line=odd):
                self.workspaces = []
                ws = Workspace(self)
                ws.write(usage_line(70000) + odd + "\n")
                self.check(ws.payload())

    def test_signals_file_matches(self):
        ws = Workspace(self)
        ws.write(usage_line(12345) + compact_boundary_line())
        self.check(ws.payload())

    def test_corrupt_scan_state_file_is_replaced(self):
        ws = Workspace(self)
        ws.write(usage_line(90000))
        homes = self.homes()
        name = hashlib.md5(str(ws.transcript).encode()).hexdigest()
        for command, home in zip(self.commands(), homes):
            directory = home / STATE_REL
            directory.mkdir(parents=True)
            (directory / name).write_text("{broken", encoding="utf-8", newline="\n")
        results = [run_side(c, h, ws.payload(), None, ()) for c, h in zip(self.commands(), homes)]
        assert results[1].stdout == results[0].stdout
        assert snapshot_scan_state(homes[1]) == snapshot_scan_state(homes[0])

    def test_state_dir_env_override_moves_the_scan_state_in_rust(self):
        ws = Workspace(self)
        ws.write(usage_line(90000))
        override = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, override, True)
        home = self.homes()[1]
        side = run_side(
            self.commands()[1], home, ws.payload(), {"CTXWARN_STATE_DIR": str(override)}, ()
        )
        assert side.stdout is not None
        assert len([p for p in override.iterdir() if not p.name.startswith(".")]) == 1
        assert snapshot_scan_state(home) == {}

    def test_two_sessions_write_their_own_signal_files(self):
        first, second = Workspace(self), Workspace(self)
        first.write(usage_line(90000))
        second.write(usage_line(1000))
        steps = [
            (first.payload(session_id="session-a"), None),
            (second.payload(session_id="session-b"), None),
        ]
        last = self.run_steps(steps)
        assert last[1].state["signals/sessions/session-b.json"]["tokens"] == 1000
        assert last[1].state["signals/sessions/session-a.json"]["tokens"] == 90000

    def test_unsafe_session_ids_are_made_safe(self):
        ws = Workspace(self)
        ws.write(usage_line(5000))
        side = self.check(ws.payload(session_id="../x y"))
        assert "signals/sessions/___x_y.json" in side.state

    def test_long_and_non_string_session_ids(self):
        ws = Workspace(self)
        ws.write(usage_line(5000))
        long_side = self.check(ws.payload(session_id="s" * 100))
        assert f"signals/sessions/{'s' * 64}.json" in long_side.state
        for value in (7, None, ""):
            with self.subTest(value=value):
                self.check(ws.payload(session_id=value))

    def test_old_files_are_pruned_the_same_way(self):
        ws = Workspace(self)
        ws.write(usage_line(5000))
        side = self.check(ws.payload(session_id="now"), setup=plant_old_files)
        assert "signals/sessions/old.json" not in side.state
        assert "signals/sessions/young.json" in side.state

    def test_old_temp_files_left_by_a_killed_hook_are_pruned(self):
        ws = Workspace(self)
        ws.write(usage_line(5000))
        orphans = (f".{GOOD_HEX}.4242.tmp", f"{GOOD_HEX}.tmp")

        def plant(home):
            for name in (*orphans, "keep.tmp"):
                write_aged(home / STATE_REL / name, 20)

        homes = self.homes()
        for command, home in zip(self.commands(), homes):
            plant(home)
            run_side(command, home, ws.payload(), None, ())
        for home in homes:
            left = {p.name for p in (home / STATE_REL).iterdir()}
            assert not left & set(orphans), left
            assert "keep.tmp" in left

    def test_pruning_waits_a_day_after_the_stamp(self):
        ws = Workspace(self)
        ws.write(usage_line(5000))
        self.run_steps(
            [
                (ws.payload(session_id="one"), None),
                (ws.payload(session_id="one"), lambda: None),
            ],
            setup=plant_old_files,
        )

    def test_invalid_env_numbers_mean_the_defaults(self):
        ws = Workspace(self)
        ws.write(usage_line(70000))
        for name in (
            "CTXWARN_TOKENS",
            "CTXWARN_COMPACTIONS",
            "HOOK_TIME_BUDGET_MS",
            "CTXWARN_COOLDOWN",
        ):
            with self.subTest(name=name):
                side = self.check(ws.payload(), env={name: "abc"})
                assert "Context is 70K" in self.message_of(side)

    def test_invalid_config_values_are_skipped(self):
        ws = Workspace(self)
        ws.write(usage_line(30000))
        for value in (True, False, 0, -5, "20000", 5000, None):
            with self.subTest(value=value):
                side = self.check(
                    ws.payload(),
                    setup=lambda home, v=value: write_config(home, {"idle_compact_tokens": v}),
                )
                assert side.stdout is None


if __name__ == "__main__":
    unittest.main()
