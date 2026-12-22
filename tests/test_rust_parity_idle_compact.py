"""The Rust idle-compact must match the Python hook on exit code, stdout and every state file.

A fake `ps` and a fake `osascript` sit first on PATH, so nothing reaches a real iTerm2. By default the fake
`ps` finds no terminal, so the hook path stops at the no-tty branch. TestDetachedWorker sets FAKE_TTY so the hook
really detaches a worker, and the fake `osascript` only answers "sent" when the screen it is handed matches the
screen it showed, like the AppleScript does.
"""

import json
import os
import re
import stat
import sys
import tempfile
import time
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).parent))

from rust_parity import (
    HOOKS_DIR,
    STATE_REL,
    ParityCase,
    binary_path,
    run_pair,
    run_side,
    skip_on_windows,
    skip_without,
)

NOT_ON_WINDOWS = "idle-compact drives iTerm2 and is not built for Windows"

FIXED_MTIME = 1_700_000_000
FAKE_BIN = Path(tempfile.mkdtemp(prefix="idle-compact-fakebin-"))
FAKE_PS = r"""#!/bin/sh
[ -n "$FAKE_PS_LOG" ] && echo "$4" >> "$FAKE_PS_LOG"
[ -n "$FAKE_PS_PROCS" ] && [ -f "$FAKE_PS_PROCS/$4" ] && { cat "$FAKE_PS_PROCS/$4"; exit 0; }
[ "$1" = "-axo" ] && [ -n "$FAKE_PS_TABLE" ] && { cat "$FAKE_PS_TABLE"; exit 0; }
[ "$4" = "${FAKE_PS_GONE_PID:-none}" ] && exit 0
[ -f "$HOME/sent.flag" ] && [ "$4" = "${FAKE_PS_GONE_AFTER_SEND:-none}" ] && exit 0
echo "1 ${FAKE_TTY:-??}"
"""
FAKE_OSASCRIPT = r"""#!/bin/sh
if [ "$#" = 4 ]; then
  [ -n "$FAKE_OSA_ARGV_LOG" ] && printf 'probe|%s|%s\n' "$3" "$4" >> "$FAKE_OSA_ARGV_LOG"
  if [ "$4" = "$FAKE_PROBE_YES_APP" ]; then echo yes; else echo no; fi
  exit 0
fi
if [ -n "$FAKE_OSA_ARGV_LOG" ]; then
  printf '%s|%s|%s|%s|%s\n' "$#" "$4" "$3" "$6" "$([ -n "$5" ] && echo file || echo empty)" >> "$FAKE_OSA_ARGV_LOG"
fi
if [ -n "$FAKE_OSA_LOG" ]; then
  echo "$4 pid=$PPID pgid=$(/bin/ps -o pgid= -p $PPID | tr -d ' ')" >> "$FAKE_OSA_LOG"
fi
if [ "$4" = read ] && [ -n "$FAKE_SCREEN_FILE" ]; then
  cat "$FAKE_SCREEN_FILE"
elif [ "$4" = read ]; then
  printf "%s\n" "${FAKE_SCREEN:-❯}"
elif { [ -n "$FAKE_SCREEN_FILE" ] && cmp -s "$5" "$FAKE_SCREEN_FILE"; } || \
     { [ -z "$FAKE_SCREEN_FILE" ] && [ "$(cat "$5"; printf x)" = "${FAKE_SCREEN_AT_SEND:-${FAKE_SCREEN:-❯}}x" ]; }; then
  touch "$HOME/sent.flag"
  if [ -n "$FAKE_BREAK_LOCK_NOW" ]; then
    rm -f "$HOME/.claude/context-guard/idle-compact.lock"
    mkdir "$HOME/.claude/context-guard/idle-compact.lock"
  fi
  if [ -n "$FAKE_BREAK_LOCK_ON_SEND" ]; then
    (sleep "$FAKE_BREAK_LOCK_ON_SEND"; rm -f "$HOME/.claude/context-guard/idle-compact.lock"; mkdir "$HOME/.claude/context-guard/idle-compact.lock") >/dev/null 2>&1 &
  fi
  [ -n "$FAKE_APPEND_ON_SEND" ] && printf "%s\n" "$FAKE_APPEND_ON_SEND" >> "$HOME/t.jsonl"
  echo sent
else
  echo screen-changed
fi
"""
SAFE_PATH = f"{FAKE_BIN}:/usr/bin:/bin"
BASE_ENV = {
    "PATH": SAFE_PATH,
    "IDLE_COMPACT_AUTO_CALIBRATE": "off",
    "IDLE_COMPACT_CONFIRM_SECONDS": "0",
}
SCREEN_BYTES = 3_000_000
PROMPT = "❯"
BOUNDARY_LINE = json.dumps({"type": "system", "subtype": "compact_boundary"})
WORKER_KWARGS = {
    "threshold": 60000,
    "ceiling": 120000,
    "threshold_source": "default",
    "cwd": "/work",
    "session_id": "s1",
    "tokens": 90000,
}


def install_fake(name, text):
    path = FAKE_BIN / name
    path.write_text(text, encoding="utf-8")
    path.chmod(path.stat().st_mode | stat.S_IXUSR)


install_fake("ps", FAKE_PS)
install_fake("osascript", FAKE_OSASCRIPT)
NO_OSASCRIPT_BIN = Path(tempfile.mkdtemp(prefix="idle-compact-noosa-"))
(NO_OSASCRIPT_BIN / "ps").write_text(FAKE_PS, encoding="utf-8")
(NO_OSASCRIPT_BIN / "ps").chmod(0o755)
NO_OSASCRIPT_ENV = {"PATH": str(NO_OSASCRIPT_BIN)}


def usage(total, read=0, creation=None, **extra):
    body = {
        "input_tokens": total - read,
        "cache_creation_input_tokens": 0,
        "cache_read_input_tokens": read,
    }
    if creation:
        body["cache_creation"] = creation
    return {"type": "assistant", "message": {"usage": body}, **extra}


def compact_boundary():
    return {"type": "system", "subtype": "compact_boundary"}


def write_transcript(home, entries, trailing=""):
    path = home / "t.jsonl"
    path.write_text(
        "".join(json.dumps(e) + "\n" for e in entries) + trailing, encoding="utf-8", newline="\n"
    )
    os.utime(path, (FIXED_MTIME, FIXED_MTIME))
    return str(path)


def state_file(home, name, content):
    state = home / STATE_REL
    state.mkdir(parents=True, exist_ok=True)
    text = content if isinstance(content, str) else json.dumps(content)
    (state / name).write_text(text, encoding="utf-8", newline="\n")


def with_transcript(entries, extra=None):
    def setup(home):
        write_transcript(home, entries)
        if extra:
            extra(home)

    return setup


def idle_payload(home, **fields):
    return {
        "notification_type": "idle_prompt",
        "session_id": "s1",
        "cwd": "/work",
        "transcript_path": str(home / "t.jsonl"),
        **fields,
    }


PAUSE_TIME_KEYS = ("seconds_after_idle", "until", "paused_until")


def scrub_row(row):
    if isinstance(row, dict):
        for key in PAUSE_TIME_KEYS:
            if key in row:
                row[key] = "<TIME>"
        for value in row.values():
            scrub_row(value)
    elif isinstance(row, list):
        for value in row:
            scrub_row(value)


def scrub_timing(side):
    scrub_row(side.state)
    ended = side.state.get("ended-sessions.json")
    if isinstance(ended, dict):
        side.state["ended-sessions.json"] = dict.fromkeys(ended, "<TIME>")


def worker_args(
    session="s1", mtime="1.0", tty="/dev/ttys099", kwargs=WORKER_KWARGS, offset="0", owner=None
):
    args = ["--worker", session, "<PATH>", mtime, tty]
    if kwargs is not None:
        args.append(kwargs if isinstance(kwargs, str) else json.dumps(kwargs))
    if offset is not None:
        args.append(offset)
    if owner is not None:
        args.append(owner)
    return args


@skip_on_windows(NOT_ON_WINDOWS)
@skip_without("idle-compact")
class IdleCompactParity(ParityCase):
    def check(self, payload, setup=None, env=None, args=()):
        python, rust = run_pair(
            "idle-compact",
            "idle-compact",
            payload,
            setup=setup,
            env={**BASE_ENV, **(env or {})},
            args=args,
        )
        scrub_timing(python)
        scrub_timing(rust)
        self.assert_parity(python, rust)
        return python

    def results(self, side):
        rows = side.state.get("log.jsonl", [])
        return [row.get("result") or row.get("event") for row in rows if isinstance(row, dict)]

    def check_results(self, payload, setup, expected, env=None):
        python = self.check(payload, setup, env)
        assert self.results(python) == expected
        return python

    def check_worker(self, entries, trailing="", env=None, **kwargs):
        def setup(home):
            write_transcript(home, entries, trailing)

        python, rust = self.run_worker_pair(setup, worker_args(**kwargs), env)
        scrub_timing(python)
        scrub_timing(rust)
        self.assert_parity(python, rust)
        assert raw_state_shape(rust.home) == raw_state_shape(python.home)
        return python

    def run_worker_pair(self, setup, args, env):
        sides = []
        for command in (
            [sys.executable, str(HOOKS_DIR / "idle-compact")],
            [str(binary_path("idle-compact"))],
        ):
            home = Path(tempfile.mkdtemp())
            setup(home)
            filled = [str(home / "t.jsonl") if a == "<PATH>" else a for a in args]
            sides.append(run_side(command, home, None, {**BASE_ENV, **(env or {})}, filled))
        return tuple(sides)


