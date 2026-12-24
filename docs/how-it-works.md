# How it works

The design of claude-ctx-guard: what runs when, what each layer does, and why it is safe.

## Architecture Overview

```
┌─────────────────────────────────────────────────────────────────────┐
│                        Claude Code Session                          │
│                                                                     │
│  User Prompt ──► ctxwarn ──► Warn if context > threshold            │
│       │              │         • Incremental scan (O(δ) per turn)   │
│       │              │         • Growth rate tracking               │
│       │              │         • Writes signals.json["ctxwarn"]     │
│       │              ▼                                              │
│       │         Claude responds                                     │
│       │              │                                              │
│       │         Tool call (Bash/Read)                               │
│       │              │                                              │
│       │              ▼                                              │
│       │         context-guard ──► Cap output before it enters ctx   │
│       │              │           • Bash → wrap only if needed       │
│       │              │           • Read → limit to 500 lines        │
│       │              │           • Image → shrink if > 250KB        │
│       │              ▼                                              │
│       │         context-guard-filter                                │
│       │              │           • First 3KB live                   │
│       │              │           • Error lines preserved            │
│       │              │           • Last 2KB kept                    │
│       │              │           • Middle → spill file reference    │
│       │              ▼                                              │
│       │         bash-budget / output-budget (PostToolUse)           │
│       │              │           • Bash over 8KB → head+errors+tail │
│       │              │           • MCP over 20KB → head+tail+spill  │
│       │              ▼                                              │
│       │         Tool result enters context                          │
│       │                                                             │
│       │  ◄── 60s idle ──────────────────────────────────────────►   │
│       │              │                                              │
│       │              ▼                                              │
│       │         idle-compact ──► Decision                           │
│       │              │           • Cache ratio check (skip if >85%) │
│       │              │           • Absolute ceiling (always compact)│
│       │              │           • Cooldown scaling (backoff)       │
│       │              ▼                                              │
│       │         Types /compact into iTerm2 tab                      │
│       │                                                             │
│  Shared state: ~/.claude/context-guard/signals/                     │
│  Logs:         ~/.claude/context-guard/log.jsonl                    │
└─────────────────────────────────────────────────────────────────────┘
```

## How It Works (the friendly version)

Think of it as three bodyguards for your context window:

```
   you type something
        │
        ▼
  ┌───────────┐   "your context is getting full —
  │  ctxwarn  │    78% and climbing"            ← the lookout
  └───────────┘
        │
        ▼
  ┌──────────────┐  every Bash/Read/MCP result gets trimmed
  │context-guard │  BEFORE it enters the window:    ← the bouncer
  │ bash-budget  │  • Bash over 8KB? middle → spill file,
  │output-budget │    errors kept, head and tail kept
  └──────────────┘  • MCP over 20KB? head, tail, spill path
                    • big images shrunk, big reads capped
        │
        ▼
  ┌──────────────┐  you walk away for 60s and the
  │ idle-compact │  window is still heavy:          ← the janitor
  └──────────────┘  it types /compact for you
                    (only when it's actually safe
                     and worth it)
```

Result: the model sees the head, the tail and every error of long output — never the 200KB of npm noise in between.

### Layer 1: Prevention (`bash-budget`, `output-budget`, `context-guard`)

```
   A Bash command produces 250 KB of output
   ┌──────────────────────────────────────────────┐
   │ ①  first 3 KB ──► stream LIVE into context   │
   │ ②  total ≤ 8 KB? ──► everything passes, done │
   │ ③  over 8 KB:                                │
   │       middle ──► saved to a spill file       │
   │       error lines ──► kept (up to 20)        │
   │       last 2 KB ──► kept                     │
   │       a short note points to the spill file  │
   └──────────────────────────────────────────────┘
   Result: Claude sees ~8 KB instead of 250 KB —
   and can Grep the spill file for the part it needs.
```

Runs **before** tool output enters the context. This is the most important layer — preventing bloat is cheaper than cleaning it up.

