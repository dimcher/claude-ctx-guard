#!/usr/bin/env python3
"""Offline check of recall's lookup against labelled questions.

Builds a throwaway index from transcript JSONL files, asks each question through the same query()
the hook uses, and reports per category how many answers were found, how many excerpts were wrong
per injection (the main number: lower is better), and how many vague or off-topic prompts got an
injection anyway. Nothing is read from or written to the real recall.db.

A questions file is a JSON list. Each question has:
  prompt               the text to ask
  expected_substring   an excerpt must contain it (case-insensitive); null means nothing should come back
  category             optional label for the report (same_words, paraphrase, vague, off_topic, ...)
  forbidden_substring  optional text that must not appear in an excerpt (a secret that was redacted)
  scope                optional, session (default) or project
  session              optional, which transcript the question is asked from (its file name or the
                       end of it); default is the first transcript
  tokenizer            optional, unicode61 (default) or trigram
Entries whose prompt is empty are skipped, so a half-filled template from `label` is fine.

Modes: keyword (the hook's default), vector (meaning only) and hybrid (both, fused). The last two
need `pip install model2vec` and the model in the local cache (`claude-ctx-guard-config recall
vectors fetch`), or an explicit --model.

Usage:
  recall-eval.py [run] [--transcript FILE_OR_DIR]... [--questions FILE] [--mode keyword|vector|hybrid]
                 [--limit N] [--json] [--max-wrong-per-injection X] [--min-cosine X] [--model NAME]
  recall-eval.py label TRANSCRIPT [--out FILE] [--count N]

Without --transcript and --questions it runs the committed made-up set. To measure your own
transcripts, keep them and the questions outside the repository: `label` writes candidate chunks to
~/.claude/context-guard/recall-eval/ for you to turn into questions.
"""

import argparse
import json
import os
import sys
import tempfile
import time
from pathlib import Path
from typing import NamedTuple

sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "hooks"))

import ctx_guard_recall
import ctx_guard_recall_scan as scan
import ctx_guard_recall_vectors as vectors

REPO = Path(__file__).resolve().parent.parent
FIXTURES = REPO / "tests" / "fixtures"
DEFAULT_QUESTIONS = FIXTURES / "recall-eval-questions.json"
LABEL_DIR = Path("~/.claude/context-guard/recall-eval").expanduser()
PROJECT = "eval-project"
FAR_AWAY = 10**9
MODES = ("keyword", "vector", "hybrid")
KEYWORD, VECTOR, HYBRID = MODES
SCOPES = ("session", "project")
NO_CATEGORY = "all"
CANDIDATE_CHARS = 500
MIN_CANDIDATE_WORDS = 40
DEFAULT_CANDIDATES = 40


class Setup(NamedTuple):
    """What a run needs to answer questions: an index per tokenizer, the session names and how to rank."""

    indexes: dict
    sessions: list
    mode: str
    limit: int
    ranker: object


def transcript_files(paths):
    """The transcript files named by paths: each file as it is, each folder's *.jsonl in name order."""
    found = []
    for entry in paths:
        path = Path(entry)
        found += sorted(path.glob("*.jsonl")) if path.is_dir() else [path]
    return found


def default_transcripts():
    return transcript_files(
        [FIXTURES / "recall-eval-session-a.jsonl", FIXTURES / "recall-eval-session-b.jsonl"]
    )


def session_name(path):
    return Path(path).stem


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


def index_transcript(conn, path):
    """Index every chunk of one transcript as its own session. Returns the chunk count."""
    session = session_name(path)
    for number, texts in enumerate(transcript_texts(path)):
        for origin, text in texts.items():
            entries = ctx_guard_recall.chunk_entries("transcript", origin, text)
            key = f"step{number}-{origin}"
            ctx_guard_recall.index_once(conn, session, key, entries, project=PROJECT)
    return ctx_guard_recall.session_chunk_count(conn, session)