class TestDecisionBranches(IdleCompactParity):
    def test_other_notification_types_do_nothing(self):
        python = self.check(
            lambda h: {
                "notification_type": "permission_prompt",
                "transcript_path": str(h / "t.jsonl"),
            },
            with_transcript([usage(90000)]),
        )
        assert python.state == {}

    def test_below_threshold_is_skipped(self):
        self.check_results(idle_payload, with_transcript([usage(30000)]), ["skipped"])

    def test_above_threshold_without_gain_is_skipped_for_low_gain(self):
        self.check_results(
            idle_payload, with_transcript([usage(70000)]), ["skipped-low-gain", "skipped"]
        )

    def test_large_baseline_scales_min_gain(self):
        """Fix #2 parity: large baseline scales min_gain proportionally."""
        # base=140k, tokens=160k, gain=20k. Scaled min_gain = max(40k, 140k*0.15=21k) = 40k.
        # gain(20k) < min_gain(40k) -> skipped-low-gain
        # Ceiling must be above 160k so the ceiling bypass does not fire first.
        entries = [usage(140000), usage(160000)]
        self.check_results(
            idle_payload,
            with_transcript(entries),
            ["skipped-low-gain", "skipped"],
            env={"IDLE_COMPACT_CEILING": "200000"},
        )

    def test_near_ceiling_bypass_overrides_gain_check(self):
        """Fix #2 parity: tokens >= 90% of ceiling bypass gain check."""
        # ceiling=120k, tokens=110k (91.7% of ceiling). Even with low gain,
        # near-ceiling bypass should allow compaction.
        entries = [usage(100000), usage(110000)]
        self.check_results(idle_payload, with_transcript(entries), ["needs-compact", "no-tty"])

    def test_fractional_ninety_percent_of_the_ceiling_does_not_bypass_the_gain_check_early(self):
        entries = [usage(130000), usage(135000, read=100)]
        self.check_results(
            idle_payload,
            with_transcript(entries),
            ["skipped-low-gain", "skipped"],
            env={"IDLE_COMPACT_CEILING": "150001"},
        )

    def test_configured_min_gain_above_twice_the_default_is_not_capped(self):
        entries = [usage(20000), usage(110000, read=100)]
        self.check_results(
            idle_payload,
            with_transcript(entries),
            ["skipped-low-gain", "skipped"],
            env={"IDLE_COMPACT_CEILING": "200000", "IDLE_COMPACT_MIN_GAIN": "100000"},
        )

    def test_high_cache_ratio_is_skipped(self):
        entries = [usage(20000), usage(70000, read=65000)]
        self.check_results(idle_payload, with_transcript(entries), ["skipped-cache", "skipped"])

    def test_low_cache_ratio_needs_compact_and_stops_at_no_tty(self):
        entries = [usage(20000), usage(70000, read=1000)]
        self.check_results(idle_payload, with_transcript(entries), ["needs-compact", "no-tty"])

    def test_ceiling_compacts_despite_cache_ratio(self):
        entries = [usage(20000), usage(130000, read=129000)]
        self.check_results(idle_payload, with_transcript(entries), ["needs-compact", "no-tty"])

    def test_threshold_from_env(self):
        entries = [usage(5000), usage(30000, read=100)]
        self.check_results(
            idle_payload,
            with_transcript(entries),
            ["needs-compact", "no-tty"],
            env={"IDLE_COMPACT_TOKENS": "25000", "IDLE_COMPACT_MIN_GAIN": "10000"},
        )

    def test_ceiling_from_env(self):
        entries = [usage(5000), usage(100000, read=99000)]
        self.check_results(
            idle_payload,
            with_transcript(entries),
            ["needs-compact", "no-tty"],
            env={"IDLE_COMPACT_CEILING": "90000"},
        )

    def test_cache_ratio_from_env(self):
        entries = [usage(20000), usage(70000, read=35000)]
        self.check_results(
            idle_payload,
            with_transcript(entries),
            ["skipped-cache", "skipped"],
            env={"IDLE_COMPACT_CACHE_RATIO": "0.4"},
        )

    def test_min_gain_from_env_with_bad_value_falls_back(self):
        self.check(
            idle_payload, with_transcript([usage(70000)]), env={"IDLE_COMPACT_MIN_GAIN": "lots"}
        )

    def test_config_json_overrides(self):
        def extra(home):
            state_file(
                home, "config.json", {"idle_compact_tokens": 20000, "idle_compact_cache_ratio": 0.5}
            )

        entries = [usage(5000), usage(60000, read=20000)]
        self.check_results(
            idle_payload, with_transcript(entries, extra), ["needs-compact", "no-tty"]
        )

    def test_env_beats_config_json(self):
        def extra(home):
            state_file(home, "config.json", {"idle_compact_tokens": 20000})

        self.check_results(
            idle_payload,
            with_transcript([usage(30000)], extra),
            ["skipped"],
            env={"IDLE_COMPACT_TOKENS": "50000"},
        )

    def test_bad_config_json_is_ignored(self):
        def extra(home):
            state_file(home, "config.json", "{broken")

        self.check(idle_payload, with_transcript([usage(30000)], extra))

    def test_calibrated_threshold_for_the_project(self):
        def extra(home):
            state_file(
                home, "calibrated_thresholds.json", {os.getcwd(): {"compact_threshold": 25000}}
            )

        entries = [usage(5000), usage(30000, read=100)]
        self.check(
            idle_payload, with_transcript(entries, extra), env={"IDLE_COMPACT_MIN_GAIN": "10000"}
        )

    def test_learned_trigger_lowers_the_ceiling(self):
        # Fix #4: effective_ceiling floors at configured ceiling (120k).
        # Fix #1 parity: ceiling check runs first (75k < 120k -> no bypass),
        # then threshold (75k >= 60k -> pass), then gain check (gain=70k >= 40k -> pass),
        # then cache ratio (read=74k/75k=0.987 >= 0.85 -> skipped-cache).
        def extra(home):
            samples = [{"id": f"u{i}", "tokens": t} for i, t in enumerate([90000, 95000, 100000])]
            state_file(home, "compact-points.json", {"default": samples})

        entries = [usage(5000), usage(75000, read=74000)]
        self.check_results(
            idle_payload, with_transcript(entries, extra), ["skipped-cache", "skipped"]
        )

    def test_window_setting_lowers_the_ceiling(self):
        # Fix #4: CLAUDE_CODE_AUTO_COMPACT_WINDOW=100000 would cap ceiling at
        # 48000, but the floor keeps it at max(120000, 60000+20000)=120000.
        # Fix #1 parity: ceiling check (65k < 120k -> no bypass), threshold
        # (65k >= 60k -> pass), gain (60k >= 40k -> pass), cache (64k/65k=0.985
        # >= 0.85 -> skipped-cache).
        entries = [usage(5000), usage(65000, read=64000)]
        self.check_results(
            idle_payload,
            with_transcript(entries),
            ["skipped-cache", "skipped"],
            env={"CLAUDE_CODE_AUTO_COMPACT_WINDOW": "100000"},
        )

    def test_debug_logs_a_compact_point_that_would_have_lowered_the_ceiling(self):
        entries = [usage(5000), usage(65000, read=64000)]
        self.check_results(
            idle_payload,
            with_transcript(entries),
            ["ceiling-floor-applied", "skipped-cache", "skipped"],
            env={"CLAUDE_CODE_AUTO_COMPACT_WINDOW": "100000", "IDLE_COMPACT_DEBUG": "1"},
        )

    def test_window_setting_too_small_is_ignored(self):
        entries = [usage(5000), usage(65000, read=64000)]
        self.check(
            idle_payload, with_transcript(entries), env={"CLAUDE_CODE_AUTO_COMPACT_WINDOW": "40000"}
        )

    def test_compact_marker_resets_the_context(self):
        entries = [usage(90000), compact_boundary()]
        self.check_results(idle_payload, with_transcript(entries), ["skipped"])

    def test_base_after_marker_counts_the_gain(self):
        entries = [usage(90000), compact_boundary(), usage(20000), usage(75000, read=100)]
        self.check_results(idle_payload, with_transcript(entries), ["needs-compact", "no-tty"])

    def test_sidechain_and_synthetic_usage_are_ignored(self):
        entries = [
            usage(20000),
            usage(95000, isSidechain=True),
            {
                "type": "assistant",
                "message": {"model": "<synthetic>", "usage": {"input_tokens": 99000}},
            },
        ]
        self.check(idle_payload, with_transcript(entries))

    def test_garbage_lines_in_the_transcript_are_skipped(self):
        def setup(home):
            write_transcript(
                home, [usage(20000), usage(70000, read=10)], trailing="not json\n[1]\n"
            )

        self.check_results(idle_payload, setup, ["needs-compact", "no-tty"])

    def test_long_transcript_is_read_from_the_tail(self):
        filler = [{"type": "user", "message": {"content": "x" * 5000}} for _ in range(600)]
        self.check(idle_payload, with_transcript(filler + [usage(20000), usage(70000, read=10)]))

    def test_empty_transcript(self):
        self.check(idle_payload, with_transcript([]))

    def test_already_handled_claim_stops_before_a_worker(self):
        def extra(home):
            state_file(
                home,
                "idle-compact.json",
                {"s1": {"status": "done", "mtime": float(FIXED_MTIME), "ts": time.time()}},
            )

        entries = [usage(20000), usage(70000, read=10)]
        self.check_results(
            idle_payload,
            with_transcript(entries, extra),
            ["needs-compact", "already-handled"],
            env={"FAKE_TTY": "ttys099"},
        )

    def test_pending_claim_inside_its_wait_is_handled(self):
        def extra(home):
            state_file(
                home,
                "idle-compact.json",
                {
                    "s1": {
                        "status": "pending",
                        "mtime": float(FIXED_MTIME),
                        "ts": time.time(),
                        "wait": 900,
                    }
                },
            )

        entries = [usage(20000), usage(70000, read=10)]
        self.check_results(
            idle_payload,
            with_transcript(entries, extra),
            ["needs-compact", "already-handled"],
            env={"FAKE_TTY": "ttys099"},
        )

    def test_idle_compact_off_does_nothing(self):
        python = self.check(
            idle_payload, with_transcript([usage(90000)]), env={"IDLE_COMPACT": "off"}
        )
        assert python.state == {}

    def test_payload_cwd_missing_uses_current_directory(self):
        self.check(
            lambda h: {"notification_type": "idle_prompt", "transcript_path": str(h / "t.jsonl")},
            with_transcript([usage(30000)]),
        )


