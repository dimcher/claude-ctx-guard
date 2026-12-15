# context-guard-filter (Rust) — the streaming output filter

**Role:** the hot-path component that sits between every Bash command Claude runs and your context window. Runs on **every single Bash tool call**, so its speed matters more than anything else in the system.

## Why Rust

The Python filter works fine, but Python interpreter startup costs ~30ms per call. Multiply by dozens of tool calls per session and the guard itself becomes overhead. The Rust build does the same work in ~2ms with no interpreter. `context-guard` picks the compiled binary automatically when it exists at `~/.claude/scripts/bin/context-guard-filter`, and silently falls back to the Python script when it doesn't — the two are behavior-identical.

## How it works

The filter is *streaming*: it never buffers the whole command output in memory.

1. **Live head** — the first 3000 bytes (`HEAD`) are written straight through to Claude as the command runs, so you see progress in real time.
2. **Under budget** — if the total output never exceeds 8000 bytes (`BUDGET`), everything is printed and the spill file is deleted. The command was harmless; nothing is thrown away.
3. **Over budget** — the middle is diverted:
   - the **last 2000 bytes** (`TAIL`) are kept — endings usually carry the result or the error summary;
   - up to **20 error-looking lines** from the hidden middle are rescued (matched by the alert regex: `error`, `fail`, `exception`, `traceback`, `fatal`, `denied`, `panic`, `not found`, `warning` — case-insensitive, ASCII word boundaries). Only the first 300 bytes of a line are shown and only those are checked, so a rescued line always shows its alert word, and the result does not depend on how the output arrived in reads;
   - everything else goes to a **spill file** on disk;
   - a short note is appended telling Claude the total size, and pointing at the spill file so it can `grep` or partially read the part it actually needs.
4. **Done marker** — a marker file is written last so the surrounding shell wrapper knows when the final print has happened before exiting.

## Constants

| Constant | Value | Meaning |
|---|---|---|
| `BUDGET` | 8000 | max bytes allowed into context |
| `HEAD` | 3000 | live-streamed prefix |
| `TAIL` | 2000 | always-kept suffix |
| `MAX_HITS` | 20 | rescued error lines from the middle |
| `HIT_LINE_BYTES` | 300 | cap per rescued line |

## Build & install

```bash
cd rust/context-guard-filter && cargo build --release
mkdir -p ~/.claude/scripts/bin
cp target/release/context-guard-filter ~/.claude/scripts/bin/
```

`install.sh` does all of this automatically when `cargo` is available. Build profile: `opt-level = 3`, LTO, stripped — the binary is ~1.5 MB.

## Dependencies

One crate: `regex` (bytes API) for the alert matcher, compiled on first use so calls that stay under budget skip it. Everything else is stdlib.

## Source layout

- `Capped` struct — the streaming state machine (head passing, pending buffer, tail ring, hit collection)
- `feed()` — consume a chunk
- `keep_tail()` / `scan_middle()` — overflow path: trim to tail, scan the dropped middle for alerts
- `main()` — arg handling, spill-file lifecycle, final print
