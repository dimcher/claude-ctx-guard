"""The Rust ctx-guard-cli must print, exit and act exactly as bin/ctx-guard does.

Each case builds the same layout twice, once per side, in its own temp root: a copy of the
script under app/bin, hooks and dashboard files beside it, a temp HOME, and a stubs folder that
is the whole PATH. The stubs stand in for osascript, launchctl, pgrep, pkill, open, brew and the
browser, and log every call. The Rust binary runs with the copied script's path as argv[0], as
the hand-over passes it. Exit code, stdout, stderr, the stub log and the LaunchAgents folder
must match once each root is written as <ROOT>.
"""

import http.server
import os
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import threading
import time
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).parent))

from rust_parity import (
    ROOT,
    binary_path,
    skip_on_windows,
    skip_without,
    utf8_python_env,
    windows_env,
)

BINARY = "ctx-guard-cli"
SHELL_STUBS = "the stub tools and hooks are shell scripts, which Windows cannot start"
SCRIPT = ROOT / "bin" / "ctx-guard"
NO_PYTHON_STUB = ROOT / "bin" / "ctx-guard-no-python"
DEFAULT_STUBS = ("osascript", "launchctl", "pgrep", "pkill", "open")
HOOK_SUBCOMMANDS = (
    ("status", "ctx-status"),
    ("health", "health-dashboard"),
    ("calibrate", "calibrate-thresholds"),
    ("base", "context-base"),
    ("config", "claude-ctx-guard-config"),
)
LOGGING_STUB = """#!/bin/sh
printf '%s' "{name}" >> "$STUB_LOG"
for arg in "$@"; do printf ' [%s]' "$arg" >> "$STUB_LOG"; done
printf '\\n' >> "$STUB_LOG"
{body}
"""
PYTHON_SERVER = """import sys
print("server.py", sys.argv[1:])
sys.stdout.flush()
"""


def free_port():
    with socket.socket() as probe:
        probe.bind(("127.0.0.1", 0))
        return probe.getsockname()[1]


class Layout:
    """One side's temp root: app/ (the checkout), home/, stubs/ (the PATH) and the stub log."""

    def __init__(self, root):
        self.root = root
        self.app = root / "app"
        self.home = root / "home"
        self.stubs = root / "stubs"
        self.log = root / "stub.log"
        self.brew = root / "brew"
        for folder in (self.app / "bin", self.home, self.stubs):
            folder.mkdir(parents=True)
        shutil.copy2(SCRIPT, self.app / "bin" / "ctx-guard")
        self.log.write_text("")
        self.stub("browser")
        self.stub("browser-fail", "exit 1")

    def stub(self, name, body="exit 0", mode=0o755):
        path = self.stubs / name
        path.write_text(LOGGING_STUB.format(name=name, body=body))
        path.chmod(mode)
        return path

    def script(self, path, text, mode=0o755):
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text)
        path.chmod(mode)
        return path

    def hook(self, folder, name, body="exit 0"):
        return self.script(folder / name, LOGGING_STUB.format(name=name, body=body))

    def app_hooks(self):
        return self.app / "hooks"

    def home_hooks(self):
        return self.home / ".claude" / "scripts" / "hooks"

    def home_bin(self):
        return self.home / ".claude" / "scripts" / "bin"

    def brew_libexec(self):
        return self.brew / "opt" / "claude-ctx-guard" / "libexec"

    def with_brew(self, body=None):
        self.stub("brew", body or f"echo '  {self.brew}  '")

    def record_python(self, text):
        state = self.home / ".claude" / "context-guard"
        state.mkdir(parents=True, exist_ok=True)
        (state / "python").write_text(text)

    def launch_agents(self):
        return self.home / "Library" / "LaunchAgents"


def default_setup(layout):
    for name in DEFAULT_STUBS:
        layout.stub(name)


def env_for(layout, extra):
    env = {
        "HOME": str(layout.home),
        "PATH": str(layout.stubs),
        "STUB_LOG": str(layout.log),
        "BROWSER": "browser",
        "LANG": "en_US.UTF-8",
        **windows_env(layout.home),
        **utf8_python_env(),
    }
    env.update(extra or {})
    return env


def python_command(layout, args):
    return [sys.executable, str(layout.app / "bin" / "ctx-guard"), *args], None


def rust_command(layout, args):
    return [str(layout.app / "bin" / "ctx-guard"), *args], str(binary_path(BINARY))


def side_env(kind, layout, extra):
    env = env_for(layout, extra)
    if kind == "rust":
        env["CTX_GUARD_CLI_PYTHON"] = sys.executable
    return env


def wait_for_log(layout, needle, seconds=3.0):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline and needle not in layout.log.read_text():
        time.sleep(0.05)


def snapshot(folder):
    if not folder.exists():
        return None
    return {p.name: p.read_bytes() for p in sorted(folder.iterdir()) if p.is_file()}


