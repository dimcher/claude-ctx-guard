"""Seeded random payloads: the Rust hooks must match the Python hooks on every one.

Set CTX_GUARD_FUZZ_SEED to replay a failure and CTX_GUARD_FUZZ_CASES to run more cases per hook.
"""

import json
import os
import random
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).parent))

from rust_parity import HOOKS_DIR, ON_WINDOWS, ParityCase, binary_path, run_pair, skip_without
from test_rust_parity_context_guard import same_filter_launch

SEED = int(os.environ.get("CTX_GUARD_FUZZ_SEED", "20261210"))
CASES = int(os.environ.get("CTX_GUARD_FUZZ_CASES", "40"))
MAX_DEPTH = 3

ODD_STRINGS = [
    "",
    " ",
    "x",
    "Error: it failed",
    "é中\U0001f600",
    "\u0000",
    "\ud800",
    "a\nb\r\nc",
    "\t",
    "null",
    "{}",
    "[1,",
    "1e400",
    "-0",
    "\\",
    '"',
]
ODD_NUMBERS = [
    0,
    1,
    -1,
    7,
    2**31,
    2**53 + 1,
    2**63 - 1,
    2**63,
    -(2**63) - 1,
    10**20,
    10**400,
    0.5,
    -0.0,
    1e308,
    5e-324,
    3.0,
    123456.789,
]


def odd_scalar(rng):
    pick = rng.randrange(5)
    if pick == 0:
        return None
    if pick == 1:
        return rng.choice([True, False])
    if pick == 2:
        return rng.choice(ODD_NUMBERS)
    if pick == 3:
        return rng.choice(ODD_STRINGS)
    return text_body(rng)


def odd_value(rng, depth=0):
    if depth >= MAX_DEPTH or rng.random() < 0.5:
        return odd_scalar(rng)
    if rng.random() < 0.5:
        return [odd_value(rng, depth + 1) for _ in range(rng.randrange(4))]
    return {
        rng.choice(["type", "text", "content", "x", ""]): odd_value(rng, depth + 1)
        for _ in range(rng.randrange(4))
    }


def text_body(rng):
    lines = rng.choice([1, 5, 300, 2500])
    noisy = rng.random() < 0.3
    return "".join(
        f"{index} {'Error: thing failed' if noisy and index % 7 == 0 else 'abcdef'} {rng.choice(ODD_STRINGS)}\n"
        for index in range(lines)
    )


def maybe_odd(rng, good):
    return odd_value(rng) if rng.random() < 0.3 else good


def drop_some_keys(rng, payload):
    return {key: value for key, value in payload.items() if rng.random() > 0.1}


def bash_budget_payload(rng):
    response = {
        "stdout": maybe_odd(rng, text_body(rng)),
        "stderr": maybe_odd(rng, rng.choice(["", text_body(rng)])),
    }
    if rng.random() < 0.2:
        response["interrupted"] = odd_value(rng)
    payload = {"tool_name": maybe_odd(rng, "Bash"), "tool_response": maybe_odd(rng, response)}
    if rng.random() < 0.2:
        payload["agent_id"] = odd_value(rng)
    return drop_some_keys(rng, payload)


def output_budget_response(rng):
    pick = rng.randrange(4)
    if pick == 0:
        return text_body(rng)
    if pick == 1:
        return [
            {"type": "text", "text": maybe_odd(rng, text_body(rng))}
            for _ in range(rng.randrange(1, 4))
        ]
    if pick == 2:
        return {"content": [{"type": maybe_odd(rng, "text"), "text": text_body(rng)}]}
    return odd_value(rng)


def output_budget_payload(rng):
    tool = rng.choice(["mcp__fake__fetch", "mcp__x__y", "Read", "mcp__", ""])
    payload = {"tool_name": maybe_odd(rng, tool), "tool_response": output_budget_response(rng)}
    if rng.random() < 0.2:
        payload["agent_id"] = odd_value(rng)
    return drop_some_keys(rng, payload)


def context_guard_payload(rng):
    pick = rng.randrange(3)
    if pick == 0:
        tool_input = {
            "command": maybe_odd(rng, rng.choice(["ls", "cat big.log", "npm test", "exec foo"]))
        }
        if rng.random() < 0.2:
            tool_input["run_in_background"] = odd_value(rng)
        payload = {
            "hook_event_name": "PreToolUse",
            "tool_name": "Bash",
            "tool_input": maybe_odd(rng, tool_input),
        }
    elif pick == 1:
        tool_input = {
            "file_path": maybe_odd(rng, rng.choice(["/no/such/file", "", "relative.txt"]))
        }
        for key in ("limit", "offset", "pages"):
            if rng.random() < 0.15:
                tool_input[key] = odd_value(rng)
        payload = {
            "hook_event_name": "PreToolUse",
            "tool_name": "Read",
            "tool_input": maybe_odd(rng, tool_input),
        }
    else:
        payload = {
            "hook_event_name": "SessionStart",
            "source": maybe_odd(rng, "compact"),
            "transcript_path": maybe_odd(rng, "/no/such/transcript"),
        }
    if rng.random() < 0.1:
        payload["agent_id"] = odd_value(rng)
    return drop_some_keys(rng, payload)


def usage_line(rng):
    usage = {
        key: maybe_odd(rng, rng.choice([0, 1000, 90000, 180000]))
        for key in ("input_tokens", "cache_read_input_tokens", "cache_creation_input_tokens")
        if rng.random() > 0.2
    }
    entry = {"type": "assistant", "message": maybe_odd(rng, {"usage": maybe_odd(rng, usage)})}
    return json.dumps(entry)


