# context-base — what fills the context before any work

`context-base` is a report you run by hand. It is not a hook.

## Why

The budgets cap what one tool call adds. But a compact does not start from zero: Claude Code attaches the skill list, the skills used so far, the deferred tool list, MCP server instructions and your instruction files again. That base decides how much room is left before the next compact, and no hook can trim it. The only fixes are outside the hooks: fewer connected MCP servers, shorter skill descriptions, smaller instruction files, fewer heavy skills per session.

On one machine over 7 days (29 compacts), the first call after a compact had a median of 94K tokens. The summary itself was about 3K of that. The rest was what Claude Code attached again: invoked skills about 10K, the skill list about 9K, the deferred tool list about 8K, instruction files about 5K, MCP instructions about 3K.

## What it reads

Main-thread transcripts under `~/.claude/projects/**.jsonl` changed in the last N days. `subagents/` folders are skipped.

- **Session start**: prompt tokens (input + cache read + cache write) of the first assistant call.
- **After compact**: the same for the first assistant call after each `compact_boundary`, split by `compactMetadata.trigger`.
- **Attached again**: every `attachment` entry and the compact summary between the boundary and that first call, grouped by attachment type. Sizes are characters of text / 4, so they are estimates. Name lists such as `addedNames` are not counted, because the model sees `addedLines`.
- **Invoked skills**: per skill, summed over all compacts.
- **Deferred tools**: the names in effect at the end of the newest transcript that has any, per MCP server. A server whose only tools are `authenticate` and `complete_authentication` is listed but not connected.

## Usage

```bash
~/.claude/scripts/hooks/context-base                 # text, last 7 days
~/.claude/scripts/hooks/context-base --days 14
~/.claude/scripts/hooks/context-base --json
~/.claude/scripts/hooks/context-base --projects /some/dir
```

It only reads. Nothing is written.