def normalize(text, root):
    for spelling in sorted({os.path.realpath(root), str(root)}, key=len, reverse=True):
        text = text.replace(spelling, "<ROOT>")
    return text


def reaches_the_real_dashboard(args):
    """A dashboard run with no --port probes the real port 8765, where a real dashboard may run."""
    return args[:1] in ([], ["dashboard"]) and "--port" not in args[1:-1]


class Run:
    """One case: args, a setup callable, extra env, stdin text and a log line to wait for."""

    def __init__(self, args, setup=default_setup, env=None, wait_log=None, timeout=40, stdin=None):
        if reaches_the_real_dashboard(args):
            raise ValueError(f"{args} would reach the real dashboard on port 8765")
        self.args = args
        self.stdin = stdin
        self.setup = setup
        self.env = env
        self.wait_log = wait_log
        self.timeout = timeout

    def side(self, kind):
        root = Path(tempfile.mkdtemp(prefix=f"cli-{kind}-"))
        try:
            return self.outcome(kind, Layout(root), root)
        finally:
            shutil.rmtree(root, ignore_errors=True)

    def outcome(self, kind, layout, root):
        self.setup(layout)
        argv, executable = (rust_command if kind == "rust" else python_command)(layout, self.args)
        result = subprocess.run(
            argv,
            executable=executable,
            env=side_env(kind, layout, self.env),
            cwd=str(layout.root),
            capture_output=True,
            encoding="utf-8",
            **self.input_args(),
            timeout=self.timeout,
        )
        if self.wait_log:
            wait_for_log(layout, self.wait_log)
        return self.collect(result, layout, root)

    def input_args(self):
        if self.stdin is None:
            return {"stdin": subprocess.DEVNULL}
        return {"input": self.stdin}

    def collect(self, result, layout, root):
        return {
            "rc": result.returncode,
            "stdout": normalize(result.stdout, root),
            "stderr": normalize(last_line_if_crashed(result.stderr), root),
            "log": normalize(layout.log.read_text(), root),
            "agents": snapshot(layout.launch_agents()),
        }


def last_line_if_crashed(stderr):
    if "Traceback (most recent call last):" in stderr:
        head, _, tail = stderr.partition("Traceback (most recent call last):")
        return head + tail.rstrip("\n").rsplit("\n", 1)[-1]
    return stderr


class ParityCase(unittest.TestCase):
    def same(self, run):
        python = self.comparable(run.side("python"))
        rust = self.comparable(run.side("rust"))
        self.assertEqual(rust, python)
        return python

    def comparable(self, side):
        return side


def without_delayed_browser(log):
    lines = log.splitlines(keepends=True)
    return "".join(line for line in lines if not line.startswith("browser ["))


class FakeDashboard:
    """A local HTTP server answering /api/stats with a set status and body."""

    def __init__(self, status=200, body=b'{"log_entries": [], "hooks": {}}'):
        self.status = status
        self.body = body
        self.port = free_port()
        self.server = http.server.ThreadingHTTPServer(("127.0.0.1", self.port), self.handler())
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)

    def handler(self):
        outer = self

        class Handler(http.server.BaseHTTPRequestHandler):
            def do_GET(self):
                self.send_response(outer.status)
                self.send_header("Content-Length", str(len(outer.body)))
                self.end_headers()
                self.wfile.write(outer.body)

            def log_message(self, *args):
                pass

        return Handler

    def __enter__(self):
        self.thread.start()
        return self

    def __exit__(self, *exc):
        self.server.shutdown()
        self.server.server_close()


def dashboard_at(layout, folder, text=PYTHON_SERVER):
    layout.script(folder / "index.html", "<html></html>\n", mode=0o644)
    layout.script(folder / "server.py", text, mode=0o644)


def with_app_server(layout, text=PYTHON_SERVER):
    dashboard_at(layout, layout.app / "dashboard", text)


def compose(*steps):
    def setup(layout):
        for step in steps:
            step(layout)

    return setup


@skip_without(BINARY)
class TestHelpAndDispatch(ParityCase):
    def test_help(self):
        for args in (["help"], ["help", "extra"]):
            with self.subTest(args=args):
                self.same(Run(args))

    def test_unknown_subcommand(self):
        for args in (["nope"], [""], ["--help"], ["HELP"]):
            with self.subTest(args=args):
                result = self.same(Run(args))
                self.assertEqual(result["rc"], 1)