- **Bash commands** (`bash-budget`, PostToolUse): over 8KB of stdout and stderr together, Claude sees about 5KB shared by the two streams (for one stream, the first ~3KB and last ~2KB, cut at line breaks) plus up to 20 error-looking lines from the hidden middle, each with up to 2 non-blank lines after it (10 such lines at most), and the full output goes to a spill file. The fallback `context-guard-filter` lists the error lines only. Output at or over `BASH_MAX_OUTPUT_LENGTH` (default 30000) is left to Claude Code, which already saves it to a file. The command itself is never changed.
- **MCP results** (`output-budget`, PostToolUse): a text result over 20KB in the main thread is cut to its first 6KB and last 2KB (where paging cursors sit) plus the path of the full copy. Subagents get the full result. Results that carry images are left alone. One connector call (a Slack channel, a Rally list, a PR diff) can otherwise add 50–150KB in one go.
- **File reads** (`context-guard`): Large text files (>60KB) are capped at 500 lines in the main thread. The hook suggests using `offset`/`limit`, Grep, or a subagent for the rest.
- **Images** (`context-guard` + `~/.claude/scripts/bin/shrink`): Files over 250KB are shrunk to at most 1000px with `sips` before reading (macOS). The model can also call `shrink <png> [max-px] [WxH+X+Y]` itself to crop a screenshot.

**Why Bash is trimmed after the call now.** The old PreToolUse wrapper rewrote every Bash command to pipe it through `context-guard-filter`. In auto mode Claude Code sometimes refuses a call whose input a hook changed, so Bash calls from subagents are never wrapped. `bash-budget` gets the same result without touching the command. But a Claude Code version that ignores the trimmed output would let full output through without any error, so the wrapper stays on where that is not known: `CONTEXT_GUARD_BASH_WRAP=auto` (default) turns it off only on Claude Code 2.1.339 and newer, and back on for any version where a trim is seen ignored in the transcript. See [docs/budgets.md](budgets.md).

### What it saves you (measured, not guessed)

Running Claude Code without this means every byte of tool output lands in your context — and you pay for it twice: once as input tokens on **every** subsequent turn of the session, and again as slower responses and earlier compaction.

Numbers from a real installation (~4 weeks of daily use, `~/.claude/context-guard/`):

| Metric | Value | What it means |
|---|---|---|
| Spill files written | 106 | Bash/Read results that overflowed the 8KB budget |
| Output kept out of context | ~10.2 MB | ≈ **2.5M tokens** that never entered the window |
| Average spill size | ~96 KB | what ONE command would have cost without the filter |
| Idle-compact decisions logged | 432 | 133 skipped (below threshold), 123 skipped (cache intact), 57 compacts fired, 2 sent |

Why 2.5M tokens matters: without the filter, that output is re-sent as input on every following turn of the session. At ~$3/M input tokens (Sonnet-class), a long session re-reading that content 10× would burn roughly **$75 of redundant input** — the filter reduces it to one ~8KB view per command. Compaction is cheaper per event, but each one still costs a full re-read of the session and throws away detail; preventing bloat avoids both.

The exact economics depend on your model, pricing and session length — your own counters live in `~/.claude/context-guard/log.jsonl` and the spill directory, so you can run the same math on your machine:

```bash
# bytes kept out of your context
du -sh ~/.claude/context-guard/spill | awk '{print $1" of output spilled (≈ " $1"*250 tokens)"}'
# decision log
grep -o '"result": "[a-z-]*"' ~/.claude/context-guard/log.jsonl | sort | uniq -c | sort -rn
```

### Layer 2: Warning (`ctxwarn`)

Runs on **every prompt submit**. Uses incremental scanning (only reads new bytes since last call) to avoid O(n) cost per turn.

- Warns when context exceeds token threshold (default: 60K)
- Warns after N compactions (default: 2), suggesting `/clear` + handoff
- Tracks growth rate (tokens/turn)
- Writes signals to shared `signals.json` for cross-hook coordination

### Recall after a compact (`recall`)

