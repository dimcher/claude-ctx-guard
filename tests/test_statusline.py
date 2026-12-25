import json
import os
import subprocess
import sys
import tempfile
import unittest

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
STATUSLINE = os.path.join(ROOT, "hooks", "ctx-statusline")
SETTINGS = os.path.join(ROOT, "hooks", "ctx_guard_settings.py")


def run_statusline(payload):
    return subprocess.run(
        [sys.executable, STATUSLINE],
        input=json.dumps(payload),
        capture_output=True,
        text=True,
        timeout=10,
    )


class TestStatusline(unittest.TestCase):
    def test_context_window_figures(self):
        result = run_statusline(
            {"context_window": {"context_window_size": 200000, "total_input_tokens": 84000}}
        )
        self.assertEqual(result.returncode, 0)
        self.assertEqual(result.stdout.strip(), "ctx 42% · 84k/200k")

    def test_transcript_fallback(self):
        with tempfile.NamedTemporaryFile("w", suffix=".jsonl", delete=False) as handle:
            handle.write(
                json.dumps(
                    {
                        "message": {
                            "role": "assistant",
                            "usage": {
                                "input_tokens": 1000,
                                "cache_read_input_tokens": 2000,
                                "cache_creation_input_tokens": 3000,
                            },
                        }
                    }
                )
                + "\n"
            )
            path = handle.name
        try:
            result = run_statusline({"transcript_path": path})
            self.assertEqual(result.stdout.strip(), "ctx 6k")
        finally:
            os.unlink(path)

    def test_bad_input_is_silent(self):
        result = subprocess.run(
            [sys.executable, STATUSLINE],
            input="not json",
            capture_output=True,
            text=True,
            timeout=10,
        )
        self.assertEqual(result.returncode, 0)
        self.assertEqual(result.stdout, "")


class TestStatuslineSettings(unittest.TestCase):
    def merge(self, settings):
        directory = tempfile.mkdtemp()
        path = os.path.join(directory, "settings.json")
        hooks = os.path.join(directory, "hooks")
        os.makedirs(hooks)
        with open(path, "w") as handle:
            json.dump(settings, handle)
        subprocess.run(
            [sys.executable, SETTINGS, path, hooks, sys.executable], check=True, timeout=10
        )
        with open(path) as handle:
            return json.load(handle)

    def test_merge_adds_statusline(self):
        merged = self.merge({})
        self.assertIn("statusLine", merged)
        self.assertIn("ctx-statusline", merged["statusLine"]["command"])

    def test_merge_keeps_user_statusline(self):
        merged = self.merge({"statusLine": {"type": "command", "command": "my-own"}})
        self.assertEqual(merged["statusLine"]["command"], "my-own")


if __name__ == "__main__":
    unittest.main()