class TestFailOpen(IdleCompactParity):
    def test_missing_transcript_file_logs_an_error(self):
        python = self.check(lambda h: idle_payload(h, transcript_path=str(h / "gone.jsonl")))
        assert self.results(python) == ["error"]

    def test_missing_transcript_path_is_skipped(self):
        self.check_results(
            lambda h: {"notification_type": "idle_prompt", "session_id": "s1"}, None, ["skipped"]
        )

    def test_empty_transcript_path_is_skipped(self):
        self.check_results(lambda h: idle_payload(h, transcript_path=""), None, ["skipped"])

    def test_transcript_path_that_is_a_directory(self):
        self.check(lambda h: idle_payload(h, transcript_path=str(h)))

    def test_empty_stdin(self):
        self.check("", None)

    def test_bad_json(self):
        self.check("not json", None)

    def test_json_with_extra_data(self):
        self.check("{} x", None)

    def test_non_object_json(self):
        for text in ("[]", "null", '"text"', "5"):
            with self.subTest(text=text):
                self.check(text, None)

    def test_idle_payload_without_notification_type(self):
        self.check({"transcript_path": "/x"}, None)


class TestRegret(IdleCompactParity):
    def regret_setup(self, turns=5, sent_tokens=100000, session="s1"):
        entries = [usage(10000), compact_boundary()] + [usage(40000 + i) for i in range(turns)]

        def extra(home):
            record = {
                "ts": time.time(),
                "tokens": sent_tokens,
                "compacted": True,
                "decision": "sent",
                "session_id": session,
            }
            state_file(home, "session-outcomes.jsonl", json.dumps(record) + "\n")

        return with_transcript(entries, extra)

    def test_regret_is_recorded_after_enough_turns(self):
        python = self.check(idle_payload, self.regret_setup())
        assert "regret" in self.results(python)
        assert "regret_turns" in python.state["idle-compact.json"]["s1"]

    def test_regret_skips_rows_that_are_not_objects(self):
        setup = self.regret_setup()

        def with_junk(home):
            setup(home)
            path = home / ".claude" / "context-guard" / "session-outcomes.jsonl"
            path.write_text("null\n[1, 2]\n5\n{bad\n" + path.read_text())

        python = self.check(idle_payload, with_junk)
        assert "regret" in self.results(python)

    def test_regret_waits_for_enough_turns(self):
        python = self.check(idle_payload, self.regret_setup(turns=4))
        assert "regret" not in self.results(python)

    def test_regret_needs_a_sent_record_for_this_session(self):
        python = self.check(idle_payload, self.regret_setup(session="other"))
        assert "regret" not in self.results(python)

    def test_regret_is_measured_once_per_depth(self):
        def extra(home):
            self.regret_setup()(home)
            state_file(
                home,
                "idle-compact.json",
                {"s1": {"status": "done", "mtime": 1.0, "ts": time.time(), "regret_turns": 5}},
            )

        python = self.check(idle_payload, extra)
        assert "regret" not in self.results(python)

    def test_regret_is_capped_at_one(self):
        python = self.check(idle_payload, self.regret_setup(sent_tokens=1000))
        assert "regret" in self.results(python)


class TestAutoCalibrate(IdleCompactParity):
    def outcomes(self, count):
        return "".join(
            json.dumps({"ts": time.time(), "tokens": 1, "compacted": False}) + "\n"
            for _ in range(count)
        )

    def test_enough_new_outcomes_start_a_run_until_the_switch_is_off(self):
        def extra(home):
            state_file(home, "session-outcomes.jsonl", self.outcomes(12))
            state_file(home, "python", sys.executable)

        setup = with_transcript([usage(30000)], extra)
        unset = self.check(idle_payload, setup, env={"IDLE_COMPACT_AUTO_CALIBRATE": ""})
        assert "auto-calibrate" in self.results(unset)
        off = self.check(idle_payload, setup, env={"IDLE_COMPACT_AUTO_CALIBRATE": " OFF "})
        assert "auto-calibrate" not in self.results(off)

    def test_rows_that_are_not_objects_do_not_stop_a_run(self):
        def extra(home):
            junk = 'null\n"s"\n[1, 2]\n5\n{bad\n'
            state_file(home, "session-outcomes.jsonl", junk + self.outcomes(12))
            state_file(home, "python", sys.executable)

        python = self.check(
            idle_payload,
            with_transcript([usage(30000)], extra),
            env={"IDLE_COMPACT_AUTO_CALIBRATE": ""},
        )
        assert "auto-calibrate" in self.results(python)

    def test_recent_calibration_blocks_a_new_run(self):
        def extra(home):
            state_file(home, "calibrated_thresholds.json", {})
            state_file(home, "session-outcomes.jsonl", self.outcomes(8))

        python = self.check(
            idle_payload,
            with_transcript([usage(30000)], extra),
            env={"IDLE_COMPACT_AUTO_CALIBRATE": ""},
        )
        assert "auto-calibrate" not in self.results(python)

    def test_too_few_new_outcomes_do_not_trigger(self):
        def extra(home):
            state_file(home, "session-outcomes.jsonl", self.outcomes(3))

        python = self.check(
            idle_payload,
            with_transcript([usage(30000)], extra),
            env={"IDLE_COMPACT_AUTO_CALIBRATE": ""},
        )
        assert "auto-calibrate" not in self.results(python)

    def snapshot_outcomes(self, source, count):
        return "".join(
            json.dumps({"ts": time.time(), "tokens": 1, "compacted": False, "source": source})
            + "\n"
            for _ in range(count)
        )

    def test_snapshot_records_do_not_trigger(self):
        def extra(home):
            text = self.snapshot_outcomes("session-snapshot", 6)
            text += self.snapshot_outcomes("stop-hook", 6)
            state_file(home, "session-outcomes.jsonl", text)

        python = self.check(
            idle_payload,
            with_transcript([usage(30000)], extra),
            env={"IDLE_COMPACT_AUTO_CALIBRATE": ""},
        )
        assert "auto-calibrate" not in self.results(python)

    def test_few_real_records_among_snapshots_do_not_trigger(self):
        def extra(home):
            text = self.snapshot_outcomes("session-snapshot", 9) + self.outcomes(3)
            state_file(home, "session-outcomes.jsonl", text)

        python = self.check(
            idle_payload,
            with_transcript([usage(30000)], extra),
            env={"IDLE_COMPACT_AUTO_CALIBRATE": ""},
        )
        assert "auto-calibrate" not in self.results(python)

    def test_broken_outcomes_file_does_not_trigger(self):
        def extra(home):
            state_file(home, "session-outcomes.jsonl", "garbage\n" * 9)

        self.check(
            idle_payload,
            with_transcript([usage(30000)], extra),
            env={"IDLE_COMPACT_AUTO_CALIBRATE": ""},
        )


