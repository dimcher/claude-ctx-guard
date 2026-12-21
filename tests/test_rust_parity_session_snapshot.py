"""The Rust session-snapshot must match hooks/session-snapshot: exit code, stdout and the state
files (log.jsonl and session-outcomes.jsonl). The clock fields (ts) are left out of the compare.
A second run goes through the same home, so it replaces the record the first one wrote.
"""

import json
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).parent))

from rust_parity import (
    HOOKS_DIR,
    STATE_REL,
    ParityCase,
    binary_path,
    run_side,
    skip_without,
)

BINARY = "session-snapshot"
SESSION = "sess-1"
BIG_LINE = json.dumps({"source": "other", "pad": "x" * 90})
CALL = {"message": {"usage": {"input_tokens": 10, "cache_read_input_tokens": 5}}}
COMPACT = {"type": "system", "subtype": "compact_boundary"}


def call(tokens):
    return {"message": {"usage": {"input_tokens": tokens}}}


def write_lines(path, rows):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text("".join(json.dumps(row) + "\n" for row in rows), encoding="utf-8")


def make_transcript(rows):
    def prepare(home):
        write_lines(home / "t.jsonl", rows)

    return prepare


def stop_payload(home, **extra):
    return {
        "transcript_path": str(home / "t.jsonl"),
        "session_id": SESSION,
        "cwd": "/work",
        **extra,
    }


def outcomes_file(home):
    return home / STATE_REL / "session-outcomes.jsonl"


def record_of(session, tokens, source="session-snapshot"):
    return {"ts": 1.5, "tokens": tokens, "session_id": session, "source": source}


def run_twice(command, payload_for, setup, second=None):
    home = Path(tempfile.mkdtemp())
    setup(home)
    first_side = run_side(command, home, payload_for(home), None, ())
    if second:
        second(home)
    second_side = run_side(command, home, payload_for(home), None, ())
    return first_side, second_side