@skip_without(BINARY)
@skip_on_windows(SHELL_STUBS)
class TestHookSubcommands(ParityCase):
    def test_hook_found_on_path(self):
        for subcommand, hook in HOOK_SUBCOMMANDS:
            with self.subTest(subcommand=subcommand):

                def setup(layout, hook=hook):
                    default_setup(layout)
                    layout.stub(hook, 'echo "out $*"; echo "err" >&2; exit 4')

                result = self.same(Run([subcommand, "--json", "a b"], setup))
                self.assertEqual(result["rc"], 4)

    def test_hook_found_under_brew(self):
        def setup(layout):
            default_setup(layout)
            layout.with_brew()
            layout.hook(layout.brew_libexec() / "hooks", "ctx-status", "echo brew")

        self.same(Run(["status", "--verbose"], setup))

    def test_hook_found_under_home(self):
        for brew in (None, "exit 3", "echo nowhere"):
            with self.subTest(brew=brew):

                def setup(layout, brew=brew):
                    default_setup(layout)
                    if brew:
                        layout.stub("brew", brew)
                    layout.hook(layout.home_hooks(), "context-base", "echo home; exit 0")

                self.same(Run(["base", "--days", "3"], setup))

    def test_hook_without_execute_bit_is_not_found(self):
        def setup(layout):
            default_setup(layout)
            layout.hook(layout.home_hooks(), "ctx-status").chmod(0o644)

        result = self.same(Run(["status"], setup))
        self.assertEqual(result["rc"], 1)

    def test_hook_not_found(self):
        for subcommand, _ in HOOK_SUBCOMMANDS:
            with self.subTest(subcommand=subcommand):
                self.same(Run([subcommand]))

    def test_hook_exit_codes_pass_through(self):
        for body in ("exit 0", "exit 1", "exit 2", "exit 255", "kill -TERM $$", "kill -KILL $$"):
            with self.subTest(body=body):

                def setup(layout, body=body):
                    default_setup(layout)
                    layout.hook(layout.home_hooks(), "health-dashboard", body)

                self.same(Run(["health"], setup))

    def test_hook_reads_the_callers_stdin(self):
        def setup(layout):
            default_setup(layout)
            layout.hook(layout.home_hooks(), "claude-ctx-guard-config", "/bin/cat; echo done")

        result = self.same(Run(["config", "show"], setup, stdin="line one\nline two\n"))
        self.assertTrue(result["stdout"].startswith("line one\nline two\ndone"), result)

    def test_status_sends_the_request_and_prints_the_message(self):
        body = (
            'case "$(/bin/cat)" in *--verbose*) echo \'{"systemMessage": "verbose view"}\';; '
            '*) echo \'{"systemMessage": "plain view"}\';; esac'
        )

        def setup(layout):
            default_setup(layout)
            layout.hook(layout.home_hooks(), "ctx-status", body)

        cases = ((["status"], "plain view\n"), (["status", "--verbose"], "verbose view\n"))
        for args, expected in cases:
            with self.subTest(args=args):
                result = self.same(Run(args, setup, stdin="typed by the user\n"))
                self.assertEqual((result["rc"], result["stdout"]), (0, expected))

    def test_status_prints_other_output_as_it_is(self):
        for printed in ('{"other": 1}', "[1]", "not json", '{"systemMessage": 5}'):
            with self.subTest(printed=printed):

                def setup(layout, printed=printed):
                    default_setup(layout)
                    body = f"/bin/cat > /dev/null; echo '{printed}'"
                    layout.hook(layout.home_hooks(), "ctx-status", body)

                result = self.same(Run(["status"], setup))
                self.assertEqual(result["stdout"], printed + "\n")

    def test_status_killed_by_a_signal_exits_128_plus_the_signal(self):
        def setup(layout):
            default_setup(layout)
            body = "/bin/cat > /dev/null; echo partial; kill -9 $$"
            layout.hook(layout.home_hooks(), "ctx-status", body)

        result = self.same(Run(["status"], setup))
        self.assertEqual((result["rc"], result["stdout"]), (137, "partial\n"))

    def test_status_with_no_output_prints_nothing(self):
        def setup(layout):
            default_setup(layout)
            layout.hook(layout.home_hooks(), "ctx-status", "/bin/cat > /dev/null")

        result = self.same(Run(["status"], setup))
        self.assertEqual((result["rc"], result["stdout"]), (0, ""))

    def test_hook_without_a_shebang_cannot_be_executed(self):
        for body in (b"echo hi\n", b""):
            with self.subTest(body=body):

                def setup(layout, body=body):
                    default_setup(layout)
                    layout.home_hooks().mkdir(parents=True)
                    hook = layout.home_hooks() / "ctx-status"
                    hook.write_bytes(body)
                    hook.chmod(0o755)

                result = self.same(Run(["status"], setup))
                self.assertIn("OSError: [Errno 8] Exec format error", result["stderr"])
                self.assertEqual(result["rc"], 1)

    def test_ctrl_c_during_a_hook_exits_130(self):
        python = self.interrupted("python")
        rust = self.interrupted("rust")
        self.assertEqual(rust, python)
        self.assertEqual(python["rc"], 130)

    def interrupted(self, kind):
        root = Path(tempfile.mkdtemp(prefix=f"cli-int-{kind}-"))
        try:
            layout = Layout(root)
            default_setup(layout)
            layout.hook(layout.home_hooks(), "ctx-status", "echo started; /bin/sleep 20")
            return self.interrupt_side(kind, layout, root)
        finally:
            shutil.rmtree(root, ignore_errors=True)

    def interrupt_side(self, kind, layout, root):
        argv, executable = (rust_command if kind == "rust" else python_command)(layout, ["status"])
        process = subprocess.Popen(
            argv,
            executable=executable,
            env=side_env(kind, layout, None),
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            stdin=subprocess.DEVNULL,
            encoding="utf-8",
        )
        wait_for_log(layout, "ctx-status", seconds=10)
        time.sleep(0.3)
        process.send_signal(signal.SIGINT)
        stdout, stderr = process.communicate(timeout=20)
        return {"rc": process.returncode, "stdout": stdout, "stderr": normalize(stderr, root)}