class TestLostOutcomes(IdleCompactParity):
    ENV = {"IDLE_COMPACT_WAIT": "300", "IDLE_COMPACT_CONFIRM_SECONDS": "300"}

    def row(self, age, session="s1", compacted=None, **extra):
        return {
            "ts": time.time() - age,
            "tokens": 90000,
            "compacted": compacted,
            "cwd": "/work",
            "threshold": 60000,
            "ceiling": 120000,
            "threshold_source": "default",
            "would_compact": True,
            "session_id": session,
            **extra,
        }

    def check_rows(self, rows, env=None):
        def extra(home):
            state_file(
                home, "session-outcomes.jsonl", "".join(json.dumps(row) + "\n" for row in rows)
            )

        python = self.check(
            idle_payload, with_transcript([usage(30000)], extra), env={**self.ENV, **(env or {})}
        )
        text = python.state["session-outcomes.jsonl"]
        return [row for row in text if row.get("decision") == "worker-lost"]

    def test_a_pending_record_past_every_wait_is_closed(self):
        lost = self.check_rows([self.row(7200)])
        assert [(r["compacted"], r["session_id"], r["tokens"]) for r in lost] == [
            (False, "s1", 90000)
        ]

    def test_a_pending_record_inside_the_longest_wait_is_left_alone(self):
        assert self.check_rows([self.row(600)]) == []

    def test_an_answered_pending_record_is_left_alone(self):
        assert (
            self.check_rows([self.row(7200), self.row(7100, compacted=True, decision="sent")]) == []
        )

    def test_an_answer_closes_only_one_of_two_pending_records(self):
        rows = [
            self.row(9000),
            self.row(8000),
            self.row(7900, compacted=False, decision="compact-missed"),
        ]
        assert len(self.check_rows(rows)) == 1

    def test_a_skipped_record_does_not_answer_a_pending_one(self):
        skipped = self.row(7100, compacted=False, would_compact=False)
        assert len(self.check_rows([self.row(7200), skipped])) == 1

    def test_several_sessions_are_closed_in_file_order(self):
        lost = self.check_rows([self.row(9000, "a"), self.row(8000, "b"), self.row(7000, "c")])
        assert [r["session_id"] for r in lost] == ["a", "b", "c"]

    def test_pending_records_without_a_session_or_too_old_are_left_alone(self):
        rows = [self.row(7200, session=None), self.row(8 * 24 * 3600)]
        assert self.check_rows(rows) == []

    def test_a_regret_record_does_not_answer_a_pending_one(self):
        regret = self.row(7100, compacted=True, decision="regret")
        assert len(self.check_rows([self.row(7200), regret])) == 1

    def test_an_already_handled_decision_leaves_nothing_to_close(self):
        rows = [
            self.row(9000),
            self.row(8900, compacted=False, decision="compact-missed"),
            self.row(8000),
            self.row(7900, compacted=False, decision="already-handled"),
            self.row(7000),
            self.row(6900, compacted=True, decision="sent"),
        ]
        assert self.check_rows(rows) == []

    def test_interleaved_sessions_are_matched_one_to_one(self):
        rows = [
            self.row(9000, "s1"),
            self.row(8900, "s2"),
            self.row(8800, "s1"),
            self.row(8700, "s2", compacted=False, decision="compact-missed"),
            self.row(8600, "s1", compacted=True, decision="sent"),
            self.row(8500, "s2"),
        ]
        lost = self.check_rows(rows)
        assert [r["session_id"] for r in lost] == ["s1", "s2"]

    def test_an_already_handled_claim_closes_its_own_record(self):
        def extra(home):
            state_file(
                home,
                "idle-compact.json",
                {"s1": {"status": "done", "mtime": float(FIXED_MTIME), "ts": time.time()}},
            )

        python = self.check(
            idle_payload,
            with_transcript([usage(20000), usage(70000, read=10)], extra),
            env={**self.ENV, "FAKE_TTY": "ttys099"},
        )
        decisions = [row.get("decision") for row in python.state["session-outcomes.jsonl"]]
        assert decisions == [None, "already-handled"]

    def test_a_longer_wait_setting_keeps_the_record_open(self):
        assert self.check_rows([self.row(7200)], env={"IDLE_COMPACT_WAIT": "3000"}) == []

    def test_the_cache_wait_counts_toward_the_longest_wait(self):
        assert self.check_rows([self.row(7200)], env={"IDLE_COMPACT_CACHE_WAIT": "on"}) == []

    def test_garbage_lines_in_the_outcomes_file_are_skipped(self):
        def extra(home):
            state_file(
                home, "session-outcomes.jsonl", "garbage\n" + json.dumps(self.row(7200)) + "\n[1]\n"
            )

        self.check(idle_payload, with_transcript([usage(30000)], extra), env=self.ENV)

    def test_other_notification_types_close_nothing(self):
        def extra(home):
            state_file(home, "session-outcomes.jsonl", json.dumps(self.row(7200)) + "\n")

        self.check(
            lambda home: idle_payload(home, notification_type="other"),
            with_transcript([usage(30000)], extra),
            env=self.ENV,
        )


class TestWorker(IdleCompactParity):
    def test_truncated_transcript_ends_the_wait(self):
        python = self.check_worker([usage(1)], offset="999999")
        assert self.results(python) == ["activity-during-wait"]

    def test_user_line_after_the_offset_ends_the_wait(self):
        python = self.check_worker([{"type": "user"}])
        assert self.results(python) == ["activity-during-wait"]

    def test_bookkeeping_lines_are_counted_and_ignored(self):
        entries = [
            {"type": "system", "subtype": "away_summary"},
            {"type": "ai-title"},
            {"type": "ai-title"},
            {"type": "user"},
        ]
        self.check_worker(entries)

    def test_partial_trailing_line_ends_the_wait(self):
        self.check_worker([{"type": "ai-title"}], trailing='{"type": "us')

    def test_quiet_transcript_with_a_safe_screen_sends_compact(self):
        python = self.check_worker(
            [{"type": "ai-title"}, {"type": "system", "subtype": "away_summary"}]
        )
        assert self.results(python) == ["sent", "compact-missed"]
        assert python.state["idle-compact.json"]["s1"]["status"] == "done"

    def test_typed_text_in_the_prompt_is_not_safe(self):
        python = self.check_worker([{"type": "ai-title"}], env={"FAKE_SCREEN": "❯ half typed"})
        assert self.results(python) == ["screen-not-safe"]

    def test_fresh_prompt_hint_lets_the_compact_through(self):
        python = self.check_worker(
            [{"type": "ai-title"}],
            env={
                "FAKE_SCREEN": '❯ Try "how does <filepath> work?" \n  ⏵⏵ auto mode on · ← 5 agents'
            },
        )
        assert self.results(python) == ["sent", "compact-missed"]

    def test_dialog_on_screen_is_not_safe(self):
        self.check_worker([{"type": "ai-title"}], env={"FAKE_SCREEN": "Do you want to proceed?\n❯"})

    def test_background_work_on_screen_is_not_safe_and_logs_what_matched(self):
        python = self.check_worker([{"type": "ai-title"}], env={"FAKE_SCREEN": "2 shells\n❯"})
        assert python.state["log.jsonl"][-1]["busy_match"] == "2 shells"

    def test_agent_view_pill_alone_lets_the_compact_through(self):
        python = self.check_worker(
            [{"type": "ai-title"}], env={"FAKE_SCREEN": "❯\n  ⏵⏵ auto mode on · ← 5 agents"}
        )
        assert self.results(python) == ["sent", "compact-missed"]

    def test_real_work_next_to_the_agent_view_pill_is_still_reported(self):
        python = self.check_worker(
            [{"type": "ai-title"}], env={"FAKE_SCREEN": "❯\n2 shells · ← 5 agents"}
        )
        assert python.state["log.jsonl"][-1]["busy_match"] == "2 shells"

    def test_own_subagent_without_a_shell_blocks_and_logs_what_matched(self):
        python = self.check_worker(
            [{"type": "ai-title"}],
            env={
                "FAKE_SCREEN": "❯\n  ⏵⏵ auto mode on (shift+tab to cycle) · ← 5 agents · ↓ to manage\n  ⏺ main\n  ◯ general-purpose  Read dict words file in chunks"
            },
        )
        assert self.results(python) == ["screen-not-safe"]
        assert python.state["log.jsonl"][-1]["busy_match"] == "↓ to manage"

    def test_owner_still_on_the_tty_lets_the_compact_through(self):
        python = self.check_worker(
            [{"type": "ai-title"}], owner="4242", env={"FAKE_TTY": "ttys099"}
        )
        assert self.results(python) == ["sent", "compact-missed"]

    def test_owner_gone_means_no_compact_is_typed(self):
        python = self.check_worker(
            [{"type": "ai-title"}],
            owner="4242",
            env={"FAKE_TTY": "ttys099", "FAKE_PS_GONE_PID": "4242"},
        )
        assert self.results(python) == ["session-gone"]
        assert python.state["log.jsonl"][-1]["owner_pid"] == 4242
        assert python.state["idle-compact.json"]["s1"]["status"] == "done"
        assert not python.state["session-outcomes.jsonl"][-1]["compacted"]

    def test_owner_on_another_tty_means_no_compact_is_typed(self):
        python = self.check_worker(
            [{"type": "ai-title"}], owner="4242", env={"FAKE_TTY": "ttys100"}
        )
        assert self.results(python) == ["session-gone"]

    def test_bad_owner_pid_is_an_error_on_both_sides(self):
        python = self.check_worker([{"type": "ai-title"}], owner="x")
        assert self.results(python) == ["error"]

    def test_long_prompt_line_is_cut_in_the_log(self):
        self.check_worker([{"type": "ai-title"}], env={"FAKE_SCREEN": "❯ " + "é" * 120})

    def test_worker_without_outcome_kwargs_records_no_outcome(self):
        python = self.check_worker([{"type": "user"}], kwargs=None, offset=None)
        assert "session-outcomes.jsonl" not in python.state

    def test_worker_without_offset_starts_at_the_end(self):
        self.check_worker([{"type": "ai-title"}], kwargs=None, offset=None)

    def test_worker_falls_back_to_transcript_tokens_without_decision_tokens(self):
        self.check_worker([usage(55000), {"type": "user"}], kwargs={**WORKER_KWARGS, "tokens": 0})

    def test_worker_with_bad_outcome_json_ignores_it(self):
        self.check_worker([{"type": "user"}], kwargs="{not json")

    def test_worker_with_too_few_arguments_logs_an_error(self):
        python, rust = self.run_worker_pair(with_transcript([]), ["--worker", "s1"], None)
        self.assert_parity(python, rust)
        assert self.results(python) == ["error"]

    def test_worker_with_bad_mtime_logs_an_error(self):
        self.check_worker([{"type": "user"}], mtime="soon")

    def test_worker_with_bad_offset_logs_an_error(self):
        self.check_worker([{"type": "user"}], offset="x")

    def test_worker_with_missing_transcript_logs_an_error(self):
        python, rust = self.run_worker_pair(
            lambda home: None, ["--worker", "s1", "<PATH>", "1.0", "/dev/x"], None
        )
        self.assert_parity(python, rust)

    def test_worker_off_switch(self):
        python = self.check_worker([{"type": "user"}], env={"IDLE_COMPACT": "off"})
        assert python.state == {}

    def test_cache_wait_log_mode_records_the_candidate(self):
        entries = [
            usage(
                50000, creation={"ephemeral_1h_input_tokens": 100, "ephemeral_5m_input_tokens": 0}
            ),
            {"type": "user"},
        ]
        python = self.check_worker(entries, env={"IDLE_COMPACT_CACHE_WAIT": "log"})
        assert "cache-wait-candidate" in self.results(python)

    def test_cache_wait_on_mode(self):
        entries = [usage(50000, creation={"ephemeral_1h_input_tokens": 100}), {"type": "user"}]
        self.check_worker(entries, env={"IDLE_COMPACT_CACHE_WAIT": "on"})

    def test_cache_wait_off_mode_skips_the_candidate(self):
        entries = [usage(50000, creation={"ephemeral_1h_input_tokens": 100}), {"type": "user"}]
        python = self.check_worker(entries, env={"IDLE_COMPACT_CACHE_WAIT": "off"})
        assert "cache-wait-candidate" not in self.results(python)

    def test_explicit_wait_disables_the_cache_candidate(self):
        entries = [usage(50000, creation={"ephemeral_1h_input_tokens": 100}), {"type": "user"}]
        python = self.check_worker(entries, env={"IDLE_COMPACT_WAIT": "60"})
        assert "cache-wait-candidate" not in self.results(python)