def build_index(db_path, transcripts, tokenizer, embedder, model):
    """A new index of all the transcripts, with vectors when an embedder is given."""
    conn = ctx_guard_recall.open_db(db_path, tokenizer)
    for path in transcripts:
        index_transcript(conn, path)
    if embedder is not None:
        vectors.ensure_model(conn, model)
        vectors.embed_missing(conn, embedder, time.monotonic() + FAR_AWAY)
    return conn


def checked_question(question):
    expected = question.get("expected_substring")
    forbidden = question.get("forbidden_substring")
    bad_text = not isinstance(question.get("prompt"), str)
    bad_expected = not (expected is None or isinstance(expected, str))
    bad_forbidden = not (forbidden is None or isinstance(forbidden, str))
    bad_scope = question.get("scope", "session") not in SCOPES
    bad_tokenizer = (
        question.get("tokenizer", ctx_guard_recall.UNICODE61) not in ctx_guard_recall.TOKENIZERS
    )
    if bad_text or bad_expected or bad_forbidden or bad_scope or bad_tokenizer:
        raise ValueError(f"bad question: {question!r}")
    return question


def load_questions(path):
    """The questions in the file that have a prompt, checked."""
    with open(path, encoding="utf-8") as handle:
        questions = json.load(handle)
    return [checked_question(q) for q in questions if q.get("prompt", "x") != ""]


def tokenizer_of(question):
    return question.get("tokenizer", ctx_guard_recall.UNICODE61)


def session_of(question, sessions):
    """The session a question is asked from: the first one whose name ends with its `session` field."""
    wanted = question.get("session")
    if wanted is None:
        return sessions[0]
    matches = [name for name in sessions if name == wanted or name.endswith(wanted)]
    if not matches:
        raise ValueError(f"no transcript matches session {wanted!r}")
    return matches[0]


def project_of(question):
    return PROJECT if question.get("scope") == "project" else None


def meaning_query(conn, session, prompt, limit, project, ranker):
    """The hits by meaning alone: this session first, then the project's other sessions."""
    hits = ranker.meaning_only(conn, ctx_guard_recall.session_scope(session), prompt, limit)
    if project and len(hits) < limit:
        others = ctx_guard_recall.others_scope(session, project)
        hits += ranker.meaning_only(conn, others, prompt, limit - len(hits))
    return hits


def hits_for(question, setup):
    conn = setup.indexes[tokenizer_of(question)]
    session = session_of(question, setup.sessions)
    project, prompt = project_of(question), question["prompt"]
    if setup.mode == VECTOR:
        return meaning_query(conn, session, prompt, setup.limit, project, setup.ranker)
    ranker = setup.ranker if setup.mode == HYBRID else None
    return ctx_guard_recall.query(conn, session, prompt, setup.limit, project, ranker)


def is_right(hit, question):
    expected, forbidden = question["expected_substring"], question.get("forbidden_substring")
    text = hit.text.lower()
    if expected is None or expected.lower() not in text:
        return False
    return forbidden is None or forbidden.lower() not in text


def judge(question, hits):
    """One question's result: how many excerpts came back and how many of them were wrong."""
    right = sum(1 for hit in hits if is_right(hit, question))
    return {
        "prompt": question["prompt"],
        "category": question.get("category", NO_CATEGORY),
        "expects": question["expected_substring"] is not None,
        "excerpts": len(hits),
        "right": right,
        "wrong": len(hits) - right,
    }


def run_questions(setup, questions):
    return [judge(question, hits_for(question, setup)) for question in questions]


def count(results, test):
    return sum(1 for result in results if test(result))


def summarize(results, chunks=0):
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


def categories_of(results):
    names = []
    for result in results:
        if result["category"] not in names:
            names.append(result["category"])
    return names


def by_category(results):
    return {
        name: summarize([r for r in results if r["category"] == name])
        for name in categories_of(results)
    }


