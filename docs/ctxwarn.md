# ctxwarn — the lookout on every prompt

**Role:** a `UserPromptSubmit` hook. Every time you submit a prompt, ctxwarn estimates the current context size and warns you *before* the window fills and Claude Code forces an untimely compaction.

## Design constraint: O(δ), not O(n)

The transcript can be hundreds of thousands of tokens, but prompts arrive constantly — so a full scan per prompt would itself become a cost. ctxwarn keeps per-transcript **scan state** (`~/.claude/scripts/hooks/.ctxwarn-state/`) recording how far it has read; each call only parses the **new bytes** since last time (`scan_transcript_incremental`), with a time budget so a huge append can't stall the prompt.

## What it warns about

1. **Size** — context above the threshold (default 60K tokens; resolved through the shared config chain).
2. **Compaction count** — after N compactions (default 2) it suggests `/clear` + a handoff document instead of endless compaction.
3. **Growth rate** — tokens per turn (`compute_growth_rate` from the incremental scan), with an estimate of how many turns are left before the ceiling.

Each kind has its own cooldown. `SMART_WARNINGS=off` keeps only the fixed size and compaction warnings.

## Coordination

ctxwarn writes its findings to `~/.claude/context-guard/signals/ctxwarn.json` (per-source signal files avoid lock contention between hooks). `health-dashboard` reads this file to show how fresh the signal is.

## Anti-spam

`already_warned` / `remember_warning` plus category cooldowns ensure you get one warning per situation, not one per prompt.
