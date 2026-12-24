"""Reads what the recall hook needs from a Claude Code transcript and from spill files.

Finds compact boundaries from a byte offset, turns the lines before a boundary into text labelled
by who wrote it, and names the spill files that text mentions. Every read is bounded by a deadline
or a size cap, so a huge transcript cannot stall a prompt.
"""

import collections
import hashlib
import json
import os
import re
import time
from typing import NamedTuple

import ctx_guard_recall
import ctx_guard_transcript

BOUNDARY_MARKER = b'"compact_boundary"'
SCAN_BLOCK_BYTES = 4 * 1024 * 1024
FIRST_RUN_TAIL_BYTES = 16 * 1024 * 1024
MAX_SEGMENT_BYTES = 32 * 1024 * 1024
STEP_BYTES = 2 * 1024 * 1024
MAX_SEGMENT_CHARS = 2_000_000
MAX_SPILL_FILES = 20
MAX_SPILL_CHARS = 200_000
MAX_TOOL_INPUT_CHARS = 1000
HEAD_BYTES = 1024
SPILL_PATH = re.compile(re.escape(ctx_guard_recall.SPILL_DIR) + r"[\\/][\w.\-]*\w")


class Segment(NamedTuple):
    """Text of the transcript lines in [start, reached), by origin. complete is False when a deadline cut it short."""

    start: int
    reached: int
    complete: bool
    texts: dict


def line_start_at_or_after(path, offset):
    """The first line start at or after offset."""
    if offset <= 0:
        return 0
    with open(path, "rb") as handle:
        handle.seek(offset - 1)
        data = handle.read(SCAN_BLOCK_BYTES)
    newline = data.find(b"\n")
    return offset + newline if newline >= 0 else os.path.getsize(path)


def first_run_start(path):
    """Where a session seen for the first time is scanned from: the last FIRST_RUN_TAIL_BYTES, from a line start."""
    size = os.path.getsize(path)
    return line_start_at_or_after(path, max(0, size - FIRST_RUN_TAIL_BYTES))


def transcript_identity(path):
    """What tells one transcript file from a rewritten one: its inode and a hash of its first bytes."""
    stat = os.stat(path)
    with open(path, "rb") as handle:
        head = handle.read(HEAD_BYTES).split(b"\n")[0]
    return {"inode": stat.st_ino, "head": hashlib.sha1(head).hexdigest() if head else ""}


def is_boundary_line(raw):
    if BOUNDARY_MARKER not in raw:
        return False
    entry = ctx_guard_transcript.parse_entry(raw.decode("utf-8", "replace"))
    return entry is not None and ctx_guard_transcript.is_compact_boundary(entry)


def boundaries_in(data, base):
    """(start, end) byte offsets of each compact_boundary line in data, which holds whole lines."""
    found = []
    position = 0
    for raw in data.split(b"\n"):
        if is_boundary_line(raw):
            found.append((base + position, base + position + len(raw) + 1))
        position += len(raw) + 1
    return found


def find_boundaries(path, start, deadline):
    """([(line start, line end), ...], offset reached, reached the end of the file).

    A last line without a newline is left for later.
    """
    found = []
    offset = start
    carry = b""
    complete = False
    with open(path, "rb") as handle:
        handle.seek(start)
        while time.monotonic() < deadline:
            block = handle.read(SCAN_BLOCK_BYTES)
            if not block:
                complete = True
                break
            data = carry + block
            end = data.rfind(b"\n") + 1
            found += boundaries_in(data[:end], offset)
            offset += end
            carry = data[end:]
    return found, offset, complete


def read_range(path, start, end):
    with open(path, "rb") as handle:
        handle.seek(start)
        return handle.read(end - start)


def step_end(path, start, end):
    """Where one step from start stops: a line start about STEP_BYTES on, never past end."""
    return min(end, line_start_at_or_after(path, start + STEP_BYTES))


def block_pieces(block, role):
    """(origin, text) pairs for one content block of a user or assistant line."""
    kind = block.get("type")
    if kind == "text":
        return [(role, block.get("text"))]
    if kind == "tool_use":
        return [
            (
                ctx_guard_recall.ORIGIN_ASSISTANT,
                json.dumps(block.get("input"), ensure_ascii=False)[:MAX_TOOL_INPUT_CHARS],
            )
        ]
    if kind == "tool_result":
        return content_pieces(block.get("content"), ctx_guard_recall.ORIGIN_TOOL)
    return []


def content_pieces(content, role):
    if isinstance(content, str):
        return [(role, content)]
    if not isinstance(content, list):
        return []
    pieces = []
    for block in content:
        if isinstance(block, dict):
            pieces += block_pieces(block, role)
    return pieces


def entry_pieces(entry):
    """(origin, text) pairs of one line; compact summaries and subagent lines give none."""
    role = {
        "user": ctx_guard_recall.ORIGIN_USER,
        "assistant": ctx_guard_recall.ORIGIN_ASSISTANT,
    }.get(entry.get("type"))
    if (
        role is None
        or entry.get("isCompactSummary")
        or entry.get("isSidechain")
        or entry.get("isMeta")
    ):
        return []
    message = ctx_guard_transcript.message_of(entry)
    pieces = content_pieces(message.get("content"), role) if message else []
    return [
        (origin, text)
        for origin, text in pieces
        if isinstance(text, str) and not quotes_recall(text)
    ]


def quotes_recall(text):
    """True for text that holds recall's own header or fence, so recall never indexes its own excerpts."""
    return ctx_guard_recall.FENCE_MARK in text or ctx_guard_recall.HEADER_MARK in text


class NewestText:
    """Pieces of text kept in order; the oldest are dropped once they pass MAX_SEGMENT_CHARS."""

    def __init__(self):
        self.pieces = collections.deque()
        self.size = 0

    def add(self, origin, text):
        text = text[-MAX_SEGMENT_CHARS:]
        self.pieces.append((origin, text))
        self.size += len(text)
        while self.size > MAX_SEGMENT_CHARS:
            self.size -= len(self.pieces.popleft()[1])

    def by_origin(self):
        grouped = {}
        for origin, text in self.pieces:
            grouped[origin] = grouped.get(origin, "") + text + "\n"
        return grouped


def line_pieces(raw):
    entry = (
        ctx_guard_transcript.parse_entry(raw.decode("utf-8", "replace")) if raw.strip() else None
    )
    return entry_pieces(entry) if entry else []


def segment_texts(path, start, end, deadline):
    """The readable text of the lines from start toward end by origin, one step of at most STEP_BYTES.

    Only the newest MAX_SEGMENT_BYTES before end are read, and MAX_SEGMENT_CHARS of text are kept.
    complete is True when the step reached end. Stops at the deadline and says so; `reached` is
    then the start of the first line not read.
    """
    first = max(start, end - MAX_SEGMENT_BYTES)
    stop = step_end(path, first, end)
    kept = NewestText()
    position = 0
    for raw in read_range(path, first, stop).split(b"\n"):
        if time.monotonic() >= deadline:
            return Segment(first, first + position, False, kept.by_origin())
        for origin, text in line_pieces(raw):
            kept.add(origin, text)
        position += len(raw) + 1
    return Segment(first, stop, stop >= end, kept.by_origin())


def spill_paths(text):
    """Spill files the text mentions that still exist, each once, at most MAX_SPILL_FILES."""
    found = []
    for path in SPILL_PATH.findall(text):
        if path not in found and os.path.isfile(path):
            found.append(path)
    return found[:MAX_SPILL_FILES]


def read_spill(path):
    with open(path, encoding="utf-8", errors="replace") as handle:
        return handle.read(MAX_SPILL_CHARS)