def format_row(name, row):
    label = "false inj." if row["answerable"] == 0 else str(row["hits"])
    cells = [name, str(row["questions"]), label, str(row["injections"]), str(row["wrong_excerpts"])]
    return f"{cells[0]:<14}{cells[1]:>5}{cells[2]:>12}{cells[3]:>6}{cells[4]:>7}{row['wrong_per_injection']:>8}"


def format_table(rows):
    header = f"{'category':<14}{'qs':>5}{'hits':>12}{'inj':>6}{'wrong':>7}{'w/inj':>8}"
    return "\n".join([header, *(format_row(name, row) for name, row in rows.items())])


def format_summary(summary):
    return "\n".join(
        [
            f"mode: {summary['mode']}    chunks indexed: {summary['chunks']}",
            "",
            format_table(summary["categories"]),
            "",
            f"hits:                       {summary['hits']} of {summary['answerable']} answerable",
            f"wrong-excerpt injections:   {summary['wrong_excerpt_injections']}",
            f"false injections (vague):   {summary['false_injections']} of {summary['vague_prompts']}",
            f"injections:                 {summary['injections']}",
            f"wrong excerpts:             {summary['wrong_excerpts']}",
            f"wrong excerpts / injection: {summary['wrong_per_injection']}",
        ]
    )


def closed(indexes):
    for conn in indexes.values():
        conn.close()


def make_indexes(folder, transcripts, questions, embedder, model):
    """One index per tokenizer the questions use, always including the default one."""
    wanted = {ctx_guard_recall.UNICODE61, *(tokenizer_of(q) for q in questions)}
    usable = {name for name in wanted if ctx_guard_recall.usable_tokenizer(name) == name}
    return {
        name: build_index(os.path.join(folder, f"{name}.db"), transcripts, name, embedder, model)
        for name in sorted(usable)
    }


def runnable(questions, indexes):
    """The questions whose tokenizer this SQLite can build; trigram needs SQLite 3.34."""
    return [q for q in questions if tokenizer_of(q) in indexes]


def evaluate(
    transcripts,
    questions,
    limit=2,
    mode=KEYWORD,
    embedder=None,
    min_cosine=None,
    model=vectors.DEFAULT_MODEL,
):
    """Run the questions against a throwaway index. Returns the summary with a per-category table."""
    sessions = [session_name(path) for path in transcripts]
    embedder = None if mode == KEYWORD else embedder
    with tempfile.TemporaryDirectory() as folder:
        indexes = make_indexes(folder, transcripts, questions, embedder, model)
        try:
            ranker = None if embedder is None else make_ranker(embedder, model, min_cosine)
            setup = Setup(indexes, sessions, mode, limit, ranker)
            results = run_questions(setup, runnable(questions, indexes))
            chunks = total_chunks(indexes)
        finally:
            closed(indexes)
    return {**summarize(results, chunks), "mode": mode, "categories": by_category(results)}


def total_chunks(indexes):
    every = ctx_guard_recall.EVERY_SESSION
    return sum(ctx_guard_recall.scope_chunk_count(conn, every) for conn in indexes.values())


def make_ranker(embedder, model, min_cosine):
    floor = vectors.MIN_COSINE if min_cosine is None else min_cosine
    return vectors.Vectors(embedder, model, floor)


def real_embedder(model):
    """The model2vec model as an embedder. May download the model: this is a measuring tool, not a hook."""
    return vectors.load_embedder(model, offline=False)


def over_budget(summary, ceiling):
    return ceiling is not None and summary["wrong_per_injection"] > ceiling