`recall` is off by default. After a compact it indexes the text from before it into a local SQLite file and, for the next 3 prompts, adds at most 2 matching excerpts as extra context. Likely secrets are redacted before anything is stored, and everything stays on your machine. Turn it on with `claude-ctx-guard-config set recall_enabled 1`. See [recall.md](recall.md) for how it works, the settings, redaction, vectors and the search and report commands.

### Layer 3: Auto-Compaction (`idle-compact`)

Runs **after idle timeout** (default: 60s notification + configurable wait). Makes the actual compact decision.

```
Token count ──► Below threshold? ──YES──► Skip
      │
      NO
      ▼
Above absolute ceiling? ──YES──► Compact (regardless of cache)
      │
      NO
      ▼
Cache hit ratio ≥ 85%? ──YES──► Skip (cache makes it cheap)
      │                            Logs "skipped-cache" with ratio
      NO
      ▼
Queue compact worker
      │
      ▼
Wait for continued idle (scaled by this session's recent compacts)
      │
      ▼
Screen safe? (no dialogs/prompts) ──NO──► Skip
      │
      YES
      ▼
Type /compact into iTerm2 tab
```

**Cooldown scaling**: After each successful compact, the idle wait increases up to 2× for one hour, preventing rapid re-compaction cycles on freshly cleaned context.

**Cache-timed wait (opt-in)**: With `IDLE_COMPACT_CACHE_WAIT=on`, no `IDLE_COMPACT_WAIT` set, and a session that writes to the 1-hour prompt cache (`cache_creation.ephemeral_1h_input_tokens` in the transcript), the wait is 3000s instead of 300s, with no backoff. Compacting a warm cache rewrites the whole context and pays back only after many calls; just before the cache would expire anyway is the cheap moment. The default, `log`, keeps the 300s wait and logs `cache-wait-candidate` with `would_wait: 3000`, so you can see how often it would apply before turning it on. It only matters above the ceiling: below it, a warm cache is skipped by the cache-ratio rule anyway.

**Claude Code's own compact point**: idle-compact tracks the point where Claude Code compacts by itself, but that point never lowers the effective ceiling, which stays `max(configured ceiling, threshold + 20K)`. A point measured on short sessions would otherwise collapse the safety net of long ones. If your configured ceiling sits above Claude Code's compact point, Claude Code compacts first; set `IDLE_COMPACT_CEILING` about 20K under it if you want idle-compact to win. That point is learned: after each automatic compact, context-guard records its `preTokens` per window setting, and after 3 compacts idle-compact uses the low 10th percentile of the last 20 (compacts sometimes fire late, so the low end is the one to stay under). Until then it falls back to the window minus 32K when `CLAUDE_CODE_AUTO_COMPACT_WINDOW` is set (measured: window 250K → 201K–242K, median 218K).

**Choosing the window**: after a compact the context is not empty. Skills, the tool list, CLAUDE.md and memory come back, often 70–130K. If the window minus 32K sits close to that, Claude Code compacts every few turns ("thrash"). Measure your post-compact size first (the first `usage` after a `compact_boundary` line in a transcript) and keep the window well above it.

### Threshold Calibration (Phase 3 — Self-Tuning)

Every idle check records a session outcome to `~/.claude/context-guard/session-outcomes.jsonl`. When 5+ new outcomes have accumulated (at most once per day), `calibrate-thresholds` runs in the background and writes per-project thresholds to `~/.claude/context-guard/calibrated_thresholds.json`. They slot into config resolution as a per-project tier:

```
env var > config.json > calibrated_thresholds.json[cwd] > default
```

See [calibrate-thresholds.md](calibrate-thresholds.md) for the algorithm (weighted median, ceiling, damping, decay, clamping). To inspect or switch it off, see [Calibrated thresholds](configuration.md#calibrated-thresholds).

## Safety Design

The system is designed to **never harm active sessions**:

- **Fail-open**: All hooks catch exceptions silently and return without modifying behavior. A crashed hook never blocks tool use or prompt submission.
- **Absolute ceiling safety net**: Even with high cache ratios, compaction triggers at the ceiling to prevent unbounded growth.
- **Cooldown prevents thrashing**: Post-compact wait scaling prevents rapid re-compaction cycles.