@skip_without(BINARY)
@skip_on_windows(SHELL_STUBS)
class TestCompact(ParityCase):
    def test_compact_sends_the_text(self):
        for body in ("exit 0", "echo said; echo bad >&2; exit 1"):
            with self.subTest(body=body):

                def setup(layout, body=body):
                    default_setup(layout)
                    layout.stub("osascript", body)

                self.same(Run(["compact", "ignored"], setup))

    def test_compact_without_osascript(self):
        def setup(layout):
            layout.stub("launchctl")

        result = self.same(Run(["compact"], setup))
        self.assertEqual(result["rc"], 1)

    def test_compact_when_osascript_cannot_run(self):
        def setup(layout):
            layout.stub("osascript", mode=0o644)

        self.same(Run(["compact"], setup))

    def test_compact_when_osascript_has_no_shebang(self):
        def setup(layout):
            layout.script(layout.stubs / "osascript", 'echo ran >> "$STUB_LOG"\n')

        result = self.same(Run(["compact"], setup))
        self.assertIn("Exec format error", result["stdout"])
        self.assertEqual(result["log"], "")

    def test_compact_times_out(self):
        def setup(layout):
            layout.stub("osascript", "exec /bin/sleep 8")

        self.same(Run(["compact"], setup))


IDLE_COMPACT_STUB = """import os, sys
print("args", sys.argv[1:])
print(os.environ.get("REPLY", ""))
sys.stderr.write("hook stderr\\n")
sys.exit(int(os.environ.get("REPLY_EXIT", "0")))
"""


@skip_without(BINARY)
@skip_on_windows(SHELL_STUBS)
class TestCompactSession(ParityCase):
    def test_reply_and_exit_code(self):
        for reply, code in (("  Sent /compact  ", "0"), ("Busy", "3"), ("", "0"), ("", "2")):
            with self.subTest(reply=reply, code=code):

                def setup(layout):
                    default_setup(layout)
                    layout.script(layout.app_hooks() / "idle-compact", IDLE_COMPACT_STUB, 0o644)

                env = {"REPLY": reply, "REPLY_EXIT": code}
                self.same(Run(["compact-session", "abc-123", "more"], setup, env=env))

    def test_without_a_session_id(self):
        def setup(layout):
            default_setup(layout)
            layout.script(layout.home_hooks() / "idle-compact", IDLE_COMPACT_STUB, 0o644)

        self.same(Run(["compact-session"], setup, env={"REPLY": "x"}))

    def test_hook_under_brew_and_recorded_python(self):
        for recorded in (f"  {sys.executable}\n", "/nowhere/python3\n", "\n"):
            with self.subTest(recorded=recorded):

                def setup(layout, recorded=recorded):
                    default_setup(layout)
                    layout.with_brew()
                    layout.script(
                        layout.brew_libexec() / "hooks" / "idle-compact", IDLE_COMPACT_STUB
                    )
                    layout.record_python(recorded)

                self.same(Run(["compact-session", "s1"], setup, env={"REPLY": "ok"}))

    def test_hook_missing(self):
        result = self.same(Run(["compact-session", "s1"]))
        self.assertEqual(result["rc"], 1)


