# Development

Testing, versioning, releasing and the layout of the repo.

## Testing

```bash
cd /path/to/claude-ctx-guard
python3 -m unittest discover -s tests -v
```

For a quick local check, run the fast set. It skips the slow modules (`test_rust_parity_*`, `test_rust_crash`, `test_rust_binary_install`) and says which ones it skipped:

```bash
scripts/run-tests.py
```

To run every module, one process each and four at a time, use `--all`. It fails if any module fails and prints the output of each failing module. Build the Rust hooks first (`cargo build --release`) so the parity tests run against fresh binaries. CI still runs the full suite.

```bash
scripts/run-tests.py --all
```

The suite runs with a temp `HOME`. `tests/test_budgets.py` covers bash-budget, output-budget, the Bash wrapper modes and the trim self-check, learned compact points, the settings merge (two PostToolUse hooks, unparseable settings left alone), and the transcript-reading fixes in ctxwarn and idle-compact. `tests/test_context_base.py` covers the context-base report on fake transcripts. `tests/test_entry_points.py` starts every hook and report as its own process with a JSON payload on stdin, the way Claude Code does, and fails on any error line in the log.

## Versioning

Every push to `master` is released as `MAJOR.MMM.P` (for example `0.601.0`), worked out from the squash-merge title:

| Title starts with | Next version |
|---|---|
| `feat!:`, `fix!:` or a `BREAKING CHANGE:` footer | next major, `1.000.0` |
| `feat:`, `build:`, `refactor:` | next middle number, last digit back to 0 (`0.601.0` → `0.602.0`) |
| `fix:`, `perf:`, or no prefix | last digit +1 (`0.601.0` → `0.601.1`) |
| only `docs:`, `ci:`, `test:`, `chore:`, `style:` | no release |

The last digit stops at 9. A small fix on `0.601.9` becomes `0.602.0`. Anything bigger than a small fix should be titled `feat:`. The release workflow only runs for `master`.

### Releasing

Releases come from `.github/workflows/auto-release.yml`: it runs on every push to `master`, tags the version, builds the release assets and updates the Homebrew tap. To re-run it by hand:

```bash
gh workflow run auto-release.yml --ref master
```

`release.sh` is a manual fallback for when the workflow cannot run. It only tags and updates the tap (no prebuilt assets), so it refuses to start without `--manual`:

```bash
./release.sh --manual 0.3.0 "Description of changes"
```

Before it changes anything it checks that the checkout is on `master`, has no uncommitted changes, matches `origin/master`, and that the tag does not exist on `origin` yet. If the tap push fails after the tag was pushed, it prints the formula URL and hash to finish by hand, and how to delete the tag.

## Files

```
hooks/
├── idle-compact          # Auto-compact on idle
├── context-guard         # PreToolUse output capping
├── context-guard-filter  # Streaming Bash output filter
├── ctxwarn               # User-facing context warnings
├── ctx-status            # /ctx-status command: context size, version, health
├── recall                # UserPromptSubmit excerpts from before a compact (compiled twin: bin/recall)
├── bash-budget           # PostToolUse Bash output capping
├── output-budget         # PostToolUse MCP result capping
├── session-snapshot      # Stop: per-session token snapshot (compiled twin: bin/session-snapshot)
└── context-base          # Report: what fills the context at start and after a compact
bin/
├── shrink                # Image shrink/crop (sips), used by context-guard
└── claude-roomy          # One run with a bigger compact window
tests/
├── test_hooks.py
├── test_budgets.py
├── test_context_base.py
└── ...
```

### `claude-roomy`

Starts one Claude Code run with a bigger `CLAUDE_CODE_AUTO_COMPACT_WINDOW` (default 400000) through `--settings`, without touching `settings.json`. Useful to finish one long task without a compact. `claude-roomy` alone opens the resume picker; `claude-roomy 600000 -r <id>` resumes one session with a 600K window.