def outcomes_of(side):
    return side.state.get("session-outcomes.jsonl", [])


class TestShadowMode(IdleCompactParity):
    def test_shadow_logs_would_send_and_never_types(self):
        python = self.check_worker(
            [{"type": "ai-title"}], env={"IDLE_COMPACT": "shadow", "FAKE_OSA_LOG": "/dev/null"}
        )
        assert self.results(python) == ["would-send"]
        assert python.state["log.jsonl"][-1]["session_id"] == "s1"
        assert python.state["idle-compact.json"]["s1"]["status"] == "shadow"

    def test_shadow_records_an_unsent_outcome(self):
        python = self.check_worker([{"type": "ai-title"}], env={"IDLE_COMPACT": "shadow"})
        last = outcomes_of(python)[-1]
        assert (last["compacted"], last["decision"]) == (False, "would-send")
        assert "_confirm" not in python.state["idle-compact.json"]

    def test_shadow_still_checks_the_screen(self):
        python = self.check_worker(
            [{"type": "ai-title"}], env={"IDLE_COMPACT": "shadow", "FAKE_SCREEN": "❯ half typed"}
        )
        assert self.results(python) == ["screen-not-safe"]

    def test_shadow_hook_still_decides_and_queues(self):
        entries = [usage(20000), usage(70000, read=10)]
        self.check_results(
            idle_payload,
            with_transcript(entries),
            ["needs-compact", "no-tty"],
            env={"IDLE_COMPACT": "shadow"},
        )


class TestWorkerError(IdleCompactParity):
    def last_worker_error(self, side):
        rows = outcomes_of(side)
        assert len(rows) == 1
        assert (rows[0]["compacted"], rows[0]["decision"]) == (False, "worker-error")
        return rows[0]

    def test_osascript_failure_closes_the_outcome_and_logs_the_error(self):
        python = self.check_worker([{"type": "ai-title"}], env=NO_OSASCRIPT_ENV)
        assert self.results(python) == ["error"]
        assert "osascript" in python.state["log.jsonl"][-1]["error"]
        row = self.last_worker_error(python)
        assert (row["tokens"], row["session_id"], row["threshold"], row["would_compact"]) == (
            90000,
            "s1",
            60000,
            True,
        )

    def test_bad_owner_pid_closes_the_outcome(self):
        python = self.check_worker([{"type": "ai-title"}], owner="x")
        assert self.results(python) == ["error"]
        self.last_worker_error(python)

    def test_bad_offset_closes_the_outcome(self):
        python = self.check_worker([{"type": "user"}], offset="x")
        self.last_worker_error(python)

    def test_bad_mtime_closes_the_outcome(self):
        python = self.check_worker([{"type": "user"}], mtime="soon")
        self.last_worker_error(python)

    def test_unreadable_transcript_closes_the_outcome(self):
        python, rust = self.run_worker_pair(lambda home: None, worker_args(), None)
        self.assert_parity(python, rust)
        assert self.results(python) == ["error"]
        self.last_worker_error(python)

    def test_unreadable_transcript_without_decision_tokens_still_closes_the_outcome(self):
        python, rust = self.run_worker_pair(
            lambda home: None, worker_args(kwargs={**WORKER_KWARGS, "tokens": 0}), None
        )
        self.assert_parity(python, rust)
        assert self.last_worker_error(python)["tokens"] == 0

    def test_error_without_outcome_kwargs_records_nothing(self):
        python = self.check_worker([{"type": "ai-title"}], kwargs=None, owner="x")
        assert "session-outcomes.jsonl" not in python.state

    def assert_sent_but_unconfirmed(self, python, results):
        assert self.results(python) == results
        rows = outcomes_of(python)
        assert [(r["compacted"], r["decision"]) for r in rows] == [
            (True, "worker-error-after-send")
        ]
        assert "_confirm" not in python.state.get("idle-compact.json", {})

    def test_error_while_closing_the_idle_period_after_the_send_is_sent_but_unconfirmed(self):
        python = self.check_worker([{"type": "ai-title"}], env={"FAKE_BREAK_LOCK_NOW": "1"})
        self.assert_sent_but_unconfirmed(python, ["error"])

    def test_error_registering_a_miss_is_sent_but_unconfirmed(self):
        env = {"FAKE_BREAK_LOCK_ON_SEND": "0.5", "IDLE_COMPACT_CONFIRM_SECONDS": "1.5"}
        python = self.check_worker([{"type": "ai-title"}], env=env)
        self.assert_sent_but_unconfirmed(python, ["sent", "error"])

    def test_a_normal_miss_is_not_followed_by_a_worker_error(self):
        python = self.check_worker([{"type": "ai-title"}])
        assert [row["decision"] for row in outcomes_of(python)] == ["compact-missed"]


