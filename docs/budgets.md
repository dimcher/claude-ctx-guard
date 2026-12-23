# bash-budget and output-budget — trimming after the call

**Role:** two PostToolUse hooks that shorten a tool result *after* the tool ran, by returning `hookSpecificOutput.updatedToolOutput`. Nothing about the call itself changes, so auto mode has nothing to object to.

| Hook | Matcher | Budget | What the model sees |
|---|---|---|---|
| `bash-budget` | `Bash` | 8000 characters (stdout + stderr) | one view of ~5000 characters shared by both streams: a stream gets up to half of it when the other one is longer, and the longer stream gets the rest. Each cut stream keeps its first 60% and last 40%, cut at line breaks, plus up to 20 error-looking lines from the hidden middle, each with up to 2 non-blank lines after it (10 at most in all, 200 characters each), and the spill path |
| `output-budget` | `mcp__.*` | `OUTPUT_BUDGET_BYTES` (20000) | the first `OUTPUT_BUDGET_HEAD` (6000) and the last `OUTPUT_BUDGET_TAIL` (2000) bytes, cut at line breaks, with a note between them that gives the spill path and says when the cut result was JSON |

The tail is there because paged results put their cursor (`next_cursor`, `pageInfo`) at the end. `OUTPUT_BUDGET_TAIL=0` keeps only the head. When head plus tail is more than `OUTPUT_BUDGET_BYTES`, both are scaled down in the same ratio so the result never grows past the budget.

For bash-budget the budget is the size of both streams together, so two 4500-character streams are cut too, each to about 2500.

Full output goes to `~/.claude/context-guard/spill/` (mode 600, pruned after 3 days).

## What is left alone

- **Bash at or over `BASH_MAX_OUTPUT_LENGTH`** (default 30000; a value that is not a number means the default): Claude Code already saves it to a file and shows a preview.
- **MCP calls in subagents** (`agent_id` set): a subagent's context is thrown away when it finishes, and it usually needs the whole result.
- **MCP results with a non-text block** (an image, a resource): replacing them with text would drop the block.
- **Tool names starting with an `OUTPUT_BUDGET_EXEMPT` prefix**, for tools whose whole point is a big answer.

Bash output in subagents *is* trimmed, on purpose: a subagent's own context fills up the same way, and it can grep the spill file for the part it needs.

A Bash command that fails is not trimmed when the `context-guard` wrapper is off: Claude Code runs these hooks only after a call that succeeded.

## Switches

`BASH_BUDGET=off|log|trim`, `OUTPUT_BUDGET=off|log|trim` and `CONTEXT_GUARD_READ=off|log|trim` (the last one covers the context-guard Read cap and image shrinking). `CONTEXT_GUARD=off` (any case, spaces around it are fine) turns off both budgets as well as context-guard, in one switch. `log` changes nothing and records what would happen (`bash_shape`, `bash_would_trim` with the size a trim would keep, `mcp_would_trim` with the size it would show, `read_would_trim`, `image_would_shrink`), which is the way to measure before turning a budget on.

## Log events

`bash_spill`, `bash_would_trim`, `bash_skip_persisted`, `bash_error`, `mcp_trim`, `mcp_skip` (with `reason`), `mcp_would_trim`, `mcp_error`, `read_would_trim`, `image_would_shrink`, and from the self-check `trim_honored`, `trim_not_honored`, `trim_check_unresolved`. `health-dashboard` sums them under *Output Budgets* and raises `bash_trim_not_honored`.

## Relation to context-guard, and the self-check

context-guard used to do the Bash part before the call, by rewriting the command to stream through `context-guard-filter`. A Claude Code version that ignores `updatedToolOutput` for Bash would let full output through with no error, so the wrapper is not simply switched off. `CONTEXT_GUARD_BASH_WRAP` decides:

| Value | Wrapper |
|---|---|
| `auto` (default) | off on Claude Code 2.1.339 and newer (where trimming after the call was checked), on for older or unknown versions, and back on for any version where a trim was seen ignored |
| `on` | always on |
| `off` | never on |

The version comes from the session transcript, so it follows a Claude Code upgrade without a reinstall. The self-check (`hooks/ctx_guard_trim_check.py`): each trim is recorded with its spill file name, which only the trimmed text contains, and a slice of the hidden middle, which only the full text contains. The next Bash call looks for both in the transcript tail and stores a verdict per version in `~/.claude/context-guard/trim-check.json`. While the wrapper is on, its output is already small, so `bash-budget` does nothing and the two never trim twice.

On Claude Code versions where the after-call trim is ignored, subagents get no Bash trim at all now, since their Bash calls are never wrapped (the main thread still gets the wrap). That costs only the subagent's own context.

For MCP tools, `updatedToolOutput` was checked on a real transcript: a 34,864-byte Postman result reached the context as 6,808 characters. Claude Code also knows a field named `updatedMCPToolOutput`; if a later version drops the generic name for MCP tools, that is the field to switch to.