@skip_without(BINARY)
@skip_on_windows(SHELL_STUBS)
class TestDashboard(ParityCase):
    """The browser opens 1.5 s in; with a server that exits at once, its line depends on load."""

    def comparable(self, side):
        return {**side, "log": without_delayed_browser(side["log"])}

    def test_an_unknown_word_prints_usage_and_exits_2(self):
        for word in ("bogus", "STOP", "start-now"):
            with self.subTest(word=word):
                args = ["dashboard", word, "--port", str(free_port())]
                self.same(Run(args, compose(default_setup, with_app_server)))

    def test_bad_port(self):
        for port in ("abc", "1.5", "", "0x10", "1__2"):
            with self.subTest(port=port):
                self.same(
                    Run(["dashboard", "--port", port], compose(default_setup, with_app_server))
                )

    def test_server_not_found(self):
        for brew in (None, "exit 1"):
            with self.subTest(brew=brew):

                def setup(layout, brew=brew):
                    default_setup(layout)
                    if brew:
                        layout.stub("brew", brew)

                self.same(Run(["dashboard", "--port", str(free_port())], setup))

    def test_python_server_runs(self):
        for port in (str(free_port()), f" {free_port()} ", "-1", "99999999999999999999", "4_5"):
            with self.subTest(port=port):
                self.same(
                    Run(["dashboard", "--port", port], compose(default_setup, with_app_server))
                )

    def test_last_port_wins_and_odd_flags_are_skipped(self):
        args = ["dashboard", "--verbose", "--port", "1", "--port", str(free_port()), "--port"]
        self.same(Run(args, compose(default_setup, with_app_server)))

    def test_server_found_in_other_places(self):
        def brew_server(layout):
            layout.with_brew()
            dashboard_at(layout, layout.brew_libexec() / "dashboard")

        def home_server(layout):
            dashboard_at(layout, layout.home / ".claude/scripts/dashboard")

        def beside_server(layout):
            dashboard_at(layout, layout.app / "bin" / "dashboard")

        for place in (brew_server, home_server, beside_server):
            with self.subTest(place=place.__name__):
                self.same(
                    Run(["dashboard", "--port", str(free_port())], compose(default_setup, place))
                )

    def test_compiled_server(self):
        for body in ("exit 0", "echo compiled; exit 3", "kill -TERM $$"):
            with self.subTest(body=body):

                def setup(layout, body=body):
                    default_setup(layout)
                    with_app_server(layout)
                    layout.hook(layout.home_bin(), "ctx-guard-dashboard", body)

                self.same(Run(["dashboard", "--port", str(free_port())], setup))

    def test_compiled_server_switched_off(self):
        def setup(layout):
            default_setup(layout)
            with_app_server(layout)
            layout.hook(layout.home_bin(), "ctx-guard-dashboard", "exit 0")

        env = {"CTX_GUARD_COMPILED": "off"}
        self.same(Run(["dashboard", "--port", str(free_port())], setup, env=env))

    def test_server_exit_code_passes_through(self):
        server = "import sys\nprint('bye')\nsys.exit(5)\n"
        setup = compose(default_setup, lambda layout: with_app_server(layout, server))
        result = self.same(Run(["dashboard", "--port", str(free_port())], setup))
        self.assertEqual(result["rc"], 5)

    def test_another_service_on_the_port(self):
        bodies = ((200, b'{"hooks": {}}'), (200, b"not json"), (200, b'["log_entries", "hooks"]'))
        for status, body in bodies + ((500, b'{"log_entries": 1, "hooks": 1}'),):
            with self.subTest(status=status, body=body), FakeDashboard(status, body) as fake:
                setup = compose(default_setup, with_app_server)
                self.same(Run(["dashboard", "--port", str(fake.port)], setup))

    def test_no_dashboard_case_reaches_port_8765(self):
        for args in ([], ["dashboard"], ["dashboard", "--port"], ["dashboard", "x", "--port"]):
            with self.subTest(args=args), self.assertRaises(ValueError):
                Run(args)


@skip_without(BINARY)
@skip_on_windows(SHELL_STUBS)
class TestDashboardBrowser(ParityCase):
    def test_browser_opens_once_the_server_is_up(self):
        server = "import time\nprint('up', flush=True)\ntime.sleep(4)\n"
        setup = compose(default_setup, lambda layout: with_app_server(layout, server))
        result = self.same(Run(["dashboard", "--port", str(free_port())], setup))
        self.assertIn("browser [http://localhost:", result["log"])

    def test_already_running(self):
        for browsers in ("browser", "browser-fail:browser"):
            with self.subTest(browsers=browsers), FakeDashboard() as fake:
                setup = compose(default_setup, with_app_server)
                env = {"BROWSER": browsers}
                result = self.same(Run(["dashboard", "--port", str(fake.port)], setup, env=env))
                self.assertIn("already running", result["stdout"])
                self.assertTrue(result["log"].endswith(f"browser [http://localhost:{fake.port}]\n"))


PLIST = "<plist>tray</plist>\n"


def with_app_plist(layout):
    layout.script(layout.app / "desktop" / "com.ctxguard.tray.plist", PLIST, 0o644)


def with_agents_folder(layout):
    layout.launch_agents().mkdir(parents=True)