@skip_without(BINARY)
class TestSessionSnapshotParity(ParityCase):
    def check(self, payload, setup=None):
        python = run_side_pair(payload, setup)
        self.assert_parity(*python)
        return python[0]

    def check_twice(self, setup, second=None):
        results = []
        for command in ([sys.executable, str(HOOKS_DIR / BINARY)], [str(binary_path(BINARY))]):
            results.append(run_twice(command, stop_payload, setup, second))
        python, rust = results
        for python_side, rust_side in zip(python, rust):
            self.assert_parity(python_side, rust_side)
        return python

    def test_first_stop_records_a_snapshot(self):
        side = self.check(stop_payload, make_transcript([call(3), CALL]))
        assert side.state["session-outcomes.jsonl"][0]["tokens"] == 15
        assert side.state["log.jsonl"][0]["result"] == "recorded"

    def test_second_stop_replaces_its_own_record(self):
        _, second = self.check_twice(
            make_transcript([CALL]), lambda home: write_lines(home / "t.jsonl", [call(99)])
        )
        rows = second.state["session-outcomes.jsonl"]
        assert [row["tokens"] for row in rows] == [99]
        assert len(second.state["log.jsonl"]) == 1

    def test_other_records_are_kept_when_replacing(self):
        def setup(home):
            make_transcript([CALL])(home)
            write_lines(
                outcomes_file(home),
                [record_of("other", 4), record_of(SESSION, 1), record_of(SESSION, 2, "idle")],
            )

        side = self.check(stop_payload, setup)
        assert len(side.state["session-outcomes.jsonl"]) == 3

    def test_blank_and_broken_lines_in_the_outcomes_file(self):
        def setup(home):
            make_transcript([CALL])(home)
            path = outcomes_file(home)
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(
                b"\n  \nnot json session-snapshot\n\xff session-snapshot\n"
                + json.dumps(record_of(SESSION, 1)).encode()
                + b"\n"
            )

        self.check(stop_payload, setup)

    def test_missing_transcript_logs_and_writes_no_record(self):
        side = self.check(stop_payload)
        assert side.state["log.jsonl"][0]["result"] == "no-transcript"
        assert "session-outcomes.jsonl" not in side.state

    def test_empty_and_odd_transcript_paths(self):
        for path in ("", None, 5, True, "a\u0000b", [1], {"a": 1}, 1.5):
            with self.subTest(path=path):
                self.check({"transcript_path": path, "session_id": SESSION})

    def test_missing_session_id_is_logged(self):
        for session in ("", None, 0, [], {}):
            with self.subTest(session=session):
                self.check(
                    lambda home, s=session: stop_payload(home, session_id=s),
                    make_transcript([CALL]),
                )
        self.check(lambda home: {"transcript_path": str(home / "t.jsonl")}, make_transcript([CALL]))

    def test_compact_marker_after_the_last_call_records_zero(self):
        side = self.check(stop_payload, make_transcript([CALL, COMPACT]))
        assert side.state["session-outcomes.jsonl"][0]["tokens"] == 0

    def test_compact_summary_flag_records_zero(self):
        rows = [CALL, {"isCompactSummary": True}]
        self.check(stop_payload, make_transcript(rows))
        self.check(stop_payload, make_transcript([CALL, {"isCompactSummary": 0}]))

    def test_call_after_a_compact_counts(self):
        self.check(stop_payload, make_transcript([CALL, COMPACT, call(7)]))

    def test_sidechain_and_synthetic_calls_are_skipped(self):
        rows = [call(8), {"isSidechain": True, **call(500)}]
        rows.append({"message": {"model": "<synthetic>", "usage": {"input_tokens": 900}}})
        self.check(stop_payload, make_transcript(rows))

    def test_garbage_transcript_lines_are_skipped(self):
        def setup(home):
            (home / "t.jsonl").write_bytes(
                json.dumps(call(21)).encode() + b'\n\xff\xfe\n[1]\n"x"\n   \n{bad\n'
            )

        self.check(stop_payload, setup)

    def test_empty_transcript_records_zero(self):
        self.check(stop_payload, lambda home: (home / "t.jsonl").write_bytes(b""))

    def test_tail_read_cuts_a_big_transcript_the_same_way(self):
        def setup(home):
            filler = {"pad": "y" * 1000}
            rows = [call(77)] + [filler] * 2300 + [{"pad": "z"}]
            write_lines(home / "t.jsonl", rows)

        self.check(stop_payload, setup)

    def test_call_just_inside_the_tail_is_found(self):
        def setup(home):
            filler = json.dumps({"pad": "y" * 997}) + "\n"
            body = json.dumps(call(31)) + "\n" + filler * 1980
            (home / "t.jsonl").write_text(body, encoding="utf-8")

        self.check(stop_payload, setup)

    def test_oversized_outcomes_file_is_cut_to_its_newest_lines(self):
        def setup(home):
            make_transcript([CALL])(home)
            rows = [record_of(f"s{index}", index) | {"pad": "p" * 200} for index in range(5500)]
            write_lines(outcomes_file(home), rows + [record_of(SESSION, 1)])

        side = self.check(stop_payload, setup)
        assert side.state["session-outcomes.jsonl"][-1]["tokens"] == 15

    def test_oversized_outcomes_file_without_our_record_is_trimmed_first(self):
        def setup(home):
            make_transcript([CALL])(home)
            rows = [json.loads(BIG_LINE) | {"n": index} for index in range(12000)]
            write_lines(outcomes_file(home), rows)

        side = self.check(stop_payload, setup)
        assert side.state["session-outcomes.jsonl"][-1]["session_id"] == SESSION

    def test_cwd_defaults_and_odd_values(self):
        for cwd in ("/a/b é", 5, None, [1, {"k": "v"}], 1.5e300, "\u00e9\ud83d\ude00", "\ud800"):
            with self.subTest(cwd=cwd):
                self.check(lambda home, c=cwd: stop_payload(home, cwd=c), make_transcript([CALL]))
        self.check(
            lambda home: {"transcript_path": str(home / "t.jsonl"), "session_id": "no-cwd"},
            make_transcript([CALL]),
        )

    def test_session_ids_of_other_types(self):
        for session in (7, 1.5, True, ["a"], {"a": 1}, "é", "\ud800"):
            with self.subTest(session=session):
                self.check(
                    lambda home, s=session: stop_payload(home, session_id=s),
                    make_transcript([CALL]),
                )

    def test_bad_stdin_does_nothing(self):
        for stdin in ("", "not json", "[]", "5", "null", '{"a":', "\ufeff{}"):
            with self.subTest(stdin=stdin):
                self.check(lambda home, s=stdin: s)

    def test_payload_with_non_finite_numbers(self):
        text = '{"transcript_path": "/nope", "session_id": "s", "cwd": NaN}'
        self.check(lambda home: text)

    def test_unwritable_outcomes_path_stays_silent(self):
        def setup(home):
            make_transcript([CALL])(home)
            outcomes_file(home).mkdir(parents=True)

        side = self.check(stop_payload, setup)
        assert side.returncode == 0


def run_side_pair(payload, setup):
    sides = []
    for command in ([sys.executable, str(HOOKS_DIR / BINARY)], [str(binary_path(BINARY))]):
        home = Path(tempfile.mkdtemp())
        if setup:
            setup(home)
        body = payload(home) if callable(payload) else payload
        sides.append(run_side(command, home, body, None, ()))
    return tuple(sides)


if __name__ == "__main__":
    unittest.main()