class TestConfirmation(IdleCompactParity):
    SENT_ENV = {"FAKE_APPEND_ON_SEND": BOUNDARY_LINE}

    def test_boundary_after_send_confirms(self):
        python = self.check_worker([{"type": "ai-title"}], env=self.SENT_ENV)
        assert self.results(python) == ["sent", "compact-confirmed"]
        last = outcomes_of(python)[-1]
        assert (last["compacted"], last["decision"]) == (True, "sent")

    def test_compact_summary_line_confirms_too(self):
        line = json.dumps({"type": "user", "isCompactSummary": True})
        python = self.check_worker([{"type": "ai-title"}], env={"FAKE_APPEND_ON_SEND": line})
        assert self.results(python)[-1] == "compact-confirmed"

    def test_no_boundary_is_a_miss(self):
        python = self.check_worker([{"type": "ai-title"}])
        assert self.results(python) == ["sent", "compact-missed"]
        last = outcomes_of(python)[-1]
        assert (last["compacted"], last["decision"]) == (False, "compact-missed")
        assert python.state["idle-compact.json"]["_confirm"]["misses"] == 1

    def test_unrelated_line_after_send_is_a_miss(self):
        python = self.check_worker(
            [{"type": "ai-title"}], env={"FAKE_APPEND_ON_SEND": '{"type": "ai-title"}'}
        )
        assert self.results(python)[-1] == "compact-missed"

    def test_confirmation_resets_the_miss_count(self):
        def setup(home):
            write_transcript(home, [{"type": "ai-title"}])
            state_file(home, "idle-compact.json", {"_confirm": {"misses": 2, "ts": time.time()}})

        python, rust = self.run_worker_pair(setup, worker_args(), self.SENT_ENV)
        self.assert_parity(python, rust)
        assert "_confirm" not in python.state["idle-compact.json"]

    def test_third_miss_starts_a_pause(self):
        def setup(home):
            write_transcript(home, [{"type": "ai-title"}])
            state_file(home, "idle-compact.json", {"_confirm": {"misses": 2, "ts": time.time()}})

        python, rust = self.run_worker_pair(setup, worker_args(), None)
        scrub_timing(python)
        scrub_timing(rust)
        self.assert_parity(python, rust)
        assert self.results(python) == ["sent", "compact-missed", "paused"]
        assert python.state["idle-compact.json"]["_confirm"]["misses"] == 3
        assert "until" in python.state["log.jsonl"][-1]

    def miss_with_previous(self, misses, age):
        def setup(home):
            write_transcript(home, [{"type": "ai-title"}])
            state_file(
                home, "idle-compact.json", {"_confirm": {"misses": misses, "ts": time.time() - age}}
            )

        python, rust = self.run_worker_pair(setup, worker_args(), None)
        self.assert_parity(python, rust)
        return python

    def test_miss_more_than_a_day_after_the_last_one_starts_the_count_again(self):
        python = self.miss_with_previous(2, 24 * 3600 + 60)
        assert python.state["idle-compact.json"]["_confirm"]["misses"] == 1
        assert "paused" not in self.results(python)

    def test_miss_within_a_day_adds_to_the_count(self):
        python = self.miss_with_previous(1, 3600)
        assert python.state["idle-compact.json"]["_confirm"]["misses"] == 2

    def test_session_gone_during_the_confirm_wait_is_unconfirmed_not_a_miss(self):
        python = self.check_worker(
            [{"type": "ai-title"}],
            owner="4242",
            env={"FAKE_TTY": "ttys099", "FAKE_PS_GONE_AFTER_SEND": "4242"},
        )
        assert self.results(python) == ["sent", "compact-unconfirmed"]
        assert python.state["log.jsonl"][-1]["reason"] == "session-gone"
        last = outcomes_of(python)[-1]
        assert (last["compacted"], last["decision"]) == (False, "compact-unconfirmed")
        assert "_confirm" not in python.state["idle-compact.json"]

    def test_boundary_beats_a_gone_session(self):
        python = self.check_worker(
            [{"type": "ai-title"}],
            owner="4242",
            env={
                "FAKE_TTY": "ttys099",
                "FAKE_PS_GONE_AFTER_SEND": "4242",
                "FAKE_APPEND_ON_SEND": BOUNDARY_LINE,
            },
        )
        assert self.results(python)[-1] == "compact-confirmed"

    def test_worker_that_waited_through_a_pause_does_not_type(self):
        def setup(home):
            write_transcript(home, [{"type": "ai-title"}])
            state_file(
                home,
                "idle-compact.json",
                {"_confirm": {"misses": 3, "paused_until": time.time() + 3600, "ts": time.time()}},
            )

        python, rust = self.run_worker_pair(setup, worker_args(), {"FAKE_OSA_LOG": "/dev/null"})
        scrub_timing(python)
        scrub_timing(rust)
        self.assert_parity(python, rust)
        assert self.results(python) == ["paused-after-misses"]
        last = outcomes_of(python)[-1]
        assert (last["compacted"], last["decision"]) == (False, "paused-after-misses")
        assert not (python.home / "sent.flag").exists()
        assert not (rust.home / "sent.flag").exists()

    def test_short_confirm_window_still_sees_the_boundary(self):
        def setup(home):
            write_transcript(home, [{"type": "ai-title"}])

        env = {"IDLE_COMPACT_CONFIRM_SECONDS": "1", "FAKE_APPEND_ON_SEND": BOUNDARY_LINE}
        python, rust = self.run_worker_pair(setup, worker_args(), env)
        self.assert_parity(python, rust)
        assert self.results(python)[-1] == "compact-confirmed"

    def test_bad_confirm_seconds_fall_back_to_the_default(self):
        python = self.check_worker(
            [{"type": "ai-title"}],
            env={"IDLE_COMPACT_CONFIRM_SECONDS": "-5", "FAKE_APPEND_ON_SEND": BOUNDARY_LINE},
        )
        assert self.results(python)[-1] == "compact-confirmed"


class TestPause(IdleCompactParity):
    NEEDS = [usage(20000), usage(70000, read=10)]

    def paused_setup(self, until, misses=3):
        def extra(home):
            state_file(
                home,
                "idle-compact.json",
                {"_confirm": {"misses": misses, "paused_until": until, "ts": time.time()}},
            )

        return with_transcript(self.NEEDS, extra)

    def test_active_pause_skips_queueing(self):
        python = self.check_results(
            idle_payload,
            self.paused_setup(time.time() + 3600),
            ["needs-compact", "paused-after-misses"],
            env={"FAKE_TTY": "ttys099"},
        )
        last = outcomes_of(python)[-1]
        assert (last["compacted"], last["would_compact"]) == (False, False)
        assert "s1" not in python.state["idle-compact.json"]

    def test_pause_keeps_the_state_entry(self):
        python = self.check(idle_payload, self.paused_setup(time.time() + 3600))
        assert python.state["idle-compact.json"]["_confirm"]["misses"] == 3
        assert outcomes_of(python)[-1]["decision"] == "paused-after-misses"

    def test_ended_pause_resets_the_count_and_works_again(self):
        python = self.check_results(
            idle_payload, self.paused_setup(time.time() - 5), ["needs-compact", "no-tty"]
        )
        assert "_confirm" not in python.state["idle-compact.json"]

    def test_misses_below_the_limit_do_not_pause(self):
        def extra(home):
            state_file(home, "idle-compact.json", {"_confirm": {"misses": 2, "ts": time.time()}})

        self.check_results(
            idle_payload, with_transcript(self.NEEDS, extra), ["needs-compact", "no-tty"]
        )


def raw_state_shape(home):
    path = home / STATE_REL / "idle-compact.json"
    return re.sub(r"-?[0-9][0-9.e+-]*", "N", path.read_text()) if path.exists() else None


def raw_log_shape(home):
    text = (home / STATE_REL / "log.jsonl").read_text()
    return [re.sub(r'^\{"ts": [0-9.]+, ', '{"ts": <TS>, ', line) for line in text.splitlines()]


def wait_for_worker(home, timeout=20.0):
    log = home / STATE_REL / "log.jsonl"
    deadline = time.time() + timeout
    while time.time() < deadline:
        if log.exists() and any(
            json.loads(l).get("tty") and json.loads(l).get("result") != "queued"
            for l in log.read_text().splitlines()
            if l.strip()
        ):
            time.sleep(0.3)
            return
        time.sleep(0.1)
    raise AssertionError(
        f"worker did not finish within {timeout}s: {log.read_text() if log.exists() else 'no log'}"
    )


