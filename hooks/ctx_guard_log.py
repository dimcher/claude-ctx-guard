"""Appends one line to a claude-ctx-guard log file and keeps that file from growing without limit.

log.jsonl and session-outcomes.jsonl are written by every hook. When a file is over MAX_LOG_BYTES,
the next append first cuts it down to the newest complete lines that fit in KEEP_LOG_BYTES. The cut
is written to a temp file in the same folder and renamed over the original, so a reader sees the old
file or the new one, never half of one. The compiled hooks do exactly the same, byte for byte.
Every append and every cut holds an flock on `<file>.lock`, so a cut never drops a line another hook
appended meanwhile. If the lock cannot be taken the work goes ahead without it.
"""

import contextlib
import errno
import os
import time

try:
    import fcntl
except ImportError:
    fcntl = None
    import msvcrt

MAX_LOG_BYTES = 1048576
KEEP_LOG_BYTES = MAX_LOG_BYTES // 2
NEWLINE = b"\n"


WINDOWS_LOCK_WAIT_SECONDS = 3.0
"""How long a Windows hook waits for the lock before it goes ahead without it, well inside the hook timeout."""
WINDOWS_LOCK_RETRY_SECONDS = 0.02
LOCK_HELD_ERRNOS = (errno.EACCES, errno.EDEADLK)


def lock_held_elsewhere(error):
    return error.errno in LOCK_HELD_ERRNOS


def lock_first_byte_windows(handle):
    """msvcrt locks byte 0 without blocking, retried while another process holds it.

    Raises OSError on any other error, or when the lock is still held after WINDOWS_LOCK_WAIT_SECONDS.
    """
    handle.seek(0)
    deadline = time.monotonic() + WINDOWS_LOCK_WAIT_SECONDS
    while True:
        try:
            msvcrt.locking(handle.fileno(), msvcrt.LK_NBLCK, 1)
            return
        except OSError as error:
            if not lock_held_elsewhere(error) or time.monotonic() >= deadline:
                raise
        time.sleep(WINDOWS_LOCK_RETRY_SECONDS)


def lock_exclusive(handle):
    """Block until this process holds an exclusive lock on the open file `handle`.

    flock on macOS and Linux, msvcrt on Windows (which gives up after a few seconds by raising
    OSError). The lock goes when the handle is closed.
    """
    if fcntl:
        fcntl.flock(handle, fcntl.LOCK_EX)
    else:
        lock_first_byte_windows(handle)


REPLACE_TRIES_WINDOWS = 5
REPLACE_RETRY_SECONDS = 0.05


def replace_file(source, target):
    """os.replace, retried a few times on Windows, where it fails while another process has `target` open."""
    tries = REPLACE_TRIES_WINDOWS if os.name == "nt" else 1
    for attempt in range(tries):
        try:
            os.replace(source, target)
            return
        except PermissionError:
            if attempt == tries - 1:
                raise
            time.sleep(REPLACE_RETRY_SECONDS)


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
        replace_file(temp, path)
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
