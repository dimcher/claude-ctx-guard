# Copilot instructions for context-guard

Smart auto-compaction hooks for Claude Code that keep context windows small
without harming active sessions. They cap big tool output before it enters
context, warn when the window is filling up, and compact when idle and safe.

## Layout

- `hooks/` — the hooks Claude Code runs (context-guard, bash-budget,
  output-budget, ctxwarn, idle-compact, recall, session-snapshot, ctx-status,
  context-base). Each is a standalone script reading a JSON payload on stdin.
- `rust/` — Rust workspace (`Cargo.toml` at the root, edition 2021, MSRV 1.89)
  with the compiled twins of the hooks plus `ctx-guard-common` shared code.
  `desktop/src-tauri` is excluded from the workspace.
- `bin/` — helper scripts (image shrink, `claude-roomy`).
- `scripts/` — install/update helpers and `scripts/run-tests.py`.
- `tests/` — Python `unittest` suite; runs with a temp `HOME`.
- `dashboard/` — npm app (dependabot-managed).
- `docs/` — per-feature docs; `docs/development.md` is the source of truth for
  testing, versioning and releasing.

## Build and test

```bash
cargo build --release          # build the Rust hooks first
scripts/run-tests.py           # fast Python test set
scripts/run-tests.py --all      # every module, one process each
cargo test --release --quiet   # Rust tests (CI also runs --workspace)
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
```

CI (`.github/workflows/test.yml`) runs the above plus cross-platform builds
(Linux musl, Windows MSVC) and the auto-release workflow on pushes to
`master`. Do not skip the fast test set after touching a hook.

## Conventions

- Hooks must never crash the session: read stdin defensively, fail open
  (pass the payload through unchanged) on bad input, and log to the
  context-guard log instead of printing errors to stdout.
- Keep hook behavior identical between the `hooks/` script and its Rust
  twin in `rust/` — `tests/test_rust_parity_*` checks this. Change both.
- Python: stdlib only in `hooks/` and `tests/`; no third-party imports.
- Rust: workspace lints via `clippy.toml`; keep `cargo fmt` clean.
- Versioning is derived from the squash-merge title on `master`
  (`feat:` bumps the middle number, `fix:` the last digit, `feat!:` major;
  `docs:`/`ci:`/`test:`/`chore:`/`style:` release nothing). See
  `docs/development.md#versioning`. Never push directly to `main`/`master`
  or merge PRs — work on a feature branch and open a PR.

## When editing

- Prefer the smallest change that fixes the behavior; match the surrounding
  style (plain, terse comments, no new abstractions for one-off code).
- If a change alters a budget, threshold, or log event, update the matching
  `docs/*.md` page and the corresponding test in the same change.
- Do not commit generated artifacts (`target/`, `__pycache__/`,
  `dashboard/node_modules/` are gitignored).