@skip_without(BINARY)
@unittest.skipUnless(sys.platform == "darwin", "the tray commands run only on macOS")
class TestTray(ParityCase):
    def test_status_without_pgrep_stops_before_the_dashboard_probe(self):
        def no_pgrep(layout):
            layout.stub("launchctl")

        for args in (["tray", "status"], ["tray"]):
            with self.subTest(args=args):
                result = self.same(Run(args, no_pgrep))
                self.assertEqual(result["rc"], 1)
                self.assertEqual(result["log"], "")

    def test_start(self):
        for pgrep in ("echo 1", "exit 1"):
            with self.subTest(pgrep=pgrep):

                def setup(layout, pgrep=pgrep):
                    default_setup(layout)
                    layout.stub("pgrep", pgrep)

                self.same(Run(["tray", "start"], setup, wait_log="open"))

    def test_start_without_tools(self):
        def setup(layout):
            layout.stub("launchctl")

        self.same(Run(["tray", "start"], setup))

    def test_stop(self):
        for pkill in ("exit 0", "exit 1"):
            with self.subTest(pkill=pkill):

                def setup(layout, pkill=pkill):
                    default_setup(layout)
                    layout.stub("pkill", pkill)

                self.same(Run(["tray", "stop"], setup))

    def test_stop_kills_only_the_apps_of_this_home(self):
        def setup(layout):
            default_setup(layout)
            state = layout.home / ".claude" / "context-guard"
            state.mkdir(parents=True)
            (state / "installed-tray.sha256").write_text("abc123  /opt/My.Apps/CtxGuard.app\n")

        result = self.same(Run(["tray", "stop"], setup))
        self.assertIn("pkill [-f] [^(/opt/My\\.Apps/CtxGuard\\.app|", result["log"])
        self.assertIn("|/Applications/CtxGuard\\.app)/Contents/MacOS/", result["log"])
        self.assertNotIn("[-x]", result["log"])

    def test_uninstall_kills_only_the_apps_of_this_home(self):
        result = self.same(Run(["tray", "uninstall"]))
        self.assertIn("pkill [-f] [^(<ROOT>/home/Applications/CtxGuard\\.app|", result["log"])

    def test_stop_without_pkill(self):
        self.same(Run(["tray", "stop"], lambda layout: layout.stub("pgrep")))

    def test_install(self):
        bootstraps = ("exit 0", "echo out-msg; exit 5", "echo err-msg >&2; exit 5", "exit 5")
        for launchctl in bootstraps:
            with self.subTest(launchctl=launchctl):

                def setup(layout, launchctl=launchctl):
                    default_setup(layout)
                    with_app_plist(layout)
                    with_agents_folder(layout)
                    layout.stub("launchctl", launchctl)

                result = self.same(Run(["tray", "install"], setup))
                self.assertEqual(result["agents"], {"com.ctxguard.tray.plist": PLIST.encode()})

    def test_install_finds_the_plist_elsewhere(self):
        def home_plist(layout):
            layout.script(
                layout.home / ".claude/scripts/desktop/com.ctxguard.tray.plist", PLIST, 0o644
            )

        def brew_plist(layout):
            layout.with_brew()
            layout.script(
                layout.brew_libexec() / "desktop" / "com.ctxguard.tray.plist", PLIST, 0o644
            )

        for place in (home_plist, brew_plist):
            with self.subTest(place=place.__name__):
                self.same(
                    Run(["tray", "install"], compose(default_setup, place, with_agents_folder))
                )

    def test_install_without_launchctl(self):
        setup = compose(with_app_plist, with_agents_folder)
        self.same(Run(["tray", "install"], setup))

    def test_install_without_a_plist(self):
        result = self.same(Run(["tray", "install"], compose(default_setup, with_agents_folder)))
        self.assertEqual(result["rc"], 1)

    def test_install_without_the_agents_folder(self):
        result = self.same(Run(["tray", "install"], compose(default_setup, with_app_plist)))
        self.assertEqual(result["rc"], 1)

    def test_install_keeps_the_plist_times(self):
        root = Path(tempfile.mkdtemp(prefix="cli-times-"))
        try:
            layout = Layout(root)
            compose(default_setup, with_app_plist, with_agents_folder)(layout)
            source = layout.app / "desktop" / "com.ctxguard.tray.plist"
            os.utime(source, ns=(1_600_000_000_123_456_789, 1_600_000_000_987_654_321))
            argv, executable = rust_command(layout, ["tray", "install"])
            env = side_env("rust", layout, None)
            subprocess.run(argv, executable=executable, env=env, check=True, capture_output=True)
            copied = layout.launch_agents() / "com.ctxguard.tray.plist"
            self.assertEqual(copied.stat().st_mtime_ns, source.stat().st_mtime_ns)
            self.assertEqual(copied.stat().st_mode & 0o777, 0o644)
        finally:
            shutil.rmtree(root, ignore_errors=True)

    def test_uninstall(self):
        def installed(layout):
            with_agents_folder(layout)
            (layout.launch_agents() / "com.ctxguard.tray.plist").write_text(PLIST)

        for setup in (compose(default_setup, installed), default_setup, installed):
            with self.subTest(setup=setup):
                self.same(Run(["tray", "uninstall"], setup))

    def test_unknown_action(self):
        result = self.same(Run(["tray", "restart"]))
        self.assertEqual(result["rc"], 1)


HANDOVER_STUB = """#!/bin/sh
printf '%s\\n' "$0" "$@" "python=${CTX_GUARD_CLI_PYTHON:-}"
exit 7
"""


