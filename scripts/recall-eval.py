#!/usr/bin/env python3
"""Offline check of recall's keyword lookup against labelled questions.

Builds a throwaway index from one transcript JSONL, asks each question through the same query()
the hook uses, and prints how many answers were found, how many injections carried only wrong
excerpts, and how many vague prompts got an injection anyway. The main number is wrong excerpts
per injection: lower is better. Nothing is read from or written to the real recall.db.

A questions file is a JSON list of {"prompt": str, "expected_substring": str or null}. A string
means an excerpt must contain it (case-insensitive); null means the prompt should find nothing.

Usage: recall-eval.py TRANSCRIPT.jsonl QUESTIONS.json [--limit N] [--json] [--max-wrong-per-injection X]
"""

import argparse
import json
import os
import sys
import tempfile
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "hooks"))

import ctx_guard_recall
import ctx_guard_recall_scan as scan

SESSION = "eval"
SOURCE = "transcript"
FAR_AWAY = 10**9


def transcript_texts(path):
    """The text of the whole transcript, grouped by origin, in as many scan steps as it takes."""
    size = os.path.getsize(path)
    deadline = time.monotonic() + FAR_AWAY
    texts, start = [], 0
    while start < size:
        segment = scan.segment_texts(path, start, size, deadline)
        texts.append(segment.texts)
        if segment.complete:
            break
        start = segment.reached
    return texts


def build_index(conn, transcript):
    """Fill the index with every chunk of the transcript. Returns the chunk count."""
    for number, texts in enumerate(transcript_texts(transcript)):
        for origin, text in texts.items():
            entries = ctx_guard_recall.chunk_entries(SOURCE, origin, text)
            ctx_guard_recall.index_once(conn, SESSION, f"step{number}-{origin}", entries)
    return ctx_guard_recall.session_chunk_count(conn, SESSION)


def load_questions(path):
    with open(path, encoding="utf-8") as handle:
        questions = json.load(handle)
    for question in questions:
        expected = question.get("expected_substring")
        if not isinstance(question.get("prompt"), str) or not (
            expected is None or isinstance(expected, str)
        ):
            raise ValueError(f"bad question: {question!r}")
    return questions


def is_right(hit, expected):
    return expected is not None and expected.lower() in hit.text.lower()


def judge(question, hits):
    """One question's result: how many excerpts came back and how many of them were wrong."""
    expected = question["expected_substring"]
    right = sum(1 for hit in hits if is_right(hit, expected))
    return {
        "prompt": question["prompt"],
        "expects": expected is not None,
        "excerpts": len(hits),
        "right": right,
        "wrong": len(hits) - right,
    }


def run_questions(conn, questions, limit):
    return [judge(q, ctx_guard_recall.query(conn, SESSION, q["prompt"], limit)) for q in questions]


def count(results, test):
    return sum(1 for result in results if test(result))


def summarize(results, chunks):
    """The counts and the main ratio, wrong excerpts per injection."""
    injections = count(results, lambda r: r["excerpts"] > 0)
    wrong = sum(r["wrong"] for r in results)
    return {
        "chunks": chunks,
        "questions": len(results),
        "answerable": count(results, lambda r: r["expects"]),
        "hits": count(results, lambda r: r["right"] > 0),
        "injections": injections,
        "wrong_excerpts": wrong,
        "wrong_excerpt_injections": count(
            results, lambda r: r["expects"] and r["excerpts"] > 0 and r["right"] == 0
        ),
        "vague_prompts": count(results, lambda r: not r["expects"]),
        "false_injections": count(results, lambda r: not r["expects"] and r["excerpts"] > 0),
        "wrong_per_injection": round(wrong / injections, 3) if injections else 0.0,
    }


def format_summary(summary):
    return "\n".join(
        [
            f"chunks indexed:             {summary['chunks']}",
            f"hits:                       {summary['hits']} of {summary['answerable']} answerable",
            f"wrong-excerpt injections:   {summary['wrong_excerpt_injections']}",
            f"false injections (vague):   {summary['false_injections']} of {summary['vague_prompts']}",
            f"injections:                 {summary['injections']}",
            f"wrong excerpts:             {summary['wrong_excerpts']}",
            f"wrong excerpts / injection: {summary['wrong_per_injection']}",
        ]
    )


def parse_args(argv):
    parser = argparse.ArgumentParser(description="Offline eval of recall's lookup.")
    parser.add_argument("transcript")
    parser.add_argument("questions")
    parser.add_argument("--limit", type=int, default=2, help="excerpts per prompt (default 2)")
    parser.add_argument("--json", action="store_true", help="print the numbers as JSON")
    parser.add_argument("--max-wrong-per-injection", type=float, default=None)
    return parser.parse_args(argv)


def evaluate(transcript, questions_path, limit):
    with tempfile.TemporaryDirectory() as folder:
        conn = ctx_guard_recall.open_db(os.path.join(folder, "eval.db"))
        try:
            chunks = build_index(conn, transcript)
            results = run_questions(conn, load_questions(questions_path), limit)
        finally:
            conn.close()
    return summarize(results, chunks)


def over_budget(summary, ceiling):
    return ceiling is not None and summary["wrong_per_injection"] > ceiling


def main(argv=None):
    args = parse_args(argv)
    summary = evaluate(args.transcript, args.questions, args.limit)
    print(json.dumps(summary, indent=2) if args.json else format_summary(summary))
    return 1 if over_budget(summary, args.max_wrong_per_injection) else 0


if __name__ == "__main__":
    sys.exit(main())
