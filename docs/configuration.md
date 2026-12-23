# Configuration

## Configuration Reference

All thresholds are configurable via environment variables or `~/.claude/context-guard/config.json`. Environment variables take precedence over the config file.

### Config File (`config.json`)

Create `~/.claude/context-guard/config.json` to set thresholds without modifying your shell profile. Changes take effect on the next idle check — no restart needed.

```json
{
  "idle_compact_tokens": 80000,
  "idle_compact_ceiling": 100000,
  "idle_compact_cache_ratio": 0.80,
  "idle_compact_wait": 300
}
```

Include only the keys you want to override; omitted keys fall back to their defaults.

### CLI Config Tool

After installation, manage thresholds without editing JSON directly:

```bash
# Show effective values with source attribution (env/config/default)
claude-ctx-guard-config show

# Set a single threshold with validation
claude-ctx-guard-config set idle_compact_tokens 80000

# Remove an override (revert to env/default)
claude-ctx-guard-config reset idle_compact_tokens

# Apply a named preset (conservative, balanced, aggressive)
claude-ctx-guard-config preset conservative

# Interactive guided setup
claude-ctx-guard-config wizard
```

Validation rules: `idle_compact_tokens` (10K–200K), `idle_compact_ceiling` (20K–500K), `idle_compact_cache_ratio` (0.0–1.0), `idle_compact_wait` (30–3600). Cross-validation warns when tokens ≥ ceiling.

A `config.json` that is not valid JSON is never overwritten: `set`, `preset`, `reset` and the dashboard refuse to save and name the file to fix. A missing or blank file counts as empty.

### Installation Presets

During `install.sh --interactive`, choose a preset for fresh installs:

| Preset | Tokens | Ceiling | Cache Ratio | Wait | Best For |
|--------|--------|---------|-------------|------|----------|
| Conservative | 80K | 150K | 0.90 | 600s | Long sessions, multi-file refactors |
| Balanced | 60K | 120K | 0.85 | 300s | Typical dev work (default) |
| Aggressive | 40K | 80K | 0.75 | 120s | Cost-sensitive, short tasks |

Existing `config.json` is never overwritten on upgrade. Non-interactive installs use balanced defaults silently.

### Environment Variables