def transcript_text(rng):
    lines = []
    for _ in range(rng.randrange(1, 8)):
        pick = rng.random()
        if pick < 0.6:
            lines.append(usage_line(rng))
        elif pick < 0.75:
            lines.append(json.dumps({"type": "system", "subtype": "compact_boundary"}))
        elif pick < 0.9:
            lines.append(json.dumps(odd_value(rng)))
        else:
            lines.append(rng.choice(ODD_STRINGS))
    return "\n".join(lines) + rng.choice(["\n", ""])


def payloads(builder, salt):
    rng = random.Random(f"{SEED}-{salt}")
    return [builder(rng) for _ in range(CASES)]


class FuzzCase(ParityCase):
    def replay_hint(self, index):
        return f"case {index}; replay with CTX_GUARD_FUZZ_SEED={SEED} CTX_GUARD_FUZZ_CASES={CASES}"

    def windows_skip_reason(self, payload):
        return None

    def check_all(self, script, binary, cases, setup_for=None):
        for index, payload in enumerate(cases):
            with self.subTest(self.replay_hint(index), payload=json.dumps(payload)[:120]):
                setup = setup_for(payload) if setup_for else None
                python, rust = run_pair(script, binary, payload, setup=setup)
                self.assert_parity_or_known_skip(python, rust, payload)

    def assert_parity_or_known_skip(self, python, rust, payload):
        reason = self.windows_skip_reason(payload) if ON_WINDOWS else None
        try:
            self.assert_parity(python, rust)
        except AssertionError:
            if not reason:
                raise
            self.skipTest(reason)


@skip_without("bash-budget")
class TestBashBudgetFuzz(FuzzCase):
    def test_random_payloads_match(self):
        self.check_all("bash-budget", "bash-budget", payloads(bash_budget_payload, "bash-budget"))


@skip_without("output-budget")
class TestOutputBudgetFuzz(FuzzCase):
    def windows_skip_reason(self, payload):
        if "\\r\\n" in json.dumps(payload):
            return 'Windows Python text mode writes "\\r\\n" in the spill as "\\r\\r\\n"'
        return None

    def test_random_payloads_match(self):
        self.check_all(
            "output-budget", "output-budget", payloads(output_budget_payload, "output-budget")
        )


@skip_without("context-guard")
class TestContextGuardFuzz(FuzzCase):
    def assert_parity(self, python, rust):
        python.stdout = same_filter_launch(python.stdout)
        rust.stdout = same_filter_launch(rust.stdout)
        super().assert_parity(python, rust)

    def test_random_payloads_match(self):
        self.check_all(
            "context-guard", "context-guard", payloads(context_guard_payload, "context-guard")
        )


@skip_without("ctxwarn")
class TestCtxwarnFuzz(FuzzCase):
    def setUp(self):
        self.dir = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.dir, True)

    def transcript_payload(self, index, text):
        path = self.dir / f"transcript-{index}.jsonl"
        path.write_text(text, errors="surrogatepass", encoding="utf-8", newline="\n")
        return {"transcript_path": str(path), "hook_event_name": "UserPromptSubmit"}

    def test_random_transcripts_match(self):
        rng = random.Random(f"{SEED}-ctxwarn")
        cases = [self.transcript_payload(index, transcript_text(rng)) for index in range(CASES)]
        self.check_all("ctxwarn", "ctxwarn", cases)


def filter_stream(rng):
    pieces = [
        b"plain line\n",
        b"Error: it failed\n",
        b"\xff\xfe broken utf-8\n",
        b"\r\n",
        b"no newline",
        b"x" * 300,
        "\u00e9\u4e2d\n".encode(),
        b"\x00",
        b"FATAL panic denied\n",
        b"\n" * 50,
        "caf\u00e9error \u212aelvin \u017ftop\n".encode(),
        b"b" * 400 + b" fatal late\n",
    ]
    size = rng.choice([0, 10, 3000, 7999, 8000, 8001, 20000, 200000])
    out = bytearray()
    while len(out) < size:
        out += rng.choice(pieces)
    return bytes(out[:size])


def run_filter(command, stream):
    work = Path(tempfile.mkdtemp())
    spill, marker = work / "spill.txt", work / "spill.txt.done"
    try:
        result = subprocess.run(
            [*command, str(spill), str(marker)], input=stream, capture_output=True, timeout=60
        )
        shown = result.stdout.replace(str(spill).encode(), b"<SPILL>")
        return (
            result.returncode,
            shown,
            spill.read_bytes() if spill.exists() else None,
            marker.exists(),
        )
    finally:
        shutil.rmtree(work, True)


@skip_without("context-guard-filter")
class TestFilterFuzz(unittest.TestCase):
    maxDiff = None

    def test_random_streams_match(self):
        rng = random.Random(f"{SEED}-filter")
        python = [sys.executable, str(HOOKS_DIR / "context-guard-filter")]
        rust = [str(binary_path("context-guard-filter"))]
        for index in range(CASES):
            stream = filter_stream(rng)
            with self.subTest(
                f"case {index}; replay with CTX_GUARD_FUZZ_SEED={SEED} CTX_GUARD_FUZZ_CASES={CASES}",
                size=len(stream),
            ):
                assert run_filter(rust, stream) == run_filter(python, stream)


if __name__ == "__main__":
    unittest.main()
