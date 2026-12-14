"""Appends one line to a claude-ctx-guard log file and keeps that file from growing without limit.

log.jsonl and session-outcomes.jsonl are written by every hook. When a file is over MAX_LOG_BYTES,
the next append first cuts it down to the newest complete lines that fit in KEEP_LOG_BYTES. The cut
is written to a temp file in the same folder and renamed over the original, so a reader sees the old
file or the new one, never half of one. The compiled hooks do exactly the same, byte for byte.
Every append and every cut holds an flock on `<file>.lock`, so a cut never drops a line another hook
appended meanwhile. If the lock cannot be taken the work goes ahead without it.
"""

import contextlib
import os

try:
    import fcntl
except ImportError:
    fcntl = None
    import msvcrt

MAX_LOG_BYTES = 1048576
KEEP_LOG_BYTES = MAX_LOG_BYTES // 2
NEWLINE = b"\n"


def lock_exclusive(handle):
    """Block until this process holds an exclusive lock on the open file `handle`.

    flock on macOS and Linux. On Windows, msvcrt locks the first byte; LK_LOCK gives up after about
    ten seconds, so it is retried until it holds. The lock goes when the handle is closed.
    """
    if fcntl:
        fcntl.flock(handle, fcntl.LOCK_EX)
        return
    handle.seek(0)
    while True:
        try:
            msvcrt.locking(handle.fileno(), msvcrt.LK_LOCK, 1)
            return
        except OSError:
            continue


def lock_path_for(path):
    return path + ".lock"


def open_lock(path):
    try:
        os.makedirs(os.path.dirname(path), exist_ok=True)
        handle = open(lock_path_for(path), "a")
    except OSError:
        return None
    try:
        lock_exclusive(handle)
    except OSError:
        pass
    return handle


@contextlib.contextmanager
def locked(path):
    """Hold an exclusive flock on `<path>.lock` for the block; runs the block unlocked if the lock fails."""
    handle = open_lock(path)
    try:
        yield
    finally:
        if handle:
            handle.close()


def newest_lines(data, keep):
    """The newest complete lines of `data` that fit in `keep` bytes; an unfinished last line is dropped."""
    start = max(0, len(data) - keep)
    if start > 0 and data[start - 1 : start] != NEWLINE:
        first = data.find(NEWLINE, start)
        start = len(data) if first < 0 else first + 1
    kept = data[start:]
    return kept[: kept.rfind(NEWLINE) + 1]


def temp_path_for(path):
    folder, name = os.path.split(path)
    return os.path.join(folder, f".{name}.{os.getpid()}.tmp")


def write_replacing(path, data):
    temp = temp_path_for(path)
    try:
        with open(temp, "wb") as handle:
            handle.write(data)
        os.replace(temp, path)
    except OSError:
        try:
            os.unlink(temp)
        except OSError:
            pass


def trim_if_large(path):
    """Cut `path` down to its newest lines when it is over MAX_LOG_BYTES. Never raises."""
    try:
        if os.path.getsize(path) <= MAX_LOG_BYTES:
            return
        with open(path, "rb") as handle:
            data = handle.read()
    except OSError:
        return
    write_replacing(path, newest_lines(data, KEEP_LOG_BYTES))


def append_line(path, line):
    """Append `line` plus a newline to `path`, trimming the file first when it is too big."""
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with locked(path):
        trim_if_large(path)
        with open(path, "ab") as handle:
            handle.write(line.encode("utf-8", "replace") + NEWLINE)
