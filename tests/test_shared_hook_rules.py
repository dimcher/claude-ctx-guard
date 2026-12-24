"""Rules every hook shares, checked on what they do, on the Python hooks and on any compiled twin
that was built: the CONTEXT_GUARD switch, integer settings, env ranges, payloads and transcript
lines that are not objects, usage counting and the ctxwarn scan-state temp files."""

import importlib.machinery
import importlib.util
import json
import os
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).parent))
sys.path.insert(0, str(Path(__file__).parent.parent / "hooks"))

import ctx_guard_config
import ctx_guard_hook
import ctx_guard_transcript
from rust_parity import binary_path

HOOKS_DIR = Path(__file__).parent.parent / "hooks"
BUDGET_HOOKS = ("context-guard", "bash-budget", "output-budget")
EVERY_HOOK = (
    "ctxwarn",
    "context-guard",
    "bash-budget",
    "output-budget",
    "idle-compact",
    "ctx-status",
)
NOT_OBJECTS = ("[1]", "null", '"text"', "5", "true")


def load_hook(name, env=None):
    loader = importlib.machinery.SourceFileLoader(name.replace("-", "_"), str(HOOKS_DIR / name))
    spec = importlib.util.spec_from_loader(loader.name, loader)
    module = importlib.util.module_from_spec(spec)
    with patch.dict(os.environ, env or {}), patch.object(sys, "argv", [name]):
        spec.loader.exec_module(module)
    return module


def commands_for(name):
    """The Python hook, plus its compiled twin when one was built."""
    commands = [("python", [sys.executable, str(HOOKS_DIR / name)])]
    if binary_path(name).is_file():
        commands.append(("rust", [str(binary_path(name))]))
    return commands


HOOK_SETTING_PREFIXES = (
    "CONTEXT_GUARD",
    "IDLE_COMPACT",
    "CTXWARN",
    "BASH_",
    "OUTPUT_BUDGET",
    "RECALL",
)


def env_without_hook_settings():
    return {
        key: value for key, value in os.environ.items() if not key.startswith(HOOK_SETTING_PREFIXES)
    }


def run_command(command, stdin, home, env=None):
    return subprocess.run(
        command,
        input=stdin,
        capture_output=True,
        text=True,
        timeout=30,
        env={
            **env_without_hook_settings(),
            "HOME": str(home),
            "IDLE_COMPACT": "off",
            **(env or {}),
        },
    )


def big_read_payload(home):
    path = Path(home) / "big.txt"
    path.write_text("".join(f"{index} some text here\n" for index in range(6000)), encoding="utf-8")
    return {
        "hook_event_name": "PreToolUse",
        "tool_name": "Read",
        "tool_input": {"file_path": str(path)},
    }


def big_bash_payload(_home):
    return {"tool_name": "Bash", "tool_response": {"stdout": "x\n" * 9000, "stderr": ""}}


def big_mcp_payload(_home):
    return {"tool_name": "mcp__fake__fetch", "tool_response": "y" * 50000}


TRIMMING_PAYLOADS = {
    "context-guard": big_read_payload,
    "bash-budget": big_bash_payload,
    "output-budget": big_mcp_payload,
}


class HomeCase(unittest.TestCase):
    def new_home(self):
        home = tempfile.mkdtemp()
        self.addCleanup(shutil.rmtree, home, True)
        return home

    def run_each(self, name, payload_for, env=None):
        """(side, result) for the Python hook and its twin, each in a fresh HOME."""
        runs = []
        for side, command in commands_for(name):
            home = self.new_home()
            payload = payload_for(home)
            stdin = payload if isinstance(payload, str) else json.dumps(payload)
            runs.append((side, run_command(command, stdin, home, env)))
        return runs


