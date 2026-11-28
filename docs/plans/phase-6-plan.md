# Pigeon Phase 6: memory, hooks, compaction, caching, budgets

## Context
Phases 1–5 are done. Long sessions still hit hard limits, and there is no way to persist knowledge or automate around the agent:
- **Compaction and context windows:** nothing compacts history. Only Anthropic models have a known context window (`pigeon-config/src/pricing.rs:40`).
- **Memory:** there is no memory beyond instruction files (PIGEON.md, AGENTS.md, CLAUDE.md, loaded by `pigeon-config/src/lib.rs:368`).
- **Hooks:** none exist.
- **Costs:** cost tracking exists (pigeond's SQLite ledger, `pigeon-daemon/src/ledger.rs`, and the TUI `/cost`), but prices are only known for Anthropic. There are no budgets and no reports.

### Decisions (confirmed with the user)
| Topic | Decision |
|---|---|
| Memory | Like Claude Code: instruction files you edit (already loaded; add `~/.claude/CLAUDE.md` and `@path` imports); agent-written memory folders (project and global) through a `memory` tool, one fact per file plus an index loaded each session; `#` in the TUI and desktop to add a note quickly. |
| Hooks | Claude Code compatible: same events, stdin JSON, exit codes and JSON output. Configured in Pigeon's config. Claude Code's settings.json hooks run only when `[hooks] import_claude = true` (opt-in). |
| Compaction | Automatic at about 85% of the context window, plus `/compact [instructions]`. The same model writes the summary; the full history stays in the session file. |
| Costs | **Budgets and reports in tokens.** Hide dollar amounts in all UIs for now (status bar, `/cost`, desktop "Spend today", cards). Price code stays for later. |

## Design

### 1. Context windows (needed by compaction and budgets)
- **New `ModelInfo.context_window: Option<u64>`** (pigeon-providers/models.rs), filled from what providers report:
  - Gemini `inputTokenLimit`;
  - OpenRouter-style `context_length`;
  - Ollama `/api/show` (`model_info.*.context_length`, and the server's `num_ctx` when set);
  - Anthropic (table).
- **Resolution:** `pigeon_config::context_window(cfg, choice, http)`:
  1. `[models."p:m"] context_window`;
  2. the provider's report;
  3. a built-in table (Claude 1M / 200k; GPT-4o 128k, GPT-4.1 1M, GPT-5 400k; Gemini 1M; Qwen plus/max 128k–1M; DeepSeek 128k);
  4. a default of 32k.
- **Where it's used:** `AgentConfig.context_window`, computed in setup, pigeond and on model switch (the same pattern as `vision`). The TUI percentage and MCP deferral use it.

### 2. Compaction (pigeon-core)
- **Trigger:** before each model call (`agent.rs:369`, `build_request`), if `last_input_tokens` (or the estimate) is at least `[compaction] threshold` (default 0.85) of the window, compact first. Also on a `model_context_window_exceeded` / context-length error: compact, then retry once.
- **How it works:**
  - Pick a split point that keeps the last few turns (`keep_recent_turns = 2`, and never splits a tool call from its result).
  - Ask the same provider and model for a summary of the older messages. The prompt is like Claude Code's: goals, decisions, files touched and their state, open tasks, errors and fixes, and the user's own words where important. `/compact <instructions>` adds to that prompt.
  - Replace the older messages with one user message: `[Summary of the earlier conversation]\n…`.
  - Re-add the current todo list and the paths of files read or edited (from `ctx.read_files`) so the agent knows to re-read them.
- **Recording:**
  - New session record `Compact { summary, kept_from }`. Loading a session applies it like `Clear`, but keeps the summary.
  - `AgentEvent::Compacted { before, after, auto }` shows in the TUI ("Compacted: 182k → 14k tokens"), the desktop timeline and pigeond.
- **Commands and limits:** `/compact` in the TUI; `agents.compact` in pigeond, with a Compact button in the desktop workspace. Sub-agents compact the same way. The `PreCompact` hook runs first.
- **Config:** `[compaction] auto = true, threshold = 0.85, keep_recent_turns = 2`.

### 3. Prompt caching tuning
- **Keep the cached prefix stable:**
  - MCP `prompt_section()` text is computed once per server change, not re-concatenated in a new order.
  - Image pruning works in batches (prune down to `keep_recent − 2` only once over the limit), so old messages don't change on every request (`agent.rs:203`).
  - The memory index and date go in the system prompt at session start and are frozen for the session.
- **Anthropic:**
  - An explicit `cache_control` breakpoint on the last block of the newest user message, besides the system and tools breakpoints that exist today.
  - `[providers.anthropic] cache_ttl = "1h"` option (beta header) for long sessions.
- **Reporting:** cache read/write tokens shown in `/context` and in reports ("cache hit 92%").

### 4. Memory (pigeon-config + a `memory` tool in pigeon-tools)
- **Folders:**
  - project: `<data>/memory/<project key>/`;
  - global: `<config>/memory/`.
  - Each has `MEMORY.md` (an index: one line per memory) and `<name>.md` files with frontmatter `name`, `description`, `type: user|feedback|project|reference`.
- **Loading:** both indexes go into the system prompt under "# Memory", capped (first 200 lines, as in Claude Code). Memory files are read on demand (the folders are read roots).
- **`memory` tool** (no prompt in default mode, as it writes only in Pigeon's own memory folders): `save {scope, name, description, type, content}`, which writes the file and updates the index, plus `update`, `delete`, `list` and `read`. The system prompt explains when to save (user preferences, corrections, project facts not in the code) and when not to.
- **`#` quick add:**
  - A TUI message starting with `#` asks "Save to: project memory / global memory / PIGEON.md" and writes it without a model call.
  - The desktop composer does the same; pigeond gets `memory.add`.
- **Instruction files:** add `~/.claude/CLAUDE.md` (Claude Code's global file) and `@path/to/file` imports (relative to the file, depth 5), as Claude Code does.
- **Surfaces:** `pigeon memory list|show|edit|rm`, TUI `/memory` (lists and opens in `$EDITOR`), and a desktop Memory screen (list, view, delete) next to Skills.

### 5. Hooks (new crate `pigeon-hooks`)
- **Config:** Claude Code's shape in Pigeon's config.
  ```toml
  [[hooks.PreToolUse]]
  matcher = "shell|write_file"   # regex on tool name; MCP tools are mcp__server__tool
  hooks = [{ type = "command", command = "~/bin/check.sh", timeout = 60 }]
  ```
  - Also `.pigeon/settings.json` / `hooks.json` in Claude Code's JSON form.
  - With `[hooks] import_claude = true`, also `~/.claude/settings.json`, `.claude/settings.json` and `.claude/settings.local.json`.
  - Claude tool names are mapped both ways (Bash↔shell, Edit↔edit_file, Write↔write_file, Read↔read_file and others) so matchers written for Claude Code work.
- **Events:** SessionStart, UserPromptSubmit, PreToolUse, PostToolUse, PermissionRequest (Notification), Stop, SubagentStop, PreCompact, SessionEnd.
  - Stdin is JSON with the Claude Code fields: `session_id`, `transcript_path`, `cwd`, `hook_event_name`, `tool_name`, `tool_input`, `tool_response`, `prompt` and others.
- **Results:**
  - Exit 0: continue. Stdout is added as context for UserPromptSubmit and SessionStart.
  - Exit 2: block, with stderr fed back to the model (PreToolUse denies the call; UserPromptSubmit drops the prompt; Stop makes the agent continue).
  - JSON output: `decision`, `reason`, `continue`, `stopReason`, `hookSpecificOutput.permissionDecision` (allow/deny/ask) and `additionalContext`.
  - Hooks run with the project as cwd, a timeout (default 60 s), and in parallel when several match.
- **Where they plug in** (agent.rs): UserPromptSubmit in `run_inner` before the push (`:319`); PreToolUse before the permission check (`:559`, where it can allow, deny or ask); PostToolUse after `exec_tool` (`:820`, where it can add a note to the result); Stop in `finish()` (`:439`, where exit 2 continues the loop with the reason); PreCompact before compaction; SessionStart/End in setup, pigeond spawn/archive and TUI exit.
- **Visibility:** hook runs and blocks are shown as events in the TUI, desktop and pigeond, with output in the Output tab. `pigeon hooks list|test <event>`.
- **Safety:** hooks are the user's own commands; Pigeon shows which config file each came from in `pigeon hooks list`. Project-level hooks from a repo (`.pigeon/` or `.claude/` in the project) need a one-time "trust this project's hooks?" approval, stored per project path.

### 6. Budgets and reports (tokens; dollars hidden)
- **Budgets** (`[budget] per_agent = "2M", per_session = "…", daily = "20M"`, counting input + output tokens, cache reads at 10%):
  - Checked after each model call (`agent.rs:485`, Usage).
  - At 80%: a warning event.
  - At 100%: the turn stops with "Token budget reached (2.0M of 2.0M for this agent). Raise it with `/budget` or in config", and pigeond sets the agent to Stopped with that reason.
  - The daily budget is shared across agents through pigeond's ledger; for TUI-only runs, a small `<state>/usage-YYYY-MM-DD` counter.
  - `/budget` in the TUI shows the budgets and raises them for the session.
- **Reports:**
  - `pigeon usage [--by day|project|model|agent] [--since 7d]` reads pigeond's ledger; TUI runs also log into it (the TUI records usage to the same SQLite file when pigeond isn't running).
  - A desktop Usage screen: tokens per day as a bar chart, a breakdown by project and model, and cache hit rate.
- **Hide dollars:** remove dollar amounts from the TUI status bar, `/cost` (renamed to show tokens and cache), desktop "Spend today" (becomes "Tokens today"), board cards and ledger views. `pricing.rs` stays, unused in UIs (`[ui] show_cost = false` default for later).

## Build order (each step tested and committed)
1. Context windows plus compaction (auto, `/compact`, `Compact` record, events, pigeond, desktop button).
2. Prompt-caching tuning (stable prefix, Anthropic message breakpoint, 1h TTL option).
3. Memory (folders, index in prompt, `memory` tool, `#`, CLI/TUI/desktop, CLAUDE.md global + `@` imports).
4. Hooks (`pigeon-hooks`, all events, Claude Code compatibility and opt-in import, project trust, `pigeon hooks`).
5. Budgets and token reports; hide dollars; docs.

## Verification
- **Unit tests:**
  - context-window resolution order;
  - compaction split points (never between a tool call and its result);
  - the summary message, the `Compact` record round-trip and session load;
  - auto-trigger at the threshold, using a mock provider reporting usage;
  - retry after a context-length error;
  - cache breakpoints in the Anthropic request JSON, and stable request prefixes across turns (byte comparison);
  - memory save/update/delete and index;
  - `#` routing;
  - CLAUDE.md `@` imports with loop protection;
  - hook config parsing (TOML and Claude JSON), matchers, the tool-name mapping, exit-code and JSON-output semantics per event (with small shell-script hooks), timeouts, and the project-trust prompt;
  - budget warnings and stops, and the daily budget across two agents in pigeond;
  - `pigeon usage` grouping.
- **Live with qwen-plus (authorized) in tmux:**
  - a long session with a low threshold (e.g. `[compaction] threshold = 0.05`) compacts and continues correctly;
  - `#` saves a memory that a new session then uses;
  - a PreToolUse hook blocks `rm`, and a Stop hook forces one more step;
  - a small token budget stops the agent.
- **Desktop:** snapshot tests for the Usage and Memory screens and the Compacted note.
- **Checks:** `cargo fmt --check`, `cargo clippy --workspace --all-targets`, `cargo test --workspace`.
