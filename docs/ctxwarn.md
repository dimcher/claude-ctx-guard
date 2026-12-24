# ctxwarn — the lookout on every prompt

**Role:** a `UserPromptSubmit` hook. Every time you submit a prompt, ctxwarn estimates the current context size and warns you *before* the window fills and Claude Code forces an untimely compaction.

## Design constraint: O(δ), not O(n)

The transcript can be hundreds of thousands of tokens, but prompts arrive constantly — so a full scan per prompt would itself become a cost. ctxwarn keeps per-transcript **scan state** (`~/.claude/scripts/hooks/.ctxwarn-state/`) recording how far it has read; each call only parses the **new bytes** since last time (`scan_transcript_incremental`), with a time budget so a huge append can't stall the prompt.

## What it warns about

1. **Size** — context above the threshold. `CTXWARN_TOKENS` comes first, so the warning can sit apart from idle-compact; without it (or when it is not a positive whole number) ctxwarn uses `idle_compact_tokens` from the shared config chain (default 60K tokens). Only main-thread usage lines count: subagent (sidechain), `<synthetic>` and all-zero lines are skipped.
2. **Compaction count** — after N compactions (default 2) it suggests `/clear` + a handoff document instead of endless compaction.
3. **Growth rate** — tokens per turn (`compute_growth_rate` from the incremental scan), with an estimate of how many turns are left before the ceiling.

Each kind has its own cooldown. `SMART_WARNINGS=off` keeps only the fixed size and compaction warnings.

## Coordination

ctxwarn writes its findings to `~/.claude/context-guard/signals/ctxwarn.json` (per-source signal files avoid lock contention between hooks). `health-dashboard` reads this file to show how fresh the signal is. The same reading is also written to `signals/sessions/<session_id>.json` (the transcript path hash when the payload has no session id), so two open sessions do not overwrite each other's numbers. Session signal files older than 3 days and scan state files older than 14 days are removed, at most once a day. Each scan state file is written through a temp name of its own process (`.<name>.<pid>.tmp`); a temp file a killed hook left behind is removed with the old state files. A payload or transcript line that is not a JSON object is skipped. An invalid number in `CTXWARN_TOKENS`, `CTXWARN_COMPACTIONS`, `CTXWARN_COOLDOWN`, `HOOK_TIME_BUDGET_MS` or `IDLE_COMPACT_CEILING` means the default.

## Anti-spam

`already_warned` / `remember_warning` plus category cooldowns ensure you get one warning per situation, not one per prompt.