class TestAsciiInt(unittest.TestCase):
    def test_ascii_whole_numbers_are_read_with_spaces_around(self):
        assert ctx_guard_hook.ascii_int(" 42 ") == 42
        assert ctx_guard_hook.ascii_int("-3") == -3

    def test_digits_from_other_scripts_are_not_numbers(self):
        assert ctx_guard_hook.ascii_int("\u0664\u0662") is None
        assert ctx_guard_hook.ascii_int("\uff14\uff12") is None

    def test_text_that_is_not_a_whole_number_is_none(self):
        for text in ("", "4.2", "abc", "1e3"):
            with self.subTest(text=text):
                assert ctx_guard_hook.ascii_int(text) is None

    def test_env_int_gives_the_default_for_a_bad_value(self):
        with patch.dict(os.environ, {"SOME_LIMIT": "\u0664\u0662"}):
            assert ctx_guard_hook.env_int("SOME_LIMIT", 7) == 7
        with patch.dict(os.environ, {"SOME_LIMIT": " 9 "}):
            assert ctx_guard_hook.env_int("SOME_LIMIT", 7) == 9


class TestContextGuardSwitch(HomeCase):
    def test_off_is_read_in_any_case_and_with_spaces(self):
        for value in ("off", "OFF", " Off ", "\toff\n"):
            with self.subTest(value=value), patch.dict(os.environ, {"CONTEXT_GUARD": value}):
                assert ctx_guard_hook.context_guard_off()

    def test_other_values_leave_the_hooks_on(self):
        for value in ("", "of", "0", "false", "o ff"):
            with self.subTest(value=value), patch.dict(os.environ, {"CONTEXT_GUARD": value}):
                assert not ctx_guard_hook.context_guard_off()

    def test_every_budget_hook_trims_until_the_switch_is_off(self):
        for name in BUDGET_HOOKS:
            for side, result in self.run_each(name, TRIMMING_PAYLOADS[name]):
                with self.subTest(hook=name, side=side):
                    assert result.stdout.strip(), result.stderr[-300:]
            for side, result in self.run_each(
                name, TRIMMING_PAYLOADS[name], {"CONTEXT_GUARD": " OFF "}
            ):
                with self.subTest(hook=name, side=side, switch="off"):
                    assert result.returncode == 0
                    assert result.stdout.strip() == ""

    def test_every_budget_hook_reads_the_switch_through_the_shared_helper(self):
        for name in BUDGET_HOOKS:
            text = (HOOKS_DIR / name).read_text(encoding="utf-8")
            assert "ctx_guard_hook.context_guard_off()" in text, name
            assert 'environ.get("CONTEXT_GUARD"' not in text, name


class TestPayloadsThatAreNotObjects(HomeCase):
    def test_every_hook_exits_quietly(self):
        for name in EVERY_HOOK:
            for payload in NOT_OBJECTS:
                for side, result in self.run_each(name, lambda _home, text=payload: text):
                    with self.subTest(hook=name, payload=payload, side=side):
                        assert result.returncode == 0
                        assert "Traceback" not in result.stderr
                        assert result.stdout.strip() == ""

    def test_fields_of_the_wrong_type_are_ignored(self):
        payload = {
            "tool_name": 5,
            "tool_input": "x",
            "tool_response": [1],
            "transcript_path": 5,
            "prompt": 5,
        }
        for name in EVERY_HOOK:
            for side, result in self.run_each(name, lambda _home: payload):
                with self.subTest(hook=name, side=side):
                    assert result.returncode == 0
                    assert "Traceback" not in result.stderr


