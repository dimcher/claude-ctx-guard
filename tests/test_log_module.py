"""Unit tests for hooks/ctx_guard_log.py: appending and cutting an oversized log file."""
import json
import os
import shutil
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).parent.parent / "hooks"))

import ctx_guard_log


def numbered_lines(count, width=80):
    return b"".join(f"{index:06d}".encode() + b"x" * (width - 7) + b"\n" for index in range(count))


class LogModuleCase(unittest.TestCase):
    def setUp(self):
        self.folder = tempfile.mkdtemp()
        self.path = os.path.join(self.folder, "state", "log.jsonl")
        self.addCleanup(shutil.rmtree, self.folder, ignore_errors=True)

    def seed(self, data):
        os.makedirs(os.path.dirname(self.path), exist_ok=True)
        with open(self.path, "wb") as handle:
            handle.write(data)

    def read(self):
        with open(self.path, "rb") as handle:
            return handle.read()


class TestNewestLines(unittest.TestCase):
    def test_keeps_the_newest_whole_lines(self):
        self.assertEqual(ctx_guard_log.newest_lines(b"aaa\nbbb\nccc\n", 8), b"bbb\nccc\n")

    def test_drops_the_line_the_cut_lands_in(self):
        self.assertEqual(ctx_guard_log.newest_lines(b"aaa\nbbb\nccc\n", 6), b"ccc\n")

    def test_drops_an_unfinished_last_line(self):
        self.assertEqual(ctx_guard_log.newest_lines(b"aaa\nbbb\ncc", 100), b"aaa\nbbb\n")

    def test_a_single_line_longer_than_the_limit_leaves_nothing(self):
        self.assertEqual(ctx_guard_log.newest_lines(b"aaaaaaaaaa\n", 4), b"")

    def test_cut_exactly_on_a_line_start_keeps_that_line(self):
        self.assertEqual(ctx_guard_log.newest_lines(b"aaa\nbbb\n", 4), b"bbb\n")


class TestAppendLine(LogModuleCase):
    def test_creates_the_folder_and_writes_one_line(self):
        ctx_guard_log.append_line(self.path, '{"a": 1}')
        self.assertEqual(self.read(), b'{"a": 1}\n')

    def test_appends_after_existing_lines(self):
        ctx_guard_log.append_line(self.path, "one")
        ctx_guard_log.append_line(self.path, "two")
        self.assertEqual(self.read(), b"one\ntwo\n")

    def test_a_lone_surrogate_does_not_raise(self):
        ctx_guard_log.append_line(self.path, "a\ud800b")
        self.assertEqual(self.read(), b"a?b\n")

    def test_a_file_at_the_limit_is_left_alone(self):
        data = b"x" * (ctx_guard_log.MAX_LOG_BYTES - 1) + b"\n"
        self.seed(data)
        ctx_guard_log.append_line(self.path, "new")
        self.assertEqual(self.read(), data + b"new\n")


class TestRotation(LogModuleCase):
    def oversized(self):
        count = ctx_guard_log.MAX_LOG_BYTES // 80 + 50
        data = numbered_lines(count)
        self.seed(data)
        return data, count

    def test_an_oversized_file_is_cut_to_about_half_with_the_newest_lines(self):
        data, count = self.oversized()
        ctx_guard_log.append_line(self.path, "new")
        result = self.read()
        self.assertLessEqual(len(result), ctx_guard_log.KEEP_LOG_BYTES + 10)
        self.assertGreater(len(result), ctx_guard_log.KEEP_LOG_BYTES - 200)
        self.assertTrue(data.endswith(result[:-4]))
        self.assertTrue(result.startswith(b"0"))

    def test_the_appended_line_survives_the_cut(self):
        self.oversized()
        ctx_guard_log.append_line(self.path, "the newest line")
        self.assertTrue(self.read().endswith(b"\nthe newest line\n"))

    def test_every_kept_line_is_whole(self):
        self.oversized()
        ctx_guard_log.append_line(self.path, "new")
        lines = self.read().split(b"\n")
        self.assertEqual(lines[-1], b"")
        self.assertTrue(all(len(line) == 79 for line in lines[:-2]))

    def test_a_partial_last_line_is_dropped_not_glued_to_the_new_line(self):
        data, _ = self.oversized()
        self.seed(data + b'{"half": ')
        ctx_guard_log.append_line(self.path, '{"ok": 1}')
        result = self.read()
        self.assertTrue(result.endswith(b'x\n{"ok": 1}\n'))
        self.assertNotIn(b"half", result)

    def test_json_lines_stay_parseable_after_the_cut(self):
        for index in range(ctx_guard_log.MAX_LOG_BYTES // 60):
            ctx_guard_log.append_line(self.path, json.dumps({"n": index, "pad": "y" * 30}))
        rows = [json.loads(line) for line in self.read().splitlines()]
        self.assertEqual(rows[-1]["n"], ctx_guard_log.MAX_LOG_BYTES // 60 - 1)
        self.assertEqual([row["n"] for row in rows], list(range(rows[0]["n"], rows[-1]["n"] + 1)))

    def test_no_temp_file_is_left_behind(self):
        self.oversized()
        ctx_guard_log.append_line(self.path, "new")
        self.assertEqual(os.listdir(os.path.dirname(self.path)), ["log.jsonl"])

    def test_a_failed_cut_still_appends_and_cleans_up(self):
        data, _ = self.oversized()
        folder = os.path.dirname(self.path)
        os.mkdir(ctx_guard_log.temp_path_for(self.path))
        ctx_guard_log.append_line(self.path, "new")
        self.assertEqual(self.read(), data + b"new\n")
        os.rmdir(ctx_guard_log.temp_path_for(self.path))
        self.assertEqual(os.listdir(folder), ["log.jsonl"])


if __name__ == "__main__":
    unittest.main()