@skip_on_windows(SHELL_STUBS)
class TestHandOver(unittest.TestCase):
    """bin/ctx-guard and the no-Python stub run the compiled CLI from ~/.claude/scripts/bin."""

    def setUp(self):
        self.root = Path(tempfile.mkdtemp(prefix="cli-handover-"))
        self.layout = Layout(self.root)
        default_setup(self.layout)
        self.cli = self.layout.script(self.layout.home_bin() / BINARY, HANDOVER_STUB)
        self.layout.script(self.layout.app / "VERSION", "v9.9.9\n", 0o644)
        self.stamp("v9.9.9\n")

    def stamp(self, text):
        state = self.layout.home / ".claude" / "context-guard"
        state.mkdir(parents=True, exist_ok=True)
        (state / "rust-binaries.release").write_text(text)

    def tearDown(self):
        shutil.rmtree(self.root, ignore_errors=True)

    def run_script(self, command, extra=None):
        env = env_for(self.layout, extra)
        return subprocess.run(command, env=env, capture_output=True, encoding="utf-8", timeout=30)

    def python_script(self):
        return [sys.executable, str(self.layout.app / "bin" / "ctx-guard")]

    def test_python_script_hands_over(self):
        result = self.run_script([*self.python_script(), "status", "a b"])
        self.assertEqual(
            result.stdout.splitlines(), [str(self.cli), "status", "a b", f"python={sys.executable}"]
        )
        self.assertEqual(result.returncode, 7)

    @skip_without(BINARY)
    def test_the_compiled_cli_looks_beside_the_script_and_uses_its_python(self):
        shutil.copy2(binary_path(BINARY), self.cli)
        self.layout.script(self.layout.app_hooks() / "idle-compact", IDLE_COMPACT_STUB, 0o644)
        result = self.run_script(
            [*self.python_script(), "compact-session", "s9"], {"REPLY": "sent"}
        )
        self.assertEqual(
            (result.returncode, result.stdout), (0, "args ['--compact-session', 's9']\nsent\n")
        )

    def test_binaries_from_another_release_keep_python(self):
        for stamp in ("v9.9.8\n", "", None):
            with self.subTest(stamp=stamp):
                state = self.layout.home / ".claude" / "context-guard" / "rust-binaries.release"
                state.unlink(missing_ok=True)
                if stamp is not None:
                    self.stamp(stamp)
                result = self.run_script([*self.python_script(), "help"])
                self.assertIn("Unified CLI", result.stdout)

    def test_a_script_without_a_version_keeps_python(self):
        (self.layout.app / "VERSION").unlink()
        result = self.run_script([*self.python_script(), "help"])
        self.assertIn("Unified CLI", result.stdout)

    def test_homebrew_version_in_libexec_counts(self):
        (self.layout.app / "VERSION").unlink()
        self.layout.script(self.layout.app / "libexec" / "VERSION", "v9.9.9\n", 0o644)
        result = self.run_script([*self.python_script(), "help"])
        self.assertEqual(result.returncode, 7)

    def test_switched_off_keeps_python(self):
        result = self.run_script([*self.python_script(), "help"], {"CTX_GUARD_COMPILED": "off"})
        self.assertEqual(result.returncode, 0)
        self.assertIn("Unified CLI", result.stdout)

    def test_a_binary_that_cannot_run_keeps_python(self):
        self.cli.chmod(0o644)
        result = self.run_script([*self.python_script(), "help"])
        self.assertIn("Unified CLI", result.stdout)

    def test_a_binary_with_a_bad_format_keeps_python(self):
        self.cli.write_bytes(b"\x00\x01not a program")
        result = self.run_script([*self.python_script(), "help"])
        self.assertIn("Unified CLI", result.stdout)

    def run_no_python_stub(self, *args, extra=None):
        stub = self.root / "ctx-guard"
        shutil.copy2(NO_PYTHON_STUB, stub)
        env = {**env_for(self.layout, extra), "PATH": "/usr/bin:/bin"}
        return subprocess.run(
            ["/bin/sh", str(stub), *args], env=env, capture_output=True, encoding="utf-8"
        )

    def test_no_python_stub_hands_over(self):
        result = self.run_no_python_stub("health", "--json")
        self.assertEqual(result.stdout.splitlines(), [str(self.cli), "health", "--json", "python="])
        self.assertEqual(result.returncode, 7)

    def test_no_python_stub_without_the_cli_says_it_needs_python(self):
        self.cli.unlink()
        result = self.run_no_python_stub("status")
        self.assertEqual(result.returncode, 1)
        self.assertIn("needs Python 3", result.stderr)

    def test_no_python_stub_switched_off(self):
        result = self.run_no_python_stub("status", extra={"CTX_GUARD_COMPILED": "off"})
        self.assertEqual(result.returncode, 1)
        self.assertIn("needs Python 3", result.stderr)