class TestConfigEnvRange(unittest.TestCase):
    def env_value(self, key, raw):
        with patch.dict(os.environ, {ctx_guard_config.ENV_MAP[key]: raw}):
            return ctx_guard_config.from_env(key)

    def test_a_value_in_range_is_used(self):
        assert self.env_value("idle_compact_tokens", "70000") == (70000, "env")
        assert self.env_value("idle_compact_cache_ratio", "0.5") == (0.5, "env")

    def test_out_of_range_values_fall_through(self):
        for key, raw in (
            ("idle_compact_tokens", "1"),
            ("idle_compact_tokens", "-5"),
            ("idle_compact_ceiling", "999999999"),
            ("idle_compact_cache_ratio", "1.1"),
            ("idle_compact_cache_ratio", "-inf"),
            ("idle_compact_wait", "5"),
        ):
            with self.subTest(key=key, raw=raw):
                assert self.env_value(key, raw) is None

    def test_nan_and_digits_from_other_scripts_fall_through(self):
        assert self.env_value("idle_compact_cache_ratio", "nan") is None
        assert self.env_value("idle_compact_tokens", "\u0667\u0660\u0660\u0660\u0660") is None

    def test_resolve_moves_on_to_the_default(self):
        with (
            patch.dict(os.environ, {"IDLE_COMPACT_TOKENS": "4000"}),
            patch.object(ctx_guard_config, "load_config", return_value={}),
            patch.object(ctx_guard_config, "from_calibrated", return_value=None),
        ):
            assert ctx_guard_config.resolve("idle_compact_tokens") == (60000, "default")


class TestCtxwarnThreshold(unittest.TestCase):
    def threshold(self, env):
        with patch.dict(os.environ, env):
            for unset in {"CTXWARN_TOKENS", "IDLE_COMPACT_TOKENS"} - env.keys():
                os.environ.pop(unset, None)
            return load_hook("ctxwarn").get_threshold()

    def test_ctxwarn_tokens_comes_first(self):
        assert self.threshold({"CTXWARN_TOKENS": "45000", "IDLE_COMPACT_TOKENS": "90000"}) == 45000

    def test_without_it_the_idle_compact_threshold_is_used(self):
        assert self.threshold({"IDLE_COMPACT_TOKENS": "90000"}) == 90000

    def test_a_bad_ctxwarn_tokens_falls_back(self):
        for bad in ("abc", "0", "-5", "\u0664\u0665\u0660\u0660\u0660"):
            with self.subTest(bad=bad):
                assert (
                    self.threshold({"CTXWARN_TOKENS": bad, "IDLE_COMPACT_TOKENS": "90000"}) == 90000
                )


