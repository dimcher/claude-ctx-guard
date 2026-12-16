"""Tests for context-base, the report of what fills the context at session start and after a compact."""

import importlib.machinery
import importlib.util
import json
import os
import subprocess
import sys
import tempfile
import time
import unittest
from pathlib import Path
from unittest.mock import patch

HOOKS_DIR = Path(__file__).parent.parent / "hooks"


def load_context_base():
    path = HOOKS_DIR / "context-base"
    spec = importlib.util.spec_from_loader(
        "context_base", importlib.machinery.SourceFileLoader("context_base", str(path))
    )
    module = importlib.util.module_from_spec(spec)
    with patch.object(sys, "argv", ["context-base"]):
        spec.loader.exec_module(module)
    return module


CB = load_context_base()


def assistant(tokens):
    return {
        "type": "assistant",
        "message": {
            "usage": {
                "input_tokens": 10,
                "cache_read_input_tokens": tokens - 10,
                "cache_creation_input_tokens": 0,
            }
        },
    }


def boundary(trigger):
    return {
        "type": "system",
        "subtype": "compact_boundary",
        "compactMetadata": {"trigger": trigger, "preTokens": 200000},
    }


def attachment(kind, **fields):
    return {"type": "attachment", "attachment": {"type": kind, **fields}}


def summary(text):
    return {"type": "user", "isCompactSummary": True, "message": {"role": "user", "content": text}}


def deferred(added=(), removed=(), lines=()):
    return attachment(
        "deferred_tools_delta",
        addedNames=list(added),
        removedNames=list(removed),
        addedLines=list(lines),
    )


class TranscriptDir:
    """A temp projects dir with transcripts written from entry lists."""

    def __init__(self):
        self.root = tempfile.mkdtemp()

    def write(self, name, entries, age_days=0):
        path = Path(self.root) / "project" / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text("".join(json.dumps(entry) + "\n" for entry in entries) + "not json\n")
        stamp = time.time() - age_days * 86400
        os.utime(path, (stamp, stamp))
        return path


class TestScanTranscript(unittest.TestCase):
    def setUp(self):
        self.dir = TranscriptDir()

    def test_first_call_and_tokens_after_each_compact(self):
        path = self.dir.write(
            "a.jsonl",
            [
                assistant(40000),
                assistant(150000),
                boundary("auto"),
                summary("s" * 400),
                assistant(90000),
                assistant(120000),
                boundary("manual"),
                assistant(70000),
            ],
        )
        scan = CB.scan_transcript(str(path))
        assert scan["first_call"] == 40000
        assert [(c["trigger"], c["tokens"]) for c in scan["compacts"]] == [
            ("auto", 90000),
            ("manual", 70000),
        ]

    def test_only_attachments_before_the_first_call_after_a_compact_count(self):
        path = self.dir.write(
            "a.jsonl",
            [
                assistant(40000),
                boundary("auto"),
                attachment("skill_listing", content="x" * 800),
                summary("s" * 400),
                assistant(90000),
                attachment("skill_listing", content="y" * 4000),
            ],
        )
        parts = CB.scan_transcript(str(path))["compacts"][0]["parts"]
        assert parts["skill_listing"] == 800
        assert parts["summary"] == 400

    def test_a_compact_with_no_call_after_it_is_left_out(self):
        path = self.dir.write("a.jsonl", [assistant(40000), boundary("auto"), summary("s")])
        assert CB.scan_transcript(str(path))["compacts"] == []

    def test_invoked_skills_are_counted_per_skill(self):
        skills = [{"name": "big", "content": "b" * 4000}, {"name": "small", "content": "s" * 400}]
        path = self.dir.write(
            "a.jsonl",
            [boundary("auto"), attachment("invoked_skills", skills=skills), assistant(90000)],
        )
        assert dict(CB.scan_transcript(str(path))["compacts"][0]["skills"]) == {
            "big": 4003,
            "small": 405,
        }

    def test_bookkeeping_keys_are_not_counted_as_text(self):
        entry = attachment(
            "deferred_tools_delta", addedNames=["mcp__s__tool"] * 50, addedLines=["line"]
        )
        assert CB.attachment_chars(entry) == len("line")


class TestDeferredTools(unittest.TestCase):
    def setUp(self):
        self.dir = TranscriptDir()

    def test_deltas_add_and_remove_names(self):
        path = self.dir.write(
            "a.jsonl",
            [
                deferred(added=["Read", "mcp__a__one", "mcp__a__two"]),
                deferred(removed=["mcp__a__two"]),
            ],
        )
        assert CB.deferred_tools(str(path)) == {"Read", "mcp__a__one"}

    def test_servers_with_only_login_tools_are_unconnected(self):
        names = {
            "mcp__off__authenticate",
            "mcp__off__complete_authentication",
            "mcp__on__authenticate",
            "mcp__on__search",
            "Read",
        }
        summary_ = CB.deferred_summary(names)
        assert summary_["unconnected_servers"] == 1
        assert summary_["unconnected_tools"] == 2
        assert dict(summary_["per_server"]) == {"off": 2, "on": 2, "built-in": 1}


class TestReport(unittest.TestCase):
    def setUp(self):
        self.dir = TranscriptDir()

    def test_subagent_and_old_transcripts_are_skipped(self):
        self.dir.write("new.jsonl", [assistant(40000)])
        self.dir.write("old.jsonl", [assistant(99000)], age_days=30)
        self.dir.write("subagents/agent.jsonl", [assistant(5000)])
        report = CB.generate_report(self.dir.root, 7)
        assert report["sessions"] == 1
        assert report["session_start"]["min"] == 40000

    def test_report_averages_parts_and_splits_by_trigger(self):
        self.dir.write(
            "a.jsonl",
            [
                assistant(40000),
                boundary("auto"),
                summary("s" * 4000),
                assistant(90000),
                boundary("auto"),
                summary("s" * 8000),
                assistant(110000),
                deferred(added=["mcp__x__authenticate", "mcp__x__complete_authentication"]),
            ],
        )
        report = CB.generate_report(self.dir.root, 7)
        assert report["after_compact"]["median"] == 100000
        assert report["after_compact_by_trigger"]["auto"]["count"] == 2
        assert dict(report["reattached_per_compact"])["summary"] == 1500
        assert report["deferred_tools"]["unconnected_servers"] == 1

    def test_empty_dir_gives_an_empty_report(self):
        report = CB.generate_report(self.dir.root, 7)
        assert report["session_start"] is None
        assert report["deferred_tools"]["total"] == 0

    def test_json_and_text_output_run(self):
        self.dir.write(
            "a.jsonl", [assistant(40000), boundary("auto"), summary("s"), assistant(90000)]
        )
        script = str(HOOKS_DIR / "context-base")
        env = {**os.environ, "CTX_GUARD_COMPILED": "off"}
        as_json = subprocess.run(
            [sys.executable, script, "--projects", self.dir.root, "--json"],
            capture_output=True,
            text=True,
            timeout=20,
            env=env,
        )
        assert json.loads(as_json.stdout)["after_compact"]["min"] == 90000
        as_text = subprocess.run(
            [sys.executable, script, "--projects", self.dir.root, "--days", "3"],
            capture_output=True,
            text=True,
            timeout=20,
            env=env,
        )
        assert "After compact tokens: 1 calls" in as_text.stdout


if __name__ == "__main__":
    unittest.main()