@skip_on_windows(NOT_ON_WINDOWS)
@skip_without("idle-compact")
class TestDetachedWorker(ParityCase):
    """The hook finds a terminal, detaches a worker, and the worker sends /compact through osascript."""

    ENTRIES = [usage(20000), usage(70000, read=1000)]

    def setUp(self):
        self.argv_runs = []

    def run_live(self, command, env):
        home = Path(tempfile.mkdtemp())
        write_transcript(home, self.ENTRIES)
        osa_log = home / "osascript.log"
        ps_log = home / "ps.log"
        full_env = {
            **BASE_ENV,
            "FAKE_TTY": "ttys099",
            "FAKE_OSA_LOG": str(osa_log),
            "FAKE_PS_LOG": str(ps_log),
            "FAKE_OSA_ARGV_LOG": str(home / "osa-argv.log"),
            **env,
        }
        run_side(command, home, idle_payload(home), full_env, ())
        wait_for_worker(home)
        argv_log = home / "osa-argv.log"
        self.argv_runs.append(argv_log.read_text().splitlines() if argv_log.exists() else [])
        side = run_side(["true"], home, None, {}, ())
        scrub_timing(side)
        calls = osa_log.read_text().splitlines() if osa_log.exists() else []
        self.last_owner_checked = ps_log.read_text().split()[-1]
        return side, calls

    def run_both(self, env=None):
        python = self.run_live([sys.executable, str(HOOKS_DIR / "idle-compact")], env or {})
        rust = self.run_live([str(binary_path("idle-compact"))], env or {})
        return python, rust

    def results(self, side):
        return [
            row.get("result") for row in side.state.get("log.jsonl", []) if isinstance(row, dict)
        ]

    def assert_detached(self, calls):
        for call in calls:
            fields = dict(part.split("=", 1) for part in call.split()[1:])
            assert fields["pid"] == fields["pgid"], call

    def test_clean_screen_sends_compact_once_from_a_detached_worker(self):
        (python, py_calls), (rust, rs_calls) = self.run_both()
        self.assert_parity(python, rust)
        assert self.results(python)[-2:] == ["sent", "compact-missed"]
        assert raw_log_shape(rust.home) == raw_log_shape(python.home)
        for calls in (py_calls, rs_calls):
            assert [c.split()[0] for c in calls] == ["read", "send"]
            self.assert_detached(calls)

    def test_worker_checks_the_process_that_ran_the_hook(self):
        self.run_live([str(binary_path("idle-compact"))], {})
        assert self.last_owner_checked == str(os.getpid())
        self.run_live([sys.executable, str(HOOKS_DIR / "idle-compact")], {})
        assert self.last_owner_checked == str(os.getpid())

    def table(self, text):
        path = Path(tempfile.mkdtemp()) / "ps-table.txt"
        path.write_text(text, encoding="utf-8", newline="\n")
        return {"FAKE_PS_TABLE": str(path)}

    def bundle_args(self, lines):
        return [line.split("|")[3] for line in lines if line.startswith("6|")]

    def test_the_bundle_found_by_the_parent_walk_is_passed_with_the_dev_tty(self):
        spaced = "/Users/x/My Apps/iTerm.app"
        table = self.table(
            f"    1     0 ??       /sbin/launchd\n"
            f"  100     1 ??       {spaced}/Contents/MacOS/iTerm2\n"
            f"  101   100 ??       /usr/libexec/iTermServer-3.6\n"
            f"  102   101 ttys099  /usr/bin/login\n"
            f"  103   102 ttys099  claude\n"
        )
        (python, _), (rust, _) = self.run_both(table)
        self.assert_parity(python, rust)
        expected = [f"6|read|/dev/ttys099|{spaced}|empty", f"6|send|/dev/ttys099|{spaced}|file"]
        assert self.argv_runs[0] == expected
        assert self.argv_runs[1] == expected
        assert "iterm-bundle" not in self.results(python)

    def test_a_broken_chain_with_one_running_bundle_uses_it(self):
        table = self.table(
            "  100     1 ??       /A/iTerm.app/Contents/MacOS/iTerm2\n"
            "  102   999 ttys099  /usr/bin/login\n"
        )
        (python, _), (rust, _) = self.run_both(table)
        self.assert_parity(python, rust)
        assert self.bundle_args(self.argv_runs[0]) == ["/A/iTerm.app"] * 2
        assert self.argv_runs[0] == self.argv_runs[1]
        assert "iterm-bundle" in self.results(python)

    def test_several_bundles_are_probed_and_the_one_with_the_tty_is_used(self):
        table = self.table(
            "  100     1 ??       /A/iTerm.app/Contents/MacOS/iTerm2\n"
            "  101     1 ??       /B/iTerm.app/Contents/MacOS/iTerm2\n"
            "  102   999 ttys099  /usr/bin/login\n"
        )
        (python, _), (rust, _) = self.run_both({**table, "FAKE_PROBE_YES_APP": "/B/iTerm.app"})
        self.assert_parity(python, rust)
        assert self.argv_runs[0] == self.argv_runs[1]
        assert self.bundle_args(self.argv_runs[0]) == ["/B/iTerm.app"] * 2
        assert "probe|/dev/ttys099|/A/iTerm.app" in self.argv_runs[0]

    def test_several_bundles_with_no_probe_hit_fall_back_to_the_default_app(self):
        table = self.table(
            "  100     1 ??       /A/iTerm.app/Contents/MacOS/iTerm2\n"
            "  101     1 ??       /B/iTerm.app/Contents/MacOS/iTerm2\n"
        )
        (python, _), (rust, _) = self.run_both(table)
        self.assert_parity(python, rust)
        assert self.argv_runs[0] == self.argv_runs[1]
        assert self.bundle_args(self.argv_runs[0]) == ["", ""]

    def test_screen_that_changed_before_send_is_not_compacted(self):
        (python, _), (rust, rs_calls) = self.run_both({"FAKE_SCREEN_AT_SEND": "❯ half typed"})
        self.assert_parity(python, rust)
        assert self.results(python)[-1] == "screen-changed"
        outcomes = python.state.get("session-outcomes.jsonl", [])
        assert not outcomes[-1]["compacted"]

    def test_a_screen_over_the_argument_limit_is_still_sent(self):
        screen_file = Path(tempfile.mkdtemp()) / "screen.txt"
        line = "scrollback line " + "x" * 63 + "\n"
        screen_file.write_text(
            line * (SCREEN_BYTES // len(line)) + PROMPT, encoding="utf-8", newline="\n"
        )
        (python, py_calls), (rust, rs_calls) = self.run_both({"FAKE_SCREEN_FILE": str(screen_file)})
        self.assert_parity(python, rust)
        assert self.results(python)[-2:] == ["sent", "compact-missed"]
        for calls in (py_calls, rs_calls):
            assert [c.split()[0] for c in calls] == ["read", "send"]


SESSIONS_REL = Path(".claude") / "sessions"
LIVE_CLAUDE_PS = "ttys005 00:30 /usr/local/bin/claude\n"
OLD_SESSION = "s1"
NEW_SESSION = "s2"


def session_file(home, pid, current, former=(), started_seconds_ago=30):
    folder = home / SESSIONS_REL
    folder.mkdir(parents=True, exist_ok=True)
    body = {
        "pid": pid,
        "sessionId": current,
        "startedAt": int((time.time() - started_seconds_ago) * 1000),
        "formerNames": [{"name": "x", "sessionId": sid} for sid in former],
    }
    (folder / f"{pid}.json").write_text(json.dumps(body), encoding="utf-8", newline="\n")


def fake_processes(live_pids):
    folder = Path(tempfile.mkdtemp(prefix="idle-compact-procs-"))
    for pid in live_pids:
        (folder / str(pid)).write_text(LIVE_CLAUDE_PS, encoding="utf-8", newline="\n")
    return {"FAKE_PS_PROCS": str(folder)}


def with_sessions(*files):
    def setup(home):
        write_transcript(home, [usage(20000), usage(90000, read=100)])
        for pid, current, former in files:
            session_file(home, pid, current, former)

    return setup


@skip_on_windows(NOT_ON_WINDOWS)
@skip_without("idle-compact")
class TestEndedSessions(IdleCompactParity):
    def test_a_session_replaced_in_a_live_process_queues_nothing(self):
        setup = with_sessions((4001, NEW_SESSION, [OLD_SESSION]))
        python = self.check(idle_payload, setup, fake_processes([4001]))
        assert self.results(python) == ["skipped"]
        assert "session-outcomes.jsonl" in python.state

    def test_a_replaced_id_is_saved_for_later(self):
        setup = with_sessions((4001, NEW_SESSION, [OLD_SESSION]))
        python = self.check(idle_payload, setup, fake_processes([4001]))
        assert list(python.state["ended-sessions.json"]) == [OLD_SESSION]

    def test_a_saved_id_stays_ended_without_any_live_process(self):
        def setup(home):
            with_sessions()(home)
            state_file(home, "ended-sessions.json", {OLD_SESSION: int(time.time())})

        python = self.check(idle_payload, setup, fake_processes([]))
        assert self.results(python) == ["skipped"]

    def test_a_nan_or_infinite_time_drops_only_that_entry(self):
        for bad in ("NaN", "Infinity", "1e999"):
            now = int(time.time())

            def setup(home, bad=bad, now=now):
                with_sessions()(home)
                state_file(home, "ended-sessions.json", f'{{"{OLD_SESSION}": {now}, "x": {bad}}}')

            python = self.check(idle_payload, setup, fake_processes([]))
            assert self.results(python) == ["skipped"], bad

    def test_a_saved_id_older_than_a_day_compacts_again(self):
        def setup(home):
            with_sessions()(home)
            state_file(home, "ended-sessions.json", {OLD_SESSION: int(time.time()) - 25 * 3600})

        python = self.check(idle_payload, setup, fake_processes([]))
        assert self.results(python) == ["needs-compact", "no-tty"]

    def test_a_saved_id_that_is_current_again_is_forgotten_and_compacts(self):
        def setup(home):
            with_sessions((4002, OLD_SESSION, []))(home)
            state_file(home, "ended-sessions.json", {OLD_SESSION: int(time.time())})

        python = self.check(idle_payload, setup, fake_processes([4002]))
        assert self.results(python) == ["needs-compact", "no-tty"]
        assert python.state["ended-sessions.json"] == {}

    def test_a_replaced_session_with_a_dead_process_still_compacts(self):
        setup = with_sessions((4001, NEW_SESSION, [OLD_SESSION]))
        python = self.check(idle_payload, setup, fake_processes([]))
        assert self.results(python) == ["needs-compact", "no-tty"]

    def test_a_session_that_is_current_in_a_live_process_still_compacts(self):
        setup = with_sessions((4001, NEW_SESSION, [OLD_SESSION]), (4002, OLD_SESSION, []))
        python = self.check(idle_payload, setup, fake_processes([4001, 4002]))
        assert self.results(python) == ["needs-compact", "no-tty"]

    def test_a_bad_session_file_changes_nothing(self):
        def setup(home):
            with_sessions()(home)
            folder = home / SESSIONS_REL
            folder.mkdir(parents=True)
            (folder / "9.json").write_text("{not json", encoding="utf-8")

        python = self.check(idle_payload, setup, fake_processes([]))
        assert self.results(python) == ["needs-compact", "no-tty"]


PADDING_LINES = 30000
COMPACT_SUMMARY = {"type": "user", "isCompactSummary": True}
ATTACHMENT = {"type": "attachment"}


def padding():
    return [{"type": "ai-title", "title": "x" * 80} for _ in range(PADDING_LINES)]


class TestSessionBaseAcrossTheWholeFile(IdleCompactParity):
    def check_needs_compact(self, entries):
        self.check_results(idle_payload, with_transcript(entries), ["needs-compact", "no-tty"])

    def test_first_usage_of_the_file_is_the_base_when_the_tail_has_no_marker(self):
        entries = [usage(20000), *padding(), usage(90000), usage(95000, read=100)]
        self.check_needs_compact(entries)

    def test_usage_after_a_compact_older_than_the_tail_is_the_base(self):
        entries = [
            usage(50000),
            compact_boundary(),
            COMPACT_SUMMARY,
            usage(20000),
            *padding(),
            usage(90000),
            usage(95000, read=100),
        ]
        self.check_needs_compact(entries)

    def test_attachments_between_boundary_and_summary_count_as_one_compact(self):
        entries = [
            usage(50000),
            compact_boundary(),
            ATTACHMENT,
            COMPACT_SUMMARY,
            usage(20000),
            *padding(),
            usage(90000),
            usage(95000, read=100),
        ]
        self.check_needs_compact(entries)

    def test_a_compact_inside_the_tail_still_sets_the_base(self):
        entries = [usage(50000), *padding(), compact_boundary(), COMPACT_SUMMARY, usage(20000)]
        entries += [usage(95000, read=100)]
        self.check_needs_compact(entries)

    def test_many_marker_words_on_few_long_lines_match(self):
        mention = "compact_boundary isCompactSummary " * 100
        heavy = {"type": "user", "message": {"content": mention * 15}}
        entries = [usage(20000), *[heavy] * 20, usage(90000), usage(95000, read=100)]
        self.check_needs_compact(entries)

    def test_a_session_that_barely_grew_since_its_base_is_still_skipped(self):
        entries = [usage(90000), *padding(), usage(95000, read=100)]
        self.check_results(idle_payload, with_transcript(entries), ["skipped-low-gain", "skipped"])


class TestAutoCalibrateAttemptStamp(IdleCompactParity):
    def outcomes(self, count):
        return "".join(
            json.dumps({"ts": time.time(), "tokens": 1, "compacted": False}) + "\n"
            for _ in range(count)
        )

    def test_a_recent_attempt_blocks_a_new_run_when_nothing_was_calibrated(self):
        def extra(home):
            state_file(home, "calibrate-attempt", "")
            state_file(home, "session-outcomes.jsonl", self.outcomes(8))

        python = self.check(
            idle_payload,
            with_transcript([usage(30000)], extra),
            env={"IDLE_COMPACT_AUTO_CALIBRATE": ""},
        )
        assert "auto-calibrate" not in self.results(python)


PANEL_ARGS = ("--compact-session", "s1")


def fake_terminals(ttys_by_pid):
    folder = Path(tempfile.mkdtemp(prefix="idle-compact-panel-procs-"))
    for pid, tty in ttys_by_pid.items():
        text = f"{tty} 00:30 /usr/local/bin/claude\n"
        (folder / str(pid)).write_text(text, encoding="utf-8", newline="\n")
    return {"FAKE_PS_PROCS": str(folder)}


def with_open_sessions(*pids):
    def setup(home):
        for pid in pids:
            session_file(home, pid, "s1")

    return setup


class TestCompactSession(IdleCompactParity):
    def panel(self, setup=None, env=None, args=PANEL_ARGS):
        return self.check(None, setup, env, args)

    def last_row(self, side):
        return side.state["log.jsonl"][-1]

    def test_without_a_session_id_there_is_no_terminal(self):
        python = self.panel(args=("--compact-session",))
        assert python.returncode == 1
        assert python.stdout.strip() == "This session is not open in a terminal"

    def test_a_session_open_nowhere_is_logged_and_refused(self):
        python = self.panel(env=fake_terminals({}))
        assert python.returncode == 1
        row = self.last_row(python)
        assert (row["result"], row["outcome"], row["tty"]) == ("panel-compact", "no-terminal", None)

    def test_two_terminals_type_nothing(self):
        env = fake_terminals({4001: "ttys005", 4002: "ttys006"})
        python = self.panel(with_open_sessions(4001, 4002), env)
        assert python.returncode == 1
        row = self.last_row(python)
        assert row["outcome"] == "several-terminals"
        assert row["terminals"] == ["/dev/ttys005", "/dev/ttys006"]

    def test_two_processes_on_one_terminal_count_once(self):
        env = fake_terminals({4001: "ttys005", 4002: "ttys005"})
        python = self.panel(with_open_sessions(4001, 4002), env)
        assert python.returncode == 0
        assert python.stdout.strip() == "Sent /compact"

    def test_one_terminal_with_a_safe_screen_is_sent(self):
        env = fake_terminals({4001: "ttys005"})
        python = self.panel(with_open_sessions(4001), env)
        assert python.returncode == 0
        row = self.last_row(python)
        assert (row["outcome"], row["tty"]) == ("sent", "/dev/ttys005")

    def test_a_busy_screen_is_refused_with_its_prompt_line(self):
        env = {**fake_terminals({4001: "ttys005"}), "FAKE_SCREEN": "❯ typed text"}
        python = self.panel(with_open_sessions(4001), env)
        assert python.returncode == 1
        assert self.last_row(python)["outcome"] == "prompt-not-empty"
        assert "last_prompt_line" in self.last_row(python)

    def test_the_off_switch_does_not_stop_the_panel_button(self):
        env = {**fake_terminals({4001: "ttys005"}), "IDLE_COMPACT": "off"}
        python = self.panel(with_open_sessions(4001), env)
        assert python.returncode == 0


class TestCalibrateChoice(IdleCompactParity):
    MARKER = Path(".claude") / "context-guard" / "calibrate-ran"
    COMPILED = Path(".claude") / "scripts" / "bin" / "calibrate-thresholds"

    def outcomes(self, count):
        row = json.dumps({"ts": time.time(), "tokens": 1, "compacted": False})
        return (row + "\n") * count

    def setup_for(self, install_compiled):
        def extra(home):
            state_file(home, "session-outcomes.jsonl", self.outcomes(12))
            state_file(home, "python", sys.executable)
            if install_compiled:
                self.install_compiled(home)

        return with_transcript([usage(30000)], extra)

    def install_compiled(self, home):
        path = home / self.COMPILED
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text('#!/bin/sh\necho ran > "$HOME/%s"\n' % self.MARKER, encoding="utf-8")
        path.chmod(0o755)

    def ran(self, side, wait=5):
        deadline = time.time() + wait
        while time.time() < deadline:
            if (side.home / self.MARKER).exists():
                return True
            time.sleep(0.1)
        return False

    def run_sides(self, install_compiled, env=None):
        merged = {**BASE_ENV, "IDLE_COMPACT_AUTO_CALIBRATE": "", **(env or {})}
        return run_pair(
            "idle-compact",
            "idle-compact",
            idle_payload,
            setup=self.setup_for(install_compiled),
            env=merged,
        )

    def test_an_installed_compiled_calibrator_is_run(self):
        for side in self.run_sides(True):
            assert "auto-calibrate" in self.results(side)
            assert self.ran(side)

    def test_the_compiled_calibrator_is_skipped_when_compiled_is_off(self):
        for side in self.run_sides(True, {"CTX_GUARD_COMPILED": "off"}):
            assert "auto-calibrate" in self.results(side)
            assert not self.ran(side, 1)

    def test_a_calibrator_that_is_not_executable_is_not_run(self):
        def setup(home):
            self.setup_for(True)(home)
            (home / self.COMPILED).chmod(0o644)

        merged = {**BASE_ENV, "IDLE_COMPACT_AUTO_CALIBRATE": ""}
        for side in run_pair("idle-compact", "idle-compact", idle_payload, setup, merged):
            assert not self.ran(side, 1)


if __name__ == "__main__":
    unittest.main()