class TestCtxwarnScanStateTemp(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.mod = load_hook("ctxwarn")

    def setUp(self):
        self.dir = tempfile.mkdtemp()
        self.addCleanup(shutil.rmtree, self.dir, True)

    def test_temp_names_a_killed_hook_leaves_are_ours_to_prune(self):
        hex32 = "0123456789abcdef0123456789abcdef"
        assert self.mod.is_state_file(f".{hex32}.4242.tmp")
        assert self.mod.is_state_file(f"{hex32}.tmp")
        assert not self.mod.is_state_file("notes.tmp")
        assert not self.mod.is_state_file(f".{hex32}.tmp.bak")

    def test_each_process_writes_through_its_own_temp_name(self):
        path = os.path.join(self.dir, "0123456789abcdef0123456789abcdef")
        seen = []
        real_replace = self.mod.ctx_guard_log.replace_file

        def spy(source, target):
            seen.append(os.path.basename(source))
            real_replace(source, target)

        with patch.object(self.mod.ctx_guard_log, "replace_file", spy):
            self.mod.save_scan_state(path, {"size": 1})
        assert seen == [f".{os.path.basename(path)}.{os.getpid()}.tmp"]
        assert json.loads(Path(path).read_text()) == {"size": 1}

    def test_a_failed_write_leaves_no_temp_file(self):
        path = os.path.join(self.dir, "0123456789abcdef0123456789abcdef")
        with self.assertRaises(TypeError):
            self.mod.save_scan_state(path, {"bad": object()})
        assert os.listdir(self.dir) == []


class TestContextGuardTranscriptLines(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.mod = load_hook("context-guard", {"CONTEXT_GUARD": "off"})

    def test_lines_that_are_not_objects_give_no_blocks(self):
        for line in (
            "[1]",
            "null",
            "5",
            '{"message": [1]}',
            '{"message": {"content": "text"}}',
            "{",
        ):
            with self.subTest(line=line):
                assert self.mod.content_blocks(line) == []

    def test_only_object_blocks_are_kept(self):
        line = json.dumps({"message": {"content": [1, "x", {"type": "tool_use", "id": "a"}]}})
        assert self.mod.content_blocks(line) == [{"type": "tool_use", "id": "a"}]

    def test_tool_rounds_survive_odd_lines_in_between(self):
        use = {"type": "tool_use", "id": "u1", "name": "Bash", "input": {}}
        result = {"type": "tool_result", "tool_use_id": "u1", "content": "abc"}
        lines = [
            "[1]",
            json.dumps({"message": {"content": [use, 7]}}),
            "null",
            json.dumps({"message": {"content": [result]}}),
        ]
        uses, results = self.mod.tool_uses_and_results(lines)
        assert list(uses) == ["u1"]
        assert [tool_id for tool_id, _size in results] == ["u1"]


def usage_entry(usage, **extra):
    return {"message": {"usage": usage, **extra.pop("message", {})}, **extra}


class TestTranscriptUsage(unittest.TestCase):
    def test_main_thread_total_adds_input_and_both_caches(self):
        usage = {
            "input_tokens": 10,
            "cache_read_input_tokens": 70,
            "cache_creation_input_tokens": 20,
        }
        assert ctx_guard_transcript.usage_total(usage_entry(usage)) == 100
        assert ctx_guard_transcript.cache_hit_ratio(usage_entry(usage)) == 0.7

    def test_subagent_synthetic_and_zero_lines_do_not_count(self):
        usage = {"input_tokens": 500}
        entries = (
            usage_entry(usage, isSidechain=True),
            usage_entry(usage, message={"model": "<synthetic>"}),
            usage_entry({"input_tokens": 0}),
            usage_entry({}),
            {"message": "text"},
            [1],
        )
        for entry in entries:
            with self.subTest(entry=entry):
                assert ctx_guard_transcript.usage_total(entry) is None

    def test_counts_that_are_not_numbers_read_as_zero(self):
        usage = {
            "input_tokens": "9",
            "cache_read_input_tokens": True,
            "cache_creation_input_tokens": float("nan"),
        }
        assert ctx_guard_transcript.context_size(usage) == 0

    def test_cache_creation_counts_read_both_lifetimes(self):
        creation = {"ephemeral_1h_input_tokens": 7, "ephemeral_5m_input_tokens": 3}
        entry = usage_entry({"input_tokens": 1, "cache_creation": creation})
        assert ctx_guard_transcript.cache_creation_counts(entry) == (7, 3)
        assert ctx_guard_transcript.cache_creation_counts({"message": {"usage": []}}) == (0, 0)


def usage_transcript(home, tokens, extra_lines=()):
    path = Path(home) / "transcript.jsonl"
    lines = [*extra_lines, {"message": {"usage": {"input_tokens": tokens}}}]
    path.write_text("".join(json.dumps(line) + "\n" for line in lines), encoding="utf-8")
    return {"hook_event_name": "UserPromptSubmit", "transcript_path": str(path)}


def ctxwarn_at(tokens, extra_lines=()):
    return "ctxwarn", lambda home: usage_transcript(home, tokens, extra_lines)


COMPACT_BOUNDARY = {"type": "system", "subtype": "compact_boundary"}


def bash_of(size):
    return "bash-budget", lambda _home: {
        "tool_name": "Bash",
        "tool_response": {"stdout": "x\n" * (size // 2), "stderr": ""},
    }


def mcp_of(size, tool="mcp__fake__fetch"):
    return "output-budget", lambda _home: {"tool_name": tool, "tool_response": "y" * size}


def main_thread_bash(_home):
    return {
        "hook_event_name": "PreToolUse",
        "tool_name": "Bash",
        "tool_input": {"command": "npm test"},
    }


ENV_CHANGES = {
    "CTXWARN_TOKENS": (ctxwarn_at(70000), {"CTXWARN_TOKENS": "80000"}),
    "CTXWARN_COMPACTIONS": (ctxwarn_at(5000, [COMPACT_BOUNDARY]), {"CTXWARN_COMPACTIONS": "1"}),
    "IDLE_COMPACT_TOKENS": (ctxwarn_at(70000), {"IDLE_COMPACT_TOKENS": "100000"}),
    "CONTEXT_GUARD": (bash_of(20000), {"CONTEXT_GUARD": "off"}),
    "CONTEXT_GUARD_BASH_WRAP": (
        ("context-guard", main_thread_bash),
        {"CONTEXT_GUARD_BASH_WRAP": "off"},
    ),
    "BASH_BUDGET": (bash_of(20000), {"BASH_BUDGET": "off"}),
    "BASH_MAX_OUTPUT_LENGTH": (bash_of(20000), {"BASH_MAX_OUTPUT_LENGTH": "10000"}),
    "OUTPUT_BUDGET": (mcp_of(50000), {"OUTPUT_BUDGET": "off"}),
    "OUTPUT_BUDGET_BYTES": (mcp_of(30000), {"OUTPUT_BUDGET_BYTES": "100000"}),
    "OUTPUT_BUDGET_HEAD": (mcp_of(50000), {"OUTPUT_BUDGET_HEAD": "100"}),
    "OUTPUT_BUDGET_TAIL": (mcp_of(50000), {"OUTPUT_BUDGET_TAIL": "0"}),
    "OUTPUT_BUDGET_EXEMPT": (mcp_of(50000), {"OUTPUT_BUDGET_EXEMPT": "mcp__fake__"}),
    "CONTEXT_GUARD_READ": (
        ("context-guard", big_read_payload),
        {"CONTEXT_GUARD_READ": "log"},
    ),
}

COVERED_BY_IDLE_COMPACT_TESTS = {
    "IDLE_COMPACT_CEILING": (
        "test_hooks.TestIdleCompactBaseGuard.test_high_base_session_is_skipped_with_reason",
        "test_rust_parity_idle_compact.TestDecisionBranches.test_ceiling_from_env",
    ),
    "IDLE_COMPACT_CACHE_RATIO": (
        "test_hooks.TestIdleCompactBaseGuard.test_enough_gain_compacts",
        "test_rust_parity_idle_compact.TestDecisionBranches.test_cache_ratio_from_env",
    ),
    "IDLE_COMPACT_WAIT": (
        "test_hooks.TestIdleCompactLostOutcomes.test_a_longer_wait_setting_keeps_the_record_open_longer",
        "test_rust_parity_idle_compact.TestLostOutcomes.test_a_longer_wait_setting_keeps_the_record_open",
    ),
    "IDLE_COMPACT_MIN_GAIN": (
        "test_hooks.TestIdleCompactBaseGuard.test_min_gain_env_overrides_default",
        "test_rust_parity_idle_compact.TestDecisionBranches.test_threshold_from_env",
    ),
    "IDLE_COMPACT_CACHE_WAIT": (
        "test_budgets.TestIdleCompactTriggerAndCache.test_long_cache_session_waits_until_just_before_expiry",
        "test_rust_parity_idle_compact.TestWorker.test_cache_wait_off_mode_skips_the_candidate",
    ),
    "IDLE_COMPACT_AUTO_CALIBRATE": (
        "test_integration.TestAutoCalibrateSwitch.test_off_switch_never_starts_the_calibrator",
        "test_rust_parity_idle_compact.TestAutoCalibrate.test_enough_new_outcomes_start_a_run_until_the_switch_is_off",
    ),
    "CLAUDE_CODE_AUTO_COMPACT_WINDOW": (
        "test_budgets.TestIdleCompactTriggerAndCache.test_ceiling_follows_learned_compact_points",
        "test_rust_parity_idle_compact.TestDecisionBranches.test_window_setting_lowers_the_ceiling",
    ),
    "IDLE_COMPACT": (
        "test_rust_parity_idle_compact.TestShadowMode.test_shadow_logs_would_send_and_never_types",
        "test_rust_parity_idle_compact.TestDecisionBranches.test_idle_compact_off_does_nothing",
    ),
    "IDLE_COMPACT_CONFIRM_SECONDS": (
        "test_hooks.TestIdleCompactConfirmation.test_confirm_seconds_defaults_and_rejects_bad_values",
        "test_rust_parity_idle_compact.TestConfirmation.test_short_confirm_window_still_sees_the_boundary",
    ),
}


COVERED_BY_RECALL_TESTS = {
    "RECALL_ENABLED": ("test_recall.TestSettings.test_the_switch_turns_the_hook_off",),
    "RECALL_PROMPTS": ("test_recall.TestSettings.test_prompts_setting_sets_the_window",),
    "RECALL_MAX_SNIPPETS": ("test_recall.TestSettings.test_snippet_setting_caps_the_excerpts",),
    "RECALL_MAX_CHARS": ("test_recall.TestSettings.test_char_setting_caps_the_text",),
    "RECALL_TOKENIZER": ("test_recall.TestChoiceSettings.test_the_environment_sets_them",),
    "RECALL_SCOPE": ("test_recall.TestChoiceSettings.test_the_environment_sets_them",),
    "RECALL_VECTORS": ("test_recall.TestVectorSettingsAndFetch.test_the_environment_sets_them",),
    "RECALL_VECTOR_MODEL": (
        "test_recall.TestVectorSettingsAndFetch.test_the_environment_sets_them",
    ),
}


def documented_env_vars():
    page = (Path(__file__).parent.parent / "docs" / "configuration.md").read_text(encoding="utf-8")
    table = page.split("### Environment Variables", 1)[1].split("\n### ", 1)[0]
    return {line.split("`")[1] for line in table.splitlines() if line.startswith("| `")}


def test_exists(dotted):
    module_name, class_name, method_name = dotted.split(".")
    module = importlib.import_module(module_name)
    return callable(getattr(getattr(module, class_name, None), method_name, None))


class TestEveryDocumentedEnvVarChangesBehaviour(HomeCase):
    def outputs(self, name, payload_for, env=None):
        return {side: result.stdout for side, result in self.run_each(name, payload_for, env)}

    def test_every_documented_variable_has_a_check(self):
        assert documented_env_vars() == set(ENV_CHANGES) | set(COVERED_BY_IDLE_COMPACT_TESTS) | set(
            COVERED_BY_RECALL_TESTS
        )

    def test_setting_the_variable_changes_what_the_hook_does(self):
        for variable, ((name, payload_for), env) in ENV_CHANGES.items():
            before, after = self.outputs(name, payload_for), self.outputs(name, payload_for, env)
            for side in before:
                with self.subTest(variable=variable, side=side):
                    assert before[side] != after[side]

    def test_both_sides_agree_on_each_change(self):
        for variable, ((name, payload_for), env) in ENV_CHANGES.items():
            after = self.outputs(name, payload_for, env)
            with self.subTest(variable=variable):
                assert len({output.strip() == "" for output in after.values()}) == 1

    def test_idle_compact_and_recall_variables_point_at_real_tests(self):
        for variable, names in {**COVERED_BY_IDLE_COMPACT_TESTS, **COVERED_BY_RECALL_TESTS}.items():
            for dotted in names:
                with self.subTest(variable=variable, test=dotted):
                    assert test_exists(dotted)


if __name__ == "__main__":
    unittest.main()