def run_parser():
    parser = argparse.ArgumentParser(description="Offline eval of recall's lookup.")
    parser.add_argument(
        "--transcript", action="append", help="a transcript file or a folder of them; repeatable"
    )
    parser.add_argument("--questions", default=str(DEFAULT_QUESTIONS))
    parser.add_argument("--mode", choices=MODES, default=KEYWORD)
    parser.add_argument("--limit", type=int, default=2, help="excerpts per prompt (default 2)")
    parser.add_argument("--json", action="store_true", help="print the numbers as JSON")
    parser.add_argument("--max-wrong-per-injection", type=float, default=None)
    parser.add_argument(
        "--min-cosine", type=float, default=None, help="floor for a hit found by meaning alone"
    )
    parser.add_argument(
        "--model", default=vectors.DEFAULT_MODEL, help="model2vec model for vector and hybrid"
    )
    return parser


def embedder_for(args):
    return None if args.mode == KEYWORD else real_embedder(args.model)


def run_main(argv):
    args = run_parser().parse_args(argv)
    transcripts = transcript_files(args.transcript) if args.transcript else default_transcripts()
    questions = load_questions(args.questions)
    try:
        embedder = embedder_for(args)
    except Exception as error:
        print(
            f"recall-eval: cannot load {args.model}: {type(error).__name__}: {error}",
            file=sys.stderr,
        )
        return 2
    summary = evaluate(
        transcripts, questions, args.limit, args.mode, embedder, args.min_cosine, args.model
    )
    print(
        json.dumps(summary, indent=2, ensure_ascii=False) if args.json else format_summary(summary)
    )
    return 1 if over_budget(summary, args.max_wrong_per_injection) else 0


def pick_evenly(items, count):
    """At most count items spread over the whole list."""
    if len(items) <= count:
        return list(items)
    step = len(items) / count
    return [items[int(number * step)] for number in range(count)]


def candidate_entries(transcript):
    """(origin, chunk) for every redacted chunk of the transcript that is long enough to ask about."""
    found = []
    for texts in transcript_texts(transcript):
        for origin, text in texts.items():
            for _, _, piece in ctx_guard_recall.chunk_entries("transcript", origin, text):
                if len(piece.split()) >= MIN_CANDIDATE_WORDS:
                    found.append((origin, piece))
    return found


def label_template(transcript, count):
    """Question stubs, each showing one chunk, for the user to fill in."""
    return [
        {
            "candidate_origin": origin,
            "candidate_text": piece[:CANDIDATE_CHARS],
            "category": "",
            "prompt": "",
            "expected_substring": "",
        }
        for origin, piece in pick_evenly(candidate_entries(transcript), count)
    ]


def default_label_path(transcript):
    return LABEL_DIR / f"{session_name(transcript)}-candidates.json"


def inside_repo(path):
    resolved = Path(path).expanduser().resolve()
    return resolved == REPO or REPO in resolved.parents


def label_parser():
    parser = argparse.ArgumentParser(prog="recall-eval.py label")
    parser.add_argument("transcript")
    parser.add_argument(
        "--out", default=None, help=f"where to write; default {LABEL_DIR}/<name>-candidates.json"
    )
    parser.add_argument("--count", type=int, default=DEFAULT_CANDIDATES)
    return parser


def write_template(path, entries):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(entries, ensure_ascii=False, indent=2), encoding="utf-8")


def label_main(argv):
    args = label_parser().parse_args(argv)
    out = Path(args.out).expanduser() if args.out else default_label_path(args.transcript)
    if inside_repo(out):
        print(
            "recall-eval: choose a path outside the repository; this text is from a real session",
            file=sys.stderr,
        )
        return 2
    entries = label_template(args.transcript, max(1, args.count))
    write_template(out, entries)
    print(f"Wrote {len(entries)} candidate chunks (secrets already replaced) to {out}")
    print(
        "Fill in prompt, expected_substring and category for the ones you want, delete the rest, then run:"
    )
    print(f"  recall-eval.py --transcript {args.transcript} --questions {out}")
    return 0


def main(argv=None):
    argv = list(sys.argv[1:] if argv is None else argv)
    if argv[:1] == ["label"]:
        return label_main(argv[1:])
    return run_main(argv[1:] if argv[:1] == ["run"] else argv)


if __name__ == "__main__":
    sys.exit(main())
