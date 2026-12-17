# Changelog

All notable changes to claude-ctx-guard are documented here.

## [Unreleased]

### Features
- bash-budget: each error-looking line from the hidden middle now comes with up to 2 non-blank lines after it (10 at most in all, 200 characters each), so more of a Lean `type mismatch`, a rustc `--> file:line` or a traceback's `File` line is kept (a long Lean message can still lose its last lines). A blank line or the next error line ends them, and the first errors use up the 10. The Python hook and the Rust port behave the same. The fallback `context-guard-filter` still lists the error lines only.
- recall: a compiled twin of the hook (`recall`, Rust with bundled SQLite) matches the Python hook's output, `recall.db`, state files and log rows, so installs without Python and Windows installs get recall and you can switch between the two without reindexing. It is keyword-only: with `recall_vectors` on it keeps the vector rows, ignores them and logs one `recall_vectors_unavailable` row with the reason `compiled hook`.
- recall: opt-in meaning search (needs `HOOK_TIME_BUDGET_MS` of at least 1600, and `set recall_vectors 1` says so in both tools; one model load per prompt that searches, and only when 0.8 s of the time budget is left; at least one batch is embedded after a load). `recall_vectors` (`RECALL_VECTORS`, default 0) and `recall_vector_model` (`RECALL_VECTOR_MODEL`, default `minishlab/potion-base-8M`) store a float32 vector per chunk in a separate table and fuse the cosine ranking with the keyword ranking by reciprocal rank fusion. A meaning-only hit needs a cosine of 0.4, and prompts with no usable keyword inject nothing. It needs `pip install model2vec` (not a dependency of the package) and the model in the local cache (`claude-ctx-guard-config recall vectors fetch`, Python only). The hook never downloads a model; when it is missing it logs `recall_vectors_unavailable` once and stays keyword-only. A model change drops the vectors and they are made again within the time budget. Set, show and reset work in the Python and compiled config tools.
- recall eval: `scripts/recall-eval.py` now runs a made-up two-session set of 62 labelled questions in seven categories, reports hits, wrong excerpts per injection and false injections per category, takes `--transcript` (repeatable or a folder), `--questions`, `--mode keyword|vector|hybrid` and `--json`, and has a `label` command that writes candidate chunks for your own labelled set outside the repository.
- recall: redaction no longer touches code that only mentions a secret word (key names are split into words, and a bare value is skipped only when all of it is code), and it now also replaces `SECRET_KEY`, `secretKey`, `password_hash`, `--password x` flags, `Authorization: Basic` and `scheme://user:password@host` passwords, and Python redacts 2 MB in about 0.15 s. Secrets are replaced with `[redacted]` before text is stored (AWS key ids, GitHub, Slack, OpenAI and Anthropic keys, JWTs, private key blocks, bearer headers, and `password`/`secret`/`token`/`api_key` pairs). The patterns are in the new `ctx_guard_redact.py`. An index made before this is dropped on first open and sessions are scanned again; the file is then rewritten and the WAL truncated so no old text stays in free pages, and every connection runs with `secure_delete`. Text is folded (NFKC, hidden characters removed) before redaction, token edges count only ASCII letters, digits and underscore, an unclosed private key block is replaced to the end of the text, and a quoted `password: "two words"` value goes whole. Python and Rust give the same stored text. `recall_index` log rows carry a `redactions` count.
- recall: new `recall_tokenizer` setting (`unicode61` default, or `trigram` so Chinese, Japanese and Hindi match). Changing it rebuilds the index and keeps its text. Without trigram support in SQLite the hook keeps `unicode61` and logs once.
- recall: new `recall_scope` setting (`session` default, or `project` to also search the project's other sessions). Excerpts from another session say `session=` and the first 8 characters of its id.
- `claude-ctx-guard-config recall search "<query>" [--all] [--limit N]` searches the index from the shell, and `recall report [--days N]` shows index runs, chunks, redactions, injections, misses, errors, hit rate and tokens injected. The compiled config tool has both, with the same text and exit codes; only `recall vectors fetch` stays Python. The compiled config tool knows the two new keys. `recall search` cleans source, origin and session labels like the hook does, `recall report` skips a log row whose event is not text, and `set recall_vectors 1` prints a note when the compiled (keyword-only) recall hook is the one wired.
- recall: the hook ships off (`recall_enabled` defaults to 0 in the Python and Rust config). Turn it on with `claude-ctx-guard-config set recall_enabled 1` or `RECALL_ENABLED=1`. New `claude-ctx-guard-config recall purge` deletes the index and its saved state, `install.sh --uninstall` says where the kept index is, `recall_inject` log rows list each excerpt's chunk id and matched-term count (no text), a Python without FTS5 is logged once as `recall_unavailable`, `scripts/recall-eval.py` scores the lookup offline, and docs/recall.md has a Trust and Privacy section.
- `ctx-guard-cli`: a Rust build of the `ctx-guard` command with the same subcommands, text and exit codes. Each subcommand runs its compiled tool from `~/.claude/scripts/bin` first and the Python script after. `bin/ctx-guard` and the no-Python stub hand over to it when it is installed. `bin/ctx-guard` does so only when `~/.claude/context-guard/rust-binaries.release`, which install.sh and update.sh write, names its own release, so a Homebrew copy never runs binaries left by an older manual install. `CTX_GUARD_COMPILED=off` keeps the Python command.
- `claude-ctx-guard-config`: a Rust build of the config tool (show, set, reset, preset, wizard) that writes the same `config.json`. The Python script hands over to it under the same release check.
- `ctx-guard-dashboard`: a Rust build of `dashboard/server.py` that answers every route with the same status, headers and bytes, binds only to 127.0.0.1 and keeps the same Host and Origin checks. `ctx-guard dashboard`, the tray app and the no-Python `ctx-guard` stub start it from `~/.claude/scripts/bin` when it is there; `CTX_GUARD_COMPILED=off` or a missing binary falls back to `server.py`.
- `install.sh` and `update.sh` work without Python on macOS and Linux. With no usable `python3` and no `CTX_GUARD_PYTHON`, they install every compiled hook (prebuilt or `cargo`), or stop with "install Python 3 or Rust". Hooks are wired to the binary alone (`[ "${CTX_GUARD_COMPILED:-}" != off ] && [ -x BIN ] && exec BIN; exit 0`), which both `ctx_guard_settings.py` and `ctx-guard-settings` write for an empty Python and recognise as ours. `config.json` is written without Python, the install check runs the compiled start-up checks in place of the Python ones, the release download is checked in shell (`scripts/prebuilt.sh`), and `ctx-guard` is a stub that says it needs Python 3. Uninstall now edits `settings.json` before it removes the binaries. With Python, nothing changes. Windows still needs Python.
- `ctx-guard-settings`: a Rust build of `hooks/ctx_guard_settings.py` that writes the same `settings.json` bytes, backups, warnings and exit codes. `install.sh`, `update.sh` and the uninstaller run it from `~/.claude/scripts/bin` when it is there and `CTX_GUARD_COMPILED` is not `off`, and fall back to the Python script when it is missing or cannot start (status 126 or 127). The written hook commands are unchanged.
- macOS: `install.sh` installs the CtxGuard menu bar app. Each release now carries a universal, ad hoc signed `ctx-guard-tray-macos.zip`, attested like the prebuilt hooks; the installer verifies it, or builds the app with `cargo tauri` when the release has none. It installs to `/Applications` (else `~/Applications`), starts it at login with a LaunchAgent that points at the real path, logs to `~/Library/Logs/ctx-guard-tray.log`, and records a checksum so upgrade and uninstall touch only the app it installed. `--no-tray` skips it.
- Tray app: the icon stays in the menu bar instead of hiding when no session is active; the tooltip shows the state. Hiding is opt-in with `~/.claude/context-guard/tray-hide-when-idle`. Its health check finds `ctx-guard` in `~/.claude/scripts/bin` when launchd gives it a bare PATH.
- tests: `scripts/run-tests.py` runs the fast local set and names the modules it skips. `scripts/run-tests.py --all` runs every module in parallel, one process each. CI is unchanged.
- health-dashboard: an Idle-Compact Sends section (and `idle_compact_sends` in `--json`). It counts how each idle-compact worker ended over the window (sent, compact-confirmed, compact-missed, compact-unconfirmed, screen-not-safe split by failed check with the top busy matches, session-gone, paused, would-send, worker errors, other), the confirm rate, and the median and longest time from sent to confirmed. When nothing was sent but the screen check refused, it says so and names the biggest reason.
- idle-compact shadow mode: `IDLE_COMPACT=shadow` runs the decision, the queue, the idle wait and the screen check as usual, but does not type `/compact`. The worker logs `would-send` and records an outcome with `compacted` false and decision `would-send`. `IDLE_COMPACT=off` works as before.
- idle-compact checks that each sent `/compact` really happened. After `sent`, the worker watches the transcript for a compact boundary for up to `IDLE_COMPACT_CONFIRM_SECONDS` (default 300) and logs `compact-confirmed` or `compact-missed`. If the session has left its terminal by then, it logs `compact-unconfirmed` and counts no miss. The worker outcome is now written after that check. Three misses in a row pause idle-compact for 24 hours: it logs `paused` once, then `paused-after-misses` on each idle prompt that would compact, and starts no worker. A confirmed compact resets the miss count, and so do the end of the pause and a miss more than 24 hours after the last one. A worker that was already waiting checks the pause again just before typing. Shadow runs use their own `shadow` status, so they do not count as compacts or lengthen the wait. calibrate-thresholds ignores outcomes with decision `would-send`, `compact-missed` or `paused-after-misses`. The Python hook and the Rust port behave the same.
- idle-compact: a worker that fails (transcript read, osascript, state lock or a bad argument) now closes its pending session outcome with `compacted: false` and decision `worker-error`, and still logs the error. If the error comes after `/compact` was typed, the outcome is `compacted: true` with decision `worker-error-after-send` and no miss is counted. calibrate-thresholds ignores `worker-error`, `worker-error-after-send` and `compact-unconfirmed` like `compact-missed`. The Python hook and the Rust port behave the same.
- idle-compact now runs as a compiled Rust binary when one is installed, like the other hooks. `CTX_GUARD_COMPILED=off` still switches back to Python.
- `ctx-guard base` (context-base) now runs as a compiled Rust binary when one is installed. It prints the same text and JSON and exits the same way as the Python script, which stays as the fallback. `CTX_GUARD_COMPILED=off` still switches back to Python.
- ctx-status now runs as a compiled Rust binary when one is installed, so `/ctx-status` no longer needs Python. It prints the same text as the Python hook, which stays as the fallback. `CTX_GUARD_COMPILED=off` still switches back to Python.
- `/ctx-status` shows the installed release instead of "unknown". install.sh, update.sh and the Homebrew formula now write `~/.claude/scripts/VERSION`, which `/ctx-status` reads first. A VERSION file someone else put there is left alone, and uninstall removes only the one it wrote.
- Dashboard: the Context Token Timeline draws one line per session on a real time axis, with gaps where there were no readings. Each line carries its own compactions, read from the session transcript with the exact before and after tokens: a filled dot for ctx-guard, a ring for Claude's auto-compact, a diamond for a manual `/compact`. The latest one on each line is labeled, the rest show on hover, and each line ends with its name and current tokens. Colors stay with a session while the page is open, and the chart updates in place every 5 seconds.

- `log.jsonl` and `session-outcomes.jsonl` are cut to their newest lines (about 0.5 MB) when they pass 1 MB, in the Python and the compiled hooks alike. Every hook now writes its log lines through one shared module (`ctx_guard_log.py`, and `ctx-guard-common` in Rust).

### Security
- `curl ... install.sh | bash` now runs the `install.sh` of the release it clones, not the copy from `main`, so the installer and the files it installs always come from the same version. Prompts read from the terminal under `curl | bash`.
- Prebuilt compiled hooks are installed only after `gh attestation verify` passes. Without a signed-in `gh` the installer skips the download, builds with cargo when it can and otherwise keeps the Python hooks, and prints one line saying why. `CTX_GUARD_ALLOW_UNVERIFIED=1` opts in to unverified binaries.
- `install.sh` and `update.sh` clone the latest `vX.Y.Z` release tag instead of the default branch. `CTX_GUARD_REF` picks another ref; the default branch is used only when the repo has no release tag.
- Actions in `test.yml` and `nightly.yml` are pinned to commit SHAs. The release workflow runs only for `main` and finds an existing draft release before creating one.
- The Homebrew `post_install` replaces a hook in `~/.claude/scripts/hooks` only when it links into a claude-ctx-guard `libexec`, matches `installed-hooks.sha256` or is identical to the shipped hook. Anything else is left with a warning.

### Release
- The macOS build jobs run on `macos-latest`; the `macos-14` label was no longer accepted, so every macOS build was cancelled at once and releases went out without macOS hooks.
- The publish job still publishes when a build fails or is cancelled, but the run now fails and names each missing asset. Before, a cancelled build passed in silence.
- `docs:` and `ci:` commits no longer cut a release (only `test:`, `chore:` and `style:` were skipped before; `ci:` made a minor release, `docs:` a patch).
- `release.sh` stops on any error, downloads the tarball twice and checks the hash before it changes the tap formula, uses temporary folders it removes, pushes the tap branch by name and no longer needs BSD `sed`.

### Removed
- The "smart score" and MLX feature: the `mlx-signal-collector` hook, `SMART_COMPACT`, `install.sh --with-mlx` and `--smart-observe`, the score fields in logs and session outcomes, and the score parts of health-dashboard. It only watched and never changed a compact decision. `install.sh --uninstall` still removes an old collector, its launchd agent and `SMART_COMPACT` lines from earlier installs, and `update.sh` removes the old collector file. Running `install.sh` or `update.sh` again, or `brew upgrade`, also unloads and deletes the old launchd agent and collector, and deletes the stale `signals/mlx.json` and `signals/idle_compact.json`.
- ctxwarn's cache-drop and slow-response warnings. They read a signal file that only the smart score wrote, so they could not fire. The growth, size and compaction warnings stay. `CTXWARN_SMART_THRESHOLD` is gone.

### Fixes
- Tray and dashboard: a Claude session that was closed stayed listed as working or idle for up to 4 hours, with "Over ceiling · compact pending" and a Compact button that answered "This session is not open in a terminal". That included the last session you closed and one that crashed and left its file in `~/.claude/sessions`. A closed session now shows as Closed without a Compact button for 10 minutes after its last reading, then is dropped, and is never counted as open. A session is now closed unless a file names it and `ps` has not proven that file's process gone (no such pid, or one started at another time); this no longer needs another live session. A `ps` that cannot tell about one file keeps that session open, and with no `ps` at all (Windows) or an unreadable file nothing is called closed.
- Tray and dashboard: a session whose file says `idle` shows as idle at once instead of "working" for 30 minutes, `shell` counts as working, and an open session is no longer dropped after 4 hours.
- Tray: the Compact button shows only on an idle session over its threshold or ceiling (and while a compact it started is running), not on working, closed or under-threshold cards, where it could only be refused.
- Tray: an idle session over the ceiling says "Over ceiling · idle" in place of "compact pending", since the panel cannot tell whether a compact is queued.
- idle-compact: Compact on a session that was continued under a new ID now finds the terminal of the session that lists it in `formerNames`.
- bash-budget and output-budget (Python, Windows): the spill file is written as-is. Before, text mode turned each `\r\n` in the output into `\r\r\n` and each `\n` into `\r\n`, so the Python spill differed from the Rust one.
- idle-compact: with `IDLE_COMPACT_DEBUG` set, `ceiling-floor-applied` is now logged once per idle prompt instead of twice, and the Rust port logs it too (it never did). Its `floor_value` is the ceiling used. The ceiling itself does not change.
- idle-compact: an `IDLE_COMPACT_MIN_GAIN` above 80000 is no longer cut to 80000 once the session has a base. Scaling for large bases still stops at 80000 or the configured value, whichever is higher. The Python hook and the Rust port behave the same.
- idle-compact (Rust): the 90%-of-ceiling bypass now compares as a float like the Python hook, so a ceiling that does not divide evenly (such as 150001) no longer skips the gain check one token early. The gain rules live in a pure `rules.rs` with proptest property tests.
- Panel: the iTerm2 tab lookup now asks the iTerm2 app that owns the session's terminal (found by walking up the parent processes), so a second iTerm2 copy with no windows no longer causes "Could not find this session's iTerm2 tab". If the chain is broken it uses the only running iTerm2, or asks each running one (read-only) which has the terminal, and only then falls back to the app named `iTerm2`.
- Panel: a session ID that a live Claude process lists in `formerNames` of its `~/.claude/sessions` file (a conversation continued under a new ID) is no longer listed, and idle-compact no longer queues a compact for it. The dashboard server and its Rust twin read the folder at most every 5 seconds and ignore a missing folder or bad file. Ended IDs are kept for 24 hours in `ended-sessions.json` in the context-guard folder, so they stay hidden after the process exits. Every `ps` call now times out after 5 seconds and tolerates bad output.
- Panel: a session whose live `~/.claude/sessions` file says `busy` shows as active however old its last log point is.
- Releases: when one build is missing (such as the macOS tray app), the release still gets every archive that was built, with its provenance. Before, one missing file meant nothing was uploaded.
- Tray and dashboard: a session that just compacted showed its token count from before the compaction ("152k · Over ceiling · compact pending") until its next reply, and looked idle while it worked. The server now ends the session's line on the logged post-compaction count, and the zero-token readings a session writes right after a compaction count as activity. The tray app needs no rebuild.
- `install.sh`: the summary no longer shows a tick for a hook it left alone because the file is your own. That hook is listed as "your own copy, left as is".
- `update.sh` stops the running dashboard server when it updated `server.py`, so the new code takes effect. The tray starts the new copy within two minutes; without the tray, run `ctx-guard dashboard`. It matches only `~/.claude/scripts/dashboard/server.py --port`.
- Tray panel: each session card has its own Compact button. It types `/compact` into that session's iTerm2 tab, only when its prompt is empty, and says why when it does not. New `ctx-guard compact-session ID` does the same from the shell.
- Tray app: clicking the menu bar icon opens the panel again. Each click used to open it on press and close it on release. The panel now opens under the icon on the screen that holds it, takes clicks (it used to let them pass through), and closes on a click elsewhere, Esc or a second click. Right click shows Open Dashboard and Quit. The panel gets its data through the app instead of a cross-origin fetch the dashboard refused. It shows each live session's tokens against the threshold and ceiling, its last compaction and who did it, today's compaction count, and whether the server is up. Health check output shows in the panel instead of an alert that never appeared. The app no longer shows a Dock icon.
- Dashboard: the Threshold and Ceiling lines show the values set now (env var, else `config.json`), so a preset you pick shows at once. Before, they showed the values logged with the last hook decision until the next one ran. With no value set they still show the logged ones.
- Dashboard: compactions show as circles on their own session's line, at the token count where they started, labeled before → after (`?` when no later reading shows the drop). The old triangles were capped at the Ceiling line and not tied to any line. `/api/timeline` has a new `compaction_markers` list.
- CI: when `dashboard/dist` does not match `src/`, the run uploads the bundle it built as the `dashboard-dist` artifact.
- Dashboard: regret records (a later quality check on a compaction, also marked `compacted`) no longer count as compactions or draw a Compaction marker.
- `ctx-guard dashboard` works after `install.sh`, `update.sh` and Homebrew installs. The dashboard files (`server.py`, `index.html`, `dist/`) are now installed to `~/.claude/scripts/dashboard/` (Homebrew: `libexec/dashboard`) and removed on uninstall; before, the command only worked from a git checkout. It runs the server with the Python the installer recorded, and `install.sh` adds `~/.claude/scripts/bin` to PATH in the zsh or bash rc file when it is not there yet (backed up first, removed on uninstall, skipped with `--no-path`). A bash user on macOS with only `~/.profile` or `~/.bash_login` gets the line there, so no new `~/.bash_profile` hides it. A read-only rc file or a missing dashboard file only warns; the install still finishes. Installed dashboard files are tracked by checksum in `~/.claude/context-guard/installed-dashboard.sha256`, so an edited file is never overwritten or removed. rc backups get a unique name, so two backups in the same second no longer overwrite each other. CI now fails when `dashboard/dist` does not match `src/`.
- context-guard: under bash 5 every wrapped Bash command waited 5 s for the output filter, because bash kept the filter pipe open. The wrapper now closes it before waiting.
- settings.json merge: a symlinked file stays a symlink, non-ASCII text is no longer turned into `\uXXXX`, hook entries keep their position in each event, unusable `hooks` values print a warning, and backups get unique names and are pruned to the newest five. `install.sh`, `update.sh` and the formula no longer make their own backups.
- A compiled hook that cannot start (wrong architecture, blocked by Gatekeeper, missing library) now falls back to the Python hook. A binary that runs keeps its exit status.
- `update.sh` also refreshes `bin/ctx-guard`.
- `install.sh`: shellcheck warnings fixed, and the tray `rm -rf` lines refuse an empty variable.
- Tests: the idle-compact screen check is tested against one shared file of screen samples (`tests/fixtures/idle-compact-screens.json`) that both the Python and the Rust tests read.
- context-guard no longer wraps Bash calls made by subagents. A rewritten command can be refused in auto mode (no verdict, the agent is told to retry it), and a subagent in a git worktree then reported that the shell hook rewrote its commands and went off track. The Python hook and the Rust port behave the same.
- Tests now run the wrapped Bash command in bash and check that `cd`, exported variables and the exit status carry over.
- idle-compact: a pending session outcome whose worker died (killed by a signal, a Rust panic, or the hook dying after the decision record was written but before the worker started) is now closed on the next idle prompt with `compacted: false` and decision `worker-lost`, once it is older than the longest possible wait plus the confirm window plus 10 minutes. `calibrate-thresholds` ignores `worker-lost` like `worker-error`. The close is best effort and harmless if a slow worker still writes its own outcome later. When the idle period is already claimed, the hook now writes an `already-handled` outcome (`compacted: false`, ignored by `calibrate-thresholds`) so its pending record cannot take another worker's answer. Python and Rust behave the same.
- idle-compact treats the grey hint on a fresh empty prompt, like `Try "how does <filepath> work?"`, as an empty prompt. Before, the screen check read it as typed text and refused with `prompt-not-empty`. Text typed after it still counts. The Python hook and the Rust port behave the same.
- The install smoke test finds `perl` (or `timeout`) on your own PATH instead of the clean one, so it no longer throws away every binary on systems without `/usr/bin/perl`. With neither, the binary runs without a time limit.
- Tests now cover the `sha256sum` fallback used when `shasum` is missing.
- idle-compact: the `← N agents` pill in Claude Code's footer no longer counts as background work. It counts other sessions on the machine, so it blocked every compact with `background-work` whenever another session was open. Real work next to it, such as `2 shells`, still blocks. The session's own subagents still block too, even with no shell: the `↓ to manage` hint and the `◯ name` rows of the agent list count as background work.
- Compiled hooks: a crash no longer exits 101 with a Rust panic message on stderr. It is logged as a `crash_error` line with `result: "error"`, so health-dashboard's `hook_failing` sees it, and the hook exits 0 with no output. If the output filter crashes partway through a command, it keeps reading so the command is not killed, saves the rest to the spill file, writes its done marker, and prints a note that points at the spill file.
- Compiled context-guard now reads `run_in_background`, `agent_id`, `limit`, `offset` and `pages` with Python's idea of true and false. Before, `run_in_background: 1` still got wrapped, `agent_id: ""` was taken as a subagent, and `limit: 0` turned the read cap off. It also guards Bash and Read when `hook_event_name` is missing, as the Python hook does, and reads a payload with a lone surrogate escape instead of skipping it.
- bash-budget, output-budget and context-guard (Python): a lone surrogate escape such as `\ud800` in the payload reads as U+FFFD, as it does in the compiled hooks. Before, the Python hook failed to write the spill file and let the whole output through.
- idle-compact: the worker no longer types `/compact` when the Claude Code process it was started for has quit or left its terminal while it waited. A new session or a shell at an empty prompt in the same tab used to look safe. It logs `session-gone` instead.
- ctxwarn: a transcript line whose `message` or `usage` is not an object, or whose token counts are not numbers, now counts as no usage. Before, the Python hook stopped with a traceback on such a line.
- `update.sh` refreshes the compiled hooks when only their sources changed. Before, it only did so when a Python file changed too, so a Rust-only fix never reached an existing install.
- Hook commands in `settings.json` now exit 0 when their script is missing, for example after `brew uninstall`. Before, Python exited 2 on the missing file, and Claude Code reads exit 2 as "block", so every prompt and every Read was stopped. Run `install.sh`, `update.sh` or `brew upgrade` once to rewrite old entries. The Homebrew formula now prints how to take the hooks out before uninstalling, and the README shows the same steps.
- idle-compact: every idle prompt failed with `record_session_outcome() got multiple values for argument 'tokens'` before it could queue a compact or record an outcome, so it never compacted and calibration got no data. The token count is now passed once.

### Features
- Nightly CI: the parity fuzz runs with a new random seed and 500 cases, and opens an issue (or comments on the open one) with the replay command when Python and Rust disagree. `cargo audit` runs in the same workflow and opens its own issue when it finds an advisory. Dependabot checks the Rust crates and the workflow actions weekly.
- CI times each hook as Python and as Rust and puts the table in the run summary. `scripts/bench-hooks.py` runs the same check locally.
- The macOS packaging check runs on a pull request only when the compiled-hook content key changes (`scripts/touches-compiled.sh`), and stops after 30 minutes.
- health-dashboard shows whether each hook runs as Rust or Python and why, the installed binaries' content key, `CTX_GUARD_COMPILED=off` when set, and each hook's error rate.
- CI crashes each compiled hook for real: a test-only build feature (`ctx-guard-common/crash-test`) panics when `CTX_GUARD_FORCE_PANIC` names the hook, and `tests/test_rust_crash.py` checks exit 0, no output, the `crash_error` line, and that the filter keeps all output and writes its marker. Release builds ignore the variable.
- Prebuilt compiled hooks for Linux on x86_64 and arm64. Each release builds static binaries for both, and `install.sh`, `update.sh` and `brew upgrade` on Linux fetch the one for the CPU instead of needing cargo. idle-compact stays macOS-only. When `shasum` is missing, `sha256sum` is used.
- `tests/test_rust_parity_fuzz.py` feeds the Python and Rust hooks the same seeded random payloads, transcripts and output streams and checks they agree. It runs with the parity tests in CI. `CTX_GUARD_FUZZ_SEED` replays a failure and `CTX_GUARD_FUZZ_CASES` runs more cases. `tests/test_rust_parity_context_guard.py` adds the first parity tests for context-guard.
- `tests/test_entry_points.py`: every hook and report is started as its own process with a JSON payload on stdin and a temp HOME, and must exit 0 with no error line in the log. It runs in CI.
- health-dashboard: a `hook_failing` anomaly when 3 or more of a hook's last 10 log lines are errors. A hook that crashes after logging its decision writes a normal line and an error line each run, so a count of errors in a row would miss it.
- `IDLE_COMPACT_AUTO_CALIBRATE=off` stops idle-compact from starting `calibrate-thresholds` by itself. `calibrate-thresholds` now logs each value it changes per project as a `calibrated` event.

### Speed
- install.sh picks the newest Python on the PATH (`python3.14` down to `python3.10`, then `python3`), or `CTX_GUARD_PYTHON`. context-guard took 105 ms on 3.7 and 63 ms on 3.13 on one Mac.
- The four hooks that run on every prompt or tool call start with `-S`.
- With `CONTEXT_GUARD_BASH_WRAP=off` in settings.json, context-guard is wired for `Read` only, so Bash calls start one hook (bash-budget) instead of two.
- context-guard imports `subprocess` and `shlex` only when it shrinks an image or wraps a command.

## [0.601.0] - 2026-12-08

### Changed defaults
- MCP results over 20 KB in the main thread are cut to their first 6 KB and last 2 KB, with the full copy in a spill file (new `output-budget` hook). Old behaviour: `OUTPUT_BUDGET=off`.
- Bash output is trimmed after the call (new `bash-budget` hook) instead of by rewriting the command, on Claude Code 2.1.339 and newer. Older or unknown versions keep the PreToolUse wrapper, and a version where a trim is seen ignored gets it back. Old behaviour everywhere: `CONTEXT_GUARD_BASH_WRAP=on BASH_BUDGET=off`.
- idle-compact: the ceiling stays 20000 below Claude Code's own compact point. The point is learned from this machine's automatic compacts (context-guard records `preTokens` at SessionStart per window setting; the low 10th percentile of the last 20 is used after 3), with the window minus ~32000 as the fallback. The ceiling can only go down. With `CLAUDE_CODE_AUTO_COMPACT_WINDOW` set it applies right away; without it, after 3 automatic compacts. There is no switch to turn it off.

### Features
- `bash-budget` (PostToolUse Bash): over 8000 characters, Claude sees the first ~3000 and last ~2000 (cut at line breaks) plus up to 20 error-looking lines from the hidden middle; the full output goes to a spill file. Output at or over `BASH_MAX_OUTPUT_LENGTH` is left to Claude Code. `BASH_BUDGET=off|log`.
- Trim self-check (`ctx_guard_trim_check.py`): each Bash trim is checked against the next transcript lines and judged per Claude Code version. `CONTEXT_GUARD_BASH_WRAP=auto|on|off` (default `auto`) uses the verdict. health-dashboard shows it and raises `bash_trim_not_honored`.
- `output-budget` (PostToolUse `mcp__.*`): a text result over `OUTPUT_BUDGET_BYTES` (20000) in the main thread keeps `OUTPUT_BUDGET_HEAD` (6000) and `OUTPUT_BUDGET_TAIL` (2000) bytes, so paging cursors survive, and says when the cut result was JSON. Subagents, `OUTPUT_BUDGET_EXEMPT` prefixes and results with image blocks are left alone. `OUTPUT_BUDGET=off|log`.
- `CONTEXT_GUARD=off` also turns off bash-budget and output-budget.
- `bin/claude-roomy`: one run with a bigger compact window, settings.json untouched.
- idle-compact: `IDLE_COMPACT_CACHE_WAIT=on` waits 3000s (no backoff) on sessions that use the 1-hour prompt cache, so a compact lands just before the cache expires. The default, `log`, keeps the 300s wait and logs `cache-wait-candidate` with `would_wait`.
- health-dashboard: an Output Budgets section (trims, bytes kept out, trim verdicts, compact points, cache-wait candidates) and a `budget_hook_error` anomaly.
- `context-base`: a report of what fills the context before any work. Tokens on the first call of each session and after each compact (by trigger), what Claude Code attaches again after a compact by type, the invoked skills attached again most, and the deferred tools per MCP server with the servers listed but not connected. `--days`, `--json`, `--projects`.

### Release versions
- Versions are always `MAJOR.MMM.P`. The last digit is only for small fixes and docs and stops at 9; the next small fix after `.9` moves to the next middle number with `.0`. `docs:` titles now make a release. A feature always moves the middle number. The release after `v0.600.12` is `0.601.0`.

### Fixes
- `bin/shrink` is shipped and installed to `~/.claude/scripts/bin/shrink`. context-guard has always called it to shrink big images, but it was never installed, so image shrinking silently did nothing. It now also validates its arguments and writes to `~/.claude/context-guard/shrink/` when the image's folder is read-only.
- Settings merge: two specs on one event no longer remove each other; a settings.json that exists but does not parse is never overwritten (exit 2, the installer stops); the file is written through a temp file and a rename and keeps its mode; hook paths with spaces are quoted; `--remove` no longer creates a missing file.
- `install.sh` pins the interpreter it really found (`sys._base_executable`) for hooks and the launchd agent instead of `/usr/bin/python3`, which is an install-dialog stub on Macs without the command line tools. One `CORE_HOOKS` list drives install, uninstall, verify and update. `--non-interactive` is accepted.
- `update.sh` now re-wires settings.json after copying hooks, so an upgrade picks up new hook entries.
- ctxwarn: the per-prompt time budget was never applied (`remaining_ms` got the current time as its start), so a huge first scan could run past it. It now counts from the start of the scan.
- ctxwarn: the incremental scan no longer swallows a line Claude Code is still writing, and no longer skips the lines left over when its time budget runs out (the offset only moves past lines it read). The last token count is kept across a prompt with no new usage.
- idle-compact: transcript tails are split on newline bytes only, so a U+2028/U+0085 inside a JSON string no longer breaks a line in two.
- idle-compact: a pending idle claim stores how long its worker can wait and lasts that long, so a second worker cannot start for the same idle period while the first one still waits, and a short wait no longer holds a claim for the longest possible wait.
- README manual setup copies the shared `ctx_guard_*.py` modules and `bin/shrink`. Uninstall removes the shared modules, their caches and ctxwarn's state.
- CI runs `tests/test_budgets.py`.
- idle-compact: the idle wait no longer ends on any transcript write. Claude Code appends bookkeeping lines while the user is away (`system/away_summary` about 3 minutes in, `cost-state`, `turn_duration`, `ai-title`, ...), which aborted almost every wait with `activity-during-wait`. The worker now follows the transcript from a byte offset and stops only on real activity (`user`, `assistant`, `attachment`, `queue-operation`, `progress`, `api-request*`, `system/local_command`, `system/compact_boundary`, unparsed lines, truncation, or a half-written line at the deadline). Ignored line types are logged as `ignored`.
- idle-compact: `/compact` is typed in the same AppleScript call that checks the screen is unchanged since it was judged safe (`screen-changed` otherwise). The tty and screen are passed as `argv`, and the script returns `no-iterm` instead of launching iTerm2.
- Uninstall no longer fails when `ctx_guard_settings.py` is missing (older installs): it falls back to the checkout's copy, or warns and leaves `settings.json` alone.
- idle-compact: the worker now gets its outcome JSON (`sys.argv[2:7]`, no shell quoting), so outcomes are recorded and regret scoring and calibration get real data
- idle-compact: the effective ceiling never sits below the threshold plus 20000, so the cache rule still applies when `IDLE_COMPACT_TOKENS` is above the default ceiling
- idle-compact: skips with `skipped-low-gain` when tokens minus the session base (first usage after the last compact) is below `IDLE_COMPACT_MIN_GAIN` (default 40000)
- idle-compact: turn latencies parse ISO timestamps (including a trailing `Z`), so the smart score gets latency data
- idle-compact: the log now says which screen check failed (`prompt-not-empty`, `dialog`, `background-work`, with at most an 80-character last prompt line) and, when the wait aborts, the last transcript entry type/subtype and seconds after idle
- idle-compact: the `sent` log entry carries `session_id`
- context-guard: `exec` is matched only in command position, so `docker exec` and `kubectl exec` are wrapped again
- context-guard-filter (Python and Rust): the leftover partial line of the hidden middle is scanned for error-looking lines at finish
- health-dashboard: `rapid_recompact` counts only sent compacts, per session
- idle-compact: the low-gain skip is not applied when the transcript tail cut off the session start (base unknown) or when tokens are at or above the ceiling
- context-guard: `exec` is also matched after env assignments such as `FOO=1 exec cmd`
- settings merge leaves odd settings.json shapes untouched and matches our hooks by the script name (basename of the command's last token), so unrelated hooks with `context-guard` in their path are kept
- `install.sh --uninstall` uses the same matching, so unrelated hooks survive uninstall
- tests run with a temp `HOME` and without hook env vars, so they no longer touch the live state directory

### Install & Distribution
- `install.sh` and the Homebrew `post_install` share one settings merge (`hooks/ctx_guard_settings.py`) that also wires SessionStart `compact` for context-guard and sets hook timeouts (PreToolUse 30, SessionStart 15, Notification 15, UserPromptSubmit 15); the merge stays idempotent
- `install.sh` now builds the compiled Rust `context-guard-filter` automatically when `cargo` is available and installs it to `~/.claude/scripts/bin/context-guard-filter`; skipped with a warning otherwise (Python fallback stays active)
- Rust filter source (`rust/context-guard-filter`) merged into the main branch from `perf/rust-filter`

### Calibration Loop (self-tuning thresholds)
- Session outcomes recorded at every idle-compact decision point, carrying decision context (`threshold`, `ceiling`, `threshold_source`, `would_compact`, `cwd`)
- `calibrate-thresholds` runs automatically in the background when 5+ new outcomes accumulate (at most once per day)
- Threshold median computed over non-compacted at-threshold sessions (rightly-skipped), with fallthrough when decision-time threshold is absent
- Ceiling invariant: always ≥ max(threshold × 2, threshold × 1.25), mirroring `cross_validate()`
- Damping: threshold jumps >25% applied at 50% of the delta to prevent oscillation
- `calibrated_thresholds.json` wired into config resolution as a per-project tier: env > config.json > calibrated[cwd] > default, clamped to validation bounds
- `ctxwarn` resolves its threshold through the shared config path so warner and compactor agree

## [v0.2.0] — 2026-12-05

### Install & Distribution
- **Homebrew one-click install**: `brew install dimcher/tap/claude-ctx-guard` now produces a fully working system with no follow-up commands
- Formula filename collision bug fixed (all 7 hooks now install correctly)
- Self-contained `post_install`: merges hook entries into `settings.json` automatically with backup
- Portable Python path detection (`HOMEBREW_PREFIX/bin/python3` vs `/usr/bin/python3`)
- `post_upgrade` reconciles `settings.json` on version changes
- `install.sh` defaults to non-interactive mode; `--interactive` is opt-in
- Redundant `sync.sh` removed; consolidated to single `update.sh`
- Versioned releases with SHA256 checksums; `release.sh` automates tag + formula update

### Smart Scoring & Signals
- Growth rate wired into smart scorer (was computed but unused)
- Per-source signal files (`signals/idle_compact.json`, `signals/ctxwarn.json`, `signals/mlx.json`) eliminate cross-writer lock contention
- Hook execution time budgets with self-monitoring
- MLX signal integration with 5-minute staleness guard
- Session outcome tracking for cross-session learning
- Context relevance decay signal (stale reference detection)
- Pre-compact annotation generation for observability
- Per-project profile learning (`SMART_COMPACT=on`)

### Warnings & Calibration
- Phase 2 adaptive warnings: diagnostic messages for growth, cache degradation, latency trends with per-category cooldowns
- Cross-session threshold calibration script (`calibrate-thresholds`)
- Health dashboard (`health-dashboard`) with timing, score distribution, anomaly detection

### Bug Fixes
- Fixed `content_breakdown()` byte double-counting (stale `sz` variable from previous iteration)
- Added shrink failure logging in `context-guard` (previously silent failures)
- MLX collector lock safety (`os.makedirs` for lock directory)

### Testing & CI
- 44 tests (16 unit + 28 integration) covering all phases
- GitHub Actions CI across Python 3.10–3.13 on macOS
- Integration tests for signal isolation, MLX staleness, adaptive warnings, calibration, health dashboard, session tracking, relevance decay, annotations, profiles

## [v0.1.0] — 2026-12-04

Initial release. Core auto-compaction hooks with fixed-threshold logic, cache ratio guard, context-guard output capping, ctxwarn size warnings, and idle-compact notification-based compaction.