| Variable | Config Key | Default | Description |
|----------|------------|---------|-------------|
| `IDLE_COMPACT_TOKENS` | `idle_compact_tokens` | 60000 | Token threshold for auto-compact |
| `IDLE_COMPACT_CEILING` | `idle_compact_ceiling` | 120000 | Absolute ceiling (compacts regardless of cache) |
| `IDLE_COMPACT_CACHE_RATIO` | `idle_compact_cache_ratio` | 0.85 | Skip compact when cache hit rate exceeds this |
| `IDLE_COMPACT_WAIT` | `idle_compact_wait` | 300 | Seconds of idle before compacting |
| `IDLE_COMPACT_MIN_GAIN` | — | 40000 | Skip idle compact when tokens minus the session base (first usage after the last compact) is below this. For a large base it scales up to 15% of the base, at most 80000 or this value, whichever is higher |
| `CTXWARN_TOKENS` | — | *(idle-compact's threshold)* | Token threshold for the user warning. A positive whole number wins; otherwise ctxwarn uses `idle_compact_tokens` (env, config.json, calibrated, then 60000) |
| `CTXWARN_COMPACTIONS` | — | 2 | Compaction count before warning |
| `IDLE_COMPACT_CACHE_WAIT` | — | `log` | `on` waits 3000s on 1-hour-cache sessions; `log` only records it; `off` neither |
| `IDLE_COMPACT_AUTO_CALIBRATE` | — | *(unset)* | `off` stops idle-compact from starting `calibrate-thresholds` by itself; you can still run it by hand. Every value it changes is logged as a `calibrated` event |
| `CONTEXT_GUARD` | — | *(unset)* | Set to `off` (any case, spaces around it are fine) to disable context-guard, bash-budget and output-budget |
| `CONTEXT_GUARD_BASH_WRAP` | — | `auto` | `auto` wraps Bash only where the after-call trim is not known to work; `on` always in the main thread (old behaviour; subagents are never wrapped); `off` never. With `off` in settings.json, install.sh wires context-guard for `Read` only, so no process starts on Bash calls; run install.sh again after changing it |
| `BASH_BUDGET` | — | `trim` | `off` disables bash-budget; `log` records the response shape and, over the budget, what a trim would keep (`bash_would_trim`), without trimming or spilling |
| `CONTEXT_GUARD_READ` | — | `trim` | The context-guard Read cap: `off` leaves Read alone; `log` records what a cap or an image shrink would do (`read_would_trim`, `image_would_shrink`) without doing it; `trim` is the default |
| `BASH_MAX_OUTPUT_LENGTH` | — | 30000 | Claude Code's own limit. bash-budget leaves output at or over it to Claude Code, which saves it to a file |
| `OUTPUT_BUDGET` | — | `trim` | `off` disables output-budget; `log` records what it would cut |
| `OUTPUT_BUDGET_BYTES` | — | 20000 | MCP results above this many bytes are cut (main thread only) |
| `OUTPUT_BUDGET_HEAD` | — | 6000 | Bytes kept from the start of the result. When head plus tail is more than `OUTPUT_BUDGET_BYTES`, both are scaled down to fit |
| `OUTPUT_BUDGET_TAIL` | — | 2000 | Bytes kept from the end; `0` for head only |
| `OUTPUT_BUDGET_EXEMPT` | — | *(unset)* | Comma-separated tool-name prefixes never cut, e.g. `mcp__codegraph__` |
| `RECALL_ENABLED` | `recall_enabled` | 0 | `1` turns on `recall`, the hook that brings back excerpts from before a compact. It is off until you do (`claude-ctx-guard-config set recall_enabled 1`). `CONTEXT_GUARD=off` also turns it off |
| `RECALL_PROMPTS` | `recall_prompts` | 3 | How many prompts after a compact may get excerpts (1 to 20) |
| `RECALL_MAX_SNIPPETS` | `recall_max_snippets` | 2 | Most excerpts added to one prompt (1 to 5) |
| `RECALL_MAX_CHARS` | `recall_max_chars` | 6000 | Most characters added to one prompt (500 to 20000) |
| `RECALL_TOKENIZER` | `recall_tokenizer` | unicode61 | How recall splits text into words: `unicode61` or `trigram` (`trigram` makes Chinese, Japanese and Hindi match) |
| `RECALL_SCOPE` | `recall_scope` | session | `session`, or `project` to also search the project's other sessions |
| `RECALL_VECTORS` | `recall_vectors` | 0 | `1` adds meaning search to recall. Needs `pip install model2vec` and `claude-ctx-guard-config recall vectors fetch`; without them recall stays keyword-only |
| `RECALL_VECTOR_MODEL` | `recall_vector_model` | minishlab/potion-base-8M | The model2vec model recall uses when vectors are on |
| `CLAUDE_CODE_AUTO_COMPACT_WINDOW` | — | *(Claude Code's)* | Read by idle-compact to keep the ceiling below Claude Code's own compact point |
| `IDLE_COMPACT` | — | *(unset)* | `off` disables idle-compact. `shadow` runs everything except the typing: the worker logs `would-send` instead of typing `/compact` |
| `IDLE_COMPACT_CONFIRM_SECONDS` | — | 300 | After a send, how long the worker watches the transcript for the compact boundary. A bad or negative value falls back to 300 |

The four settings with a config key follow the same ranges as `claude-ctx-guard-config set`: tokens 10000 to 200000, ceiling 20000 to 500000, cache ratio 0 to 1, wait 30 to 3600. An env value outside its range, or one that is not a plain ASCII number, is ignored and the next source (config.json, calibrated, default) is used.

### Calibrated thresholds

Calibration requires no configuration — it runs automatically once session outcomes accumulate. To inspect or manage it:

```bash
~/.claude/scripts/hooks/calibrate-thresholds --dry-run   # preview per-project values
cat ~/.claude/context-guard/calibrated_thresholds.json   # what is currently applied
rm ~/.claude/context-guard/calibrated_thresholds.json    # disable: back to fixed defaults
```

Config.json entries and environment variables always override calibrated values.

### Disabling Individual Components

```bash
# Disable auto-compact but keep warnings and output capping
export IDLE_COMPACT=off

# Disable output capping but keep auto-compact
export CONTEXT_GUARD=off

# Watch-only: record what each budget would cut, cut nothing
export BASH_BUDGET=log
export OUTPUT_BUDGET=log
export CONTEXT_GUARD_READ=log
```

The `log` modes are the way to measure on your own sessions before changing anything: the hooks
keep passing full output through and write what they would have cut to
`~/.claude/context-guard/log.jsonl` (`bash_would_trim`, `mcp_would_trim`, `read_would_trim`,
`image_would_shrink`). `CONTEXT_GUARD=off` is the single switch that turns every hook off at
once, with no uninstall.
