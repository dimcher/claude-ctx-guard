# context-guard — the PreToolUse bouncer

**Role:** a PreToolUse hook (`matcher: Bash|Read`, or `Read` when settings.json sets `CONTEXT_GUARD_BASH_WRAP=off`, since it then has nothing to do on Bash) that inspects every tool call *before* it runs and rewrites it so its output can't flood the context window. It is the entry point for the whole filtering pipeline.

## What it intercepts

| Tool | Action |
|---|---|
| **Bash** | only when the wrapper is on: `CONTEXT_GUARD_BASH_WRAP=auto` (default) turns it on for Claude Code versions where [bash-budget](budgets.md)'s trim after the call is not known to work, `on` always, `off` never. Wraps the command in a shell harness that pipes all output (stdout+stderr) through `context-guard-filter` — first 3KB live, overflow capped at 8KB with the middle spilled to disk |
| **Read** | text files over ~60KB are capped at 500 lines in the main thread, with a suggestion to use `offset`/`limit`, Grep, or a subagent for the rest |
| **Image reads** | files over 250KB are shrunk before Claude sees them |

## The Bash wrapper mechanics

For a guarded Bash command the hook emits a shell snippet that:

1. redirects stdout+stderr into a process substitution running the filter (Rust binary if present at `~/.claude/scripts/bin/context-guard-filter`, else `python3 -I` on the Python script);
2. writes a **done marker** file when the filter finishes;
3. a `trap ... EXIT` waiter polls for the marker (at most `WAIT_SECONDS`, 5 by the clock) so the tool result includes the filter's final capped print;
4. cleans up the marker afterwards.

A background process (`server &`) can keep the stream open, so the filter never finishes. After the wait the shell prints what the filter still holds back, up to the size it measured, and names the spill file where later output goes. The side that creates the `.claim` file prints the rest, so it is not shown twice.

The command runs inside `{ ...; }` in the current shell, not in a pipeline, so `cd`, `export` and the exit status carry over to the next call exactly as without the wrapper (a test runs the wrapped command in bash to prove it). The only visible difference is that stderr is merged into stdout.

## Skips (what it deliberately doesn't touch)

Certain commands bypass the guard (see `bash_should_skip`) — e.g. commands whose output the harness itself consumes — so the guard never breaks tool plumbing. Bash calls from subagents (the payload has `agent_id`) are never wrapped, even with `CONTEXT_GUARD_BASH_WRAP=on`: auto mode can refuse a call whose input a hook changed, and a subagent then reports that the hook rewrote its commands.

## Housekeeping

- `prune_spill()` — old spill files are cleaned so `~/.claude/context-guard/spill` doesn't grow forever.
- Every decision is appended to `~/.claude/context-guard/log.jsonl` (`log_event`) for the measured savings described in [how-it-works.md](how-it-works.md#what-it-saves-you-measured-not-guessed). Every hook writes through the shared `ctx_guard_log` module, which cuts the file to its newest lines once it passes 1 MB.
- `TRANSCRIPT_TAIL` / `TOP_RESULTS` — the hook can read the session transcript tail to describe the biggest context consumers when it blocks or caps something.

## Config

Thresholds come from the shared resolution chain in `ctx_guard_config.py`: env var → `config.json` → calibrated thresholds → defaults. See [ctx_guard_config.md](ctx_guard_config.md).

## After a compact

At SessionStart with `source: compact`, context-guard names the biggest tool results from before the compact, and records where an automatic compact fired (`compactMetadata.preTokens`) in `~/.claude/context-guard/compact-points.json`, per `CLAUDE_CODE_AUTO_COMPACT_WINDOW` value. idle-compact reads it to learn Claude Code's own compact point.