@skip_without(BINARY)
@skip_on_windows(SHELL_STUBS)
class TestCompiledToolsFirst(unittest.TestCase):
    """Only the Rust CLI runs a subcommand's compiled tool from ~/.claude/scripts/bin first."""

    def setUp(self):
        self.root = Path(tempfile.mkdtemp(prefix="cli-compiled-"))
        self.layout = Layout(self.root)
        default_setup(self.layout)
        self.layout.hook(self.layout.home_hooks(), "ctx-status", "echo python-hook; exit 2")

    def tearDown(self):
        shutil.rmtree(self.root, ignore_errors=True)

    def rust(self, *args, extra=None):
        argv, executable = rust_command(self.layout, list(args))
        env = side_env("rust", self.layout, extra)
        return subprocess.run(
            argv, executable=executable, env=env, capture_output=True, encoding="utf-8", timeout=30
        )

    def compiled(self, body):
        return self.layout.hook(self.layout.home_bin(), "ctx-status", body)

    def test_compiled_tool_runs_first(self):
        self.compiled("/bin/cat > /dev/null; echo compiled; exit 3")
        result = self.rust("status", "--verbose")
        self.assertEqual((result.returncode, result.stdout), (3, "compiled\n"))

    def test_a_compiled_tool_that_cannot_start_falls_back(self):
        for body in ("exit 126", "exit 127"):
            with self.subTest(body=body):
                self.compiled(body)
                result = self.rust("status")
                self.assertEqual((result.returncode, result.stdout), (2, "python-hook\n"))

    def test_a_compiled_tool_with_a_bad_format_falls_back(self):
        self.compiled("exit 0").write_bytes(b"\x00\x01not a program")
        result = self.rust("status")
        self.assertEqual((result.returncode, result.stdout), (2, "python-hook\n"))

    def test_the_fallback_script_cannot_hand_back_to_the_binary(self):
        self.compiled("echo compiled; exit 127")
        self.layout.hook(self.layout.home_hooks(), "ctx-status", 'echo "off=$CTX_GUARD_COMPILED"')
        result = self.rust("status")
        self.assertEqual(result.stdout, "off=off\n")

    def test_a_hook_without_a_compiled_twin_keeps_the_callers_switch(self):
        self.layout.hook(
            self.layout.home_hooks(), "ctx-status", 'echo "off=${CTX_GUARD_COMPILED-unset}"'
        )
        result = self.rust("status")
        self.assertEqual(result.stdout, "off=unset\n")

    def test_switched_off_runs_the_hook(self):
        self.compiled("echo compiled; exit 0")
        result = self.rust("status", extra={"CTX_GUARD_COMPILED": "off"})
        self.assertEqual((result.returncode, result.stdout), (2, "python-hook\n"))

    def test_a_compiled_tool_on_path_is_not_run_twice(self):
        self.compiled("echo compiled; exit 127")
        result = self.rust(
            "status", extra={"PATH": f"{self.layout.home_bin()}:{self.layout.stubs}"}
        )
        self.assertEqual((result.returncode, result.stdout), (2, "python-hook\n"))

    def compiled_idle_compact(self, body):
        return self.layout.hook(self.layout.home_bin(), "idle-compact", body)

    def test_compact_session_runs_the_compiled_idle_compact_first(self):
        self.layout.script(self.layout.home_hooks() / "idle-compact", IDLE_COMPACT_STUB, 0o644)
        self.compiled_idle_compact('echo "compiled $*"; exit 0')
        result = self.rust("compact-session", "s7")
        self.assertEqual((result.returncode, result.stdout), (0, "compiled --compact-session s7\n"))

    def test_compact_session_keeps_the_script_when_switched_off(self):
        self.layout.script(self.layout.home_hooks() / "idle-compact", IDLE_COMPACT_STUB, 0o644)
        self.compiled_idle_compact("echo compiled; exit 0")
        extra = {"CTX_GUARD_COMPILED": "off", "REPLY": "py"}
        result = self.rust("compact-session", "s7", extra=extra)
        self.assertEqual(result.stdout, "args ['--compact-session', 's7']\npy\n")

    def test_compact_session_uses_the_compiled_binary_without_the_script(self):
        self.compiled_idle_compact("echo Busy; exit 1")
        result = self.rust("compact-session", "s7")
        self.assertEqual((result.returncode, result.stdout), (1, "Busy\n"))

    def test_a_python_hook_without_python_says_so(self):
        hook = self.layout.home_hooks() / "ctx-status"
        hook.write_text("#!/usr/bin/env python3\nprint('hi')\n")
        result = self.rust("status")
        self.assertEqual(result.returncode, 1)
        self.assertIn("needs Python 3, and python3 was not found", result.stderr)

    def test_compact_session_without_python_says_so(self):
        self.layout.script(self.layout.app_hooks() / "idle-compact", IDLE_COMPACT_STUB, 0o644)
        env = env_for(self.layout, None)
        argv, executable = rust_command(self.layout, ["compact-session", "s1"])
        result = subprocess.run(
            argv, executable=executable, env=env, capture_output=True, encoding="utf-8"
        )
        self.assertEqual(result.returncode, 1)
        self.assertIn("compact-session needs Python 3", result.stderr)


if __name__ == "__main__":
    unittest.main()
