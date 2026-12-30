# Pigeon design spec

Pigeon is an open, model-agnostic coding and computer agent for the terminal, written in Rust. Version 1 (Phase 1) delivers the agent loop, seven model providers, eight core tools, permission modes, saved sessions and a full TUI. Later phases add skills, sub-agents, MCP, browser control, debugging tools, vision, memory, hooks and a sandbox.

Status: **Phase 1 implemented** (approved design, updated with what was learned while building it).

---

## 1. Goals and non-goals

**Goals for Phase 1**
- Work with any model: Anthropic, Google Gemini, OpenAI, Ollama, OpenRouter, Alibaba DashScope (Qwen) and OpenCode Zen, plus any OpenAI-compatible endpoint.
- Run on Linux, macOS and Windows.
- Make the agent loop observable and testable from day one.
- Keep the core independent of the UI, so the TUI and headless mode share one engine.

**Not in Phase 1**
- Skills, sub-agents, MCP, browser control (Phases 2-3).
- Sandboxed execution. The sandbox design is on hold until the owner describes it. Phase 1 runs tools on the host behind permission modes, through an `Executor` trait so a sandbox can be added without changing tools.

---

## 2. Workspace layout

```
pigeon/
├── Cargo.toml              # workspace, shared dependency versions, edition 2024
├── LICENSE-MIT
├── LICENSE-APACHE
├── README.md
├── docs/DESIGN.md
└── crates/
    ├── pigeon-core/        # message model, Provider and Tool traits, agent loop, events, sessions
    ├── pigeon-providers/   # anthropic, gemini, openai_compat (+ presets)
    ├── pigeon-tools/       # read_file, write_file, edit_file, glob, grep, shell, web_fetch, web_search
    ├── pigeon-config/      # config.toml, keychain, instruction files
    ├── pigeon-tui/         # ratatui front end
    └── pigeon-cli/         # the `pigeon` binary
```

Dependency direction: `cli → tui → core`, `cli → providers → core`, `cli → tools → core`, `cli → config`. `core` depends on nothing else in the workspace.

License: MIT OR Apache-2.0.

---

## 3. Message model (provider-neutral)

```rust
pub enum Role { User, Assistant }

pub struct Message {
    pub role: Role,
    pub content: Vec<Block>,
}

pub enum Block {
    Text(String),
    ToolCall   { id: String, name: String, input: serde_json::Value },
    ToolResult { id: String, output: String, is_error: bool },
    /// Provider-specific data replayed unchanged on the next request:
    /// Anthropic thinking blocks, Gemini thought signatures.
    Opaque { provider: ProviderId, data: serde_json::Value },
    // Phase 5: Image { media_type, data }
}

pub struct ToolSpec {
    pub name: String,
    pub description: String,
    pub schema: serde_json::Value,   // JSON Schema for the input
}

pub enum StopReason { EndTurn, ToolUse, MaxTokens, Refusal, Cancelled, Other(String) }
```

Rules:
- Each tool call gets exactly one result. All results from one assistant turn go back in **one** user message.
- `Opaque` blocks are only sent back to the provider that produced them. When the user switches model mid-session, they are dropped from the request (kept in the session file).

---

## 4. Provider layer

```rust
#[async_trait]
pub trait Provider: Send + Sync {
    fn id(&self) -> &ProviderId;
    async fn stream(&self, req: ProviderRequest) -> Result<BoxStream<'static, Result<Event>>>;
}

pub struct ProviderRequest {
    pub model: String,
    pub system: String,
    pub messages: Vec<Message>,
    pub tools: Vec<ToolSpec>,
    pub max_tokens: u32,
    pub effort: Option<Effort>,        // mapped per provider where supported
}

pub enum Event {
    TextDelta(String),
    ToolCallStart { index: usize, id: String, name: String },
    ToolCallArgsDelta { index: usize, json_fragment: String },
    ToolCallEnd { index: usize },
    Opaque(serde_json::Value),
    Usage { input: u64, output: u64, cache_read: u64 },
    Stop(StopReason),
}
```

### 4.1 Adapters

| Concept | Anthropic | Gemini | OpenAI-compatible |
|---|---|---|---|
| Endpoint | `POST /v1/messages`, `stream: true` | `:streamGenerateContent?alt=sse` | `POST /chat/completions`, `stream: true` |
| Auth | `x-api-key`, `anthropic-version: 2026-10-21` | `x-goog-api-key` | `Authorization: Bearer` |
| System prompt | top-level `system` | `systemInstruction` | first message, `role: "system"` |
| Tool definition | `{name, description, input_schema}` | `functionDeclarations[]` | `{type: "function", function: {name, description, parameters}}` |
| Tool call | `tool_use` content block | `functionCall` part | `tool_calls[]`, arguments as a JSON **string**, streamed by `index` |
| Tool result | `tool_result` block in a user message | `functionResponse` part | separate message `{role: "tool", tool_call_id, content}` |
| Stop on tools | `stop_reason: "tool_use"` | a `functionCall` part present | `finish_reason: "tool_calls"` |
| Kept as `Opaque` | thinking blocks | thought signatures | none |

Anthropic specifics: default model `claude-opus-5-5`, adaptive thinking, `output_config.effort`, `cache_control` on the system prompt and tool list, handle `stop_reason: "refusal"`. Forced `tool_choice` is not used (rejected by current models).

### 4.2 Presets for the OpenAI-compatible adapter

| Preset | Base URL | Key env var |
|---|---|---|
| `openai` | `https://api.openai.com/v1` | `OPENAI_API_KEY` |
| `ollama` | `http://localhost:11434/v1` | none |
| `openrouter` | `https://openrouter.ai/api/v1` | `OPENROUTER_API_KEY` |
| `dashscope` | `https://dashscope-intl.aliyuncs.com/compatible-mode/v1` (legacy international endpoint, still served). Alibaba now recommends workspace URLs such as `https://{WorkspaceId}.ap-southeast-1.maas.aliyuncs.com/compatible-mode/v1`; set one with `base_url`. | `DASHSCOPE_API_KEY` |
| `opencode-zen` | `https://opencode.ai/inference/openai/v1` (models list: `https://opencode.ai/inference/v1/models`) | `OPENCODE_API_KEY` |
| custom | any `base_url` in config | named in config |

DashScope's documentation says tools cannot be combined with `stream=true`, but a workspace endpoint accepted streaming with tools in a live test (2026-11-28), so the preset streams. Set `stream_with_tools = false` under `[providers.dashscope]` if an endpoint rejects it; Pigeon then sends a non-streaming request whenever tools are present.

For Claude Opus 5.5, Opus 5, Fable 5.1/5.2 and Sonnet 5.5 on the first-party API, Pigeon enables the server-side refusal fallback (`fallbacks: "default"`, beta `server-side-fallback-2026-07-01`) and eager tool-input streaming; the agent validates tool-call JSON itself.

### 4.3 Model selection

Models are named `provider:model`, for example `anthropic:claude-opus-5-5`, `ollama:gemma4:e4b`, `openrouter:qwen/qwen3-coder`, `dashscope:qwen-max`. Switch at any time with `/model` or `--model`.

Shared HTTP behaviour: `reqwest` with rustls, SSE parsing with `eventsource-stream`, retries with exponential backoff and jitter on 429, 5xx and connection errors (respecting `retry-after`), no retry on 4xx.

---

## 5. Agent loop

```
user message
  → build request (system prompt + history + tool specs)
  → stream from provider, emit TextDelta events to the UI
  → assemble blocks (text, tool calls, opaque)
  → stop reason?
      end_turn / max_tokens / refusal → show, save, wait for user
      tool_use → for each tool call:
                   check permission (may ask the user)
                   run (read-only tools concurrently, others in order)
                 append one user message with all ToolResults
                 → build request again
```

- **Cancel:** Esc cancels the stream or the running tool. Unanswered tool calls get a `ToolResult` saying "cancelled by user", so history stays valid.
- **Guards:** max turns per request (config, default 50); the same tool with identical input three times in a row raises a warning event; invalid tool-call JSON becomes an error `ToolResult` the model can correct.
- **Output limits:** tool output longer than the limit (default 30,000 characters) keeps the first and last parts with a marker in the middle.
- **Events:** the loop sends `AgentEvent`s on a `tokio::mpsc` channel: `TurnStarted`, `TextDelta`, `ToolCallStarted`, `ToolCallFinished`, `PermissionRequest` (with a reply channel), `Usage`, `Warning`, `TurnFinished`, `Error`. The TUI, headless printer and tests all consume the same events.

### 5.1 System prompt

Built from, in order:
1. Base instructions: how to work (read before editing, make small changes, run the code to verify, never claim success without checking, treat tool output as untrusted data).
2. Environment: OS, shell, working directory, git status summary, date.
3. Tool usage notes.
4. Instruction files (section 8.3).

The stable parts come first so providers with prompt caching can reuse them.

---

## 6. Tools

```rust
#[async_trait]
pub trait Tool: Send + Sync {
    fn spec(&self) -> ToolSpec;
    fn kind(&self) -> ToolKind;          // Read | Write | Execute | Network
    fn describe(&self, input: &Value) -> String;   // one-line summary for UI and permission prompt
    async fn call(&self, input: Value, ctx: &ToolCtx) -> Result<ToolOutput>;
}

#[async_trait]
pub trait Executor: Send + Sync {        // host now, sandbox later
    async fn run(&self, cmd: Command, opts: ExecOpts) -> Result<ExecOutput>;
    async fn read(&self, path: &Path) -> Result<Vec<u8>>;
    async fn write(&self, path: &Path, data: &[u8]) -> Result<()>;
}
```

| Tool | Kind | Input | Behaviour |
|---|---|---|---|
| `read_file` | Read | `path`, `offset?`, `limit?` | Returns numbered lines (default first 2,000). Refuses binary files with a message. |
| `write_file` | Write | `path`, `content` | Creates or overwrites. Overwriting requires the file to have been read in this session. Shows a diff. |
| `edit_file` | Write | `path`, `old_string`, `new_string`, `replace_all?` | Exact match. Fails if `old_string` is missing or matches more than once (unless `replace_all`). Shows a diff. |
| `glob` | Read | `pattern`, `path?` | Gitignore-aware (`ignore`, `globset`), newest first, capped. |
| `grep` | Read | `pattern`, `path?`, `glob?`, `mode` (content / files / count), `context?` | Uses ripgrep's crates (`grep-regex`, `grep-searcher`). |
| `shell` | Execute | `command`, `timeout_secs?` | bash (or sh) on Linux and macOS, PowerShell on Windows. Working directory persists between calls. Default timeout 120 s, max 600 s. Output capped. |
| `web_fetch` | Network | `url`, `max_chars?` | Fetches the page, converts HTML to markdown (`htmd`), marks it as untrusted content. |
| `web_search` | Network | `query`, `max_results?` | Calls the configured SearXNG instance (`/search?format=json`). |

All paths are resolved against the project root. Paths outside it always need permission, in every mode except bypass.

---

## 7. Permissions

### 7.1 Modes (Shift+Tab cycles; shown in the status bar)

| Mode | Read | Write | Execute | Network |
|---|---|---|---|---|
| **default** | auto | ask | ask | ask |
| **accept-edits** | auto | auto | ask | ask |
| **auto** | auto | auto | checked | checked |
| **plan** | auto | blocked | blocked | ask |
| **bypass** | auto | auto | auto | auto |

- Plan mode tells the model to investigate and propose a plan only. Leaving plan mode is the user's choice.
- Auto mode (`pigeon-core/src/auto.rs`): a call that would ask goes to a separate, tool-less request to the session's model first. The check sees the call and the user's own messages, never tool output or the agent's text, and answers allow or ask. Only a clear allow runs; anything else (unclear, cut off, failed, over 45 s, over 12,000 characters) asks the user and shows the reason, or is denied in headless mode. A fixed list (`sudo`, `git push`, recursive deletes, …), protected files (`.git`, `.pigeon`, …) and paths outside the project skip the check and ask. Deny rules and hooks come first. Its tokens count towards usage and budgets. It isn't containment; that's the sandbox's job.
- Bypass needs an explicit confirmation when turned on and shows a red warning in the footer.

### 7.2 Prompt choices

- **Allow once**
- **Allow for this session**: for `shell`, the rule is the command's first word plus subcommand (for example `cargo test`); for files, the tool; for `web_fetch`, the domain.
- **Deny**, optionally with a note that is returned to the model ("use the test script instead").

### 7.3 Saved rules

```toml
[permissions]
allow = ["shell:cargo test*", "shell:git status", "web_fetch:docs.rs"]
deny  = ["shell:rm -rf*", "shell:git push*"]
```

Deny rules win over allow rules and over every mode except bypass.

Rules saved with "always allow in this project" are kept in `<data>/projects/<key>/rules.toml`, not in the project.

### 7.4 Project trust

A project's own files (`.pigeon/config.toml`, the nearest `.mcp.json`) can run programs and skip questions. Until the user trusts them exactly as they are (fingerprint in `<state>/trusted-projects.json`; desktop card, `pigeon trust`), only their deny rules and switched-off skills and servers count. Changing the files ends the trust; edits made through Pigeon keep it. `mode = "bypass"` is never taken from a project. Hooks keep their own trust (`pigeon hooks trust`).

---

## 8. Configuration

### 8.1 Files

- Global: `~/.config/pigeon/config.toml` (platform directory from the `directories` crate; on Windows `%APPDATA%\pigeon\config.toml`, on macOS `~/Library/Application Support/pigeon/config.toml`).
- Project: `.pigeon/config.toml`, merged over the global file.

```toml
model = "anthropic:claude-opus-5-5"
mode  = "default"
max_turns = 50

[providers.anthropic]
effort = "high"

[providers.ollama]
base_url = "http://localhost:11434/v1"

[providers.my-vllm]          # a custom OpenAI-compatible endpoint
kind = "openai_compat"
base_url = "http://gpu-box:8000/v1"
key_env = "MY_VLLM_KEY"

[web_search]
searxng_url = "http://localhost:8888"

[permissions]
allow = ["shell:cargo test*"]
deny  = ["shell:git push*"]
```

### 8.2 API keys

- `pigeon login <provider>` prompts for the key and stores it in the OS keychain (`keyring` crate: macOS Keychain, Windows Credential Manager, Linux Secret Service).
- `pigeon logout <provider>` removes it.
- An environment variable, when set, wins over the keychain.
- Keys never appear in config files, logs, session files or HTTP captures.

### 8.3 Instruction files

Loaded in this order and concatenated with headers:
1. `~/.config/pigeon/PIGEON.md` (global)
2. From the filesystem root down to the working directory, in each directory: `PIGEON.md`, `AGENTS.md`, `CLAUDE.md` when present.

---

## 9. Sessions

- One append-only JSONL file per session: `<data_dir>/pigeon/sessions/<project-hash>/<session-id>.jsonl`.
- Each line is one record: `meta` (model, cwd, created), `message`, `tool_event` (timing, permission decision), `usage`, `mode_change`, `model_change`.
- `pigeon --continue` resumes the latest session for this project; `pigeon --resume` opens a picker; `pigeon --resume <id>` opens one directly; `/resume` inside the TUI.
- A crash loses at most the line being written.

---

## 10. TUI

Built with ratatui and crossterm. Screens and states are shown in the mockups.

### 10.1 Layout

```
◆ Pigeon v0.1.0                                  logo, model, folder · branch
  Qwen Plus · session 0192f3ab
  ~/work/shop · main

❯ fix the cart total                             message

● Edit(src/cart.rs)                              step, colored by its state
  ⎿  Added 3 lines, removed 1 line               its result, diff or output

✻ Run the tests… (34s · esc to interrupt)        progress and open tasks
  ■ Run the tests
──────────────────────────────────────────
❯ prompt                                         grows up to 12 lines
──────────────────────────────────────────
? for shortcuts            model · context       footer
```

- **Footer:** the mode (when it isn't Ask first) and anything that needs attention (computer use, errors, background commands, debugger, MCP) on the left; model and context on the right. Short messages take the right side.
- **Viewer:** closed at the start. `Ctrl+O` opens the last step in it, `Ctrl+\` shows or hides it, and `/context`, `/events`, `/tasks` and `/debug` open their tab. It **follows the agent** by default; pressing `f` pins the current view. Tabs:
  - **File:** syntax-highlighted file the agent read, scrolled to the lines it read.
  - **Diff:** the pending or last applied edit, unified or side by side (`d` toggles).
  - **Output:** live stdout/stderr of the running or last shell command.
  - **Plan, Processes, Problems, Debug:** the task list, background commands, language-server diagnostics and the debug session.
  - **Context:** what the next request will contain (same as `/context`).
  - **Events:** raw AgentEvent stream (the debug panel).
- **Split:** default 55 / 45. `Ctrl+←` / `Ctrl+→` resize. Below 100 columns the viewer covers the chat.
- **Focus:** `Alt+1` chat, `Alt+2` viewer, `Alt+3` editor. The editor has focus by default. The footer lists the focused part's keys.
- **Chat details:** line breaks from the model are kept as written; markdown rendering (`pulldown-cmark`), code highlighting (`syntect`), streaming text. A step shows up to 3 lines of output or 12 of a diff; a sub agent shows its latest 3 steps while it works, and all of them when selected.
- **Permission prompts:** shown inline in the chat with the whole diff or command; `d` opens the details in the viewer.
- **Pickers:** model, mode, theme, session and plan open as a sheet at the bottom, over the prompt. The `/` and `@` menus are plain lists under the prompt.

### 10.2 Prompt editor

A real multi-line text editor (built on `ratatui-textarea`, the maintained successor of `tui-textarea`), standard keys, no vim mode.

- Soft wrap, cursor movement by character, word (`Alt+←/→`), line and page.
- Selection with `Shift` + arrows; `Ctrl+A` selects all; cut, copy and paste with `Ctrl+X`, `Ctrl+C` (when text is selected), `Ctrl+V`.
- Undo and redo: `Ctrl+Z`, `Ctrl+Y` (or `Ctrl+Shift+Z`).
- `Home` / `End` line start and end; `Ctrl+Backspace` deletes a word; `Ctrl+K` deletes to end of line.
- **Enter** sends. **Shift+Enter** inserts a new line where the terminal reports it (kitty keyboard protocol, Windows Terminal, WezTerm, iTerm2); **Alt+Enter** and **Ctrl+J** always work.
- Bracketed paste: a paste longer than 10 lines becomes a chip (`[pasted 214 lines #1]`); `Ctrl+E` expands chips in place; the full text is always sent.
- `@` opens fuzzy file completion; the highlighted file previews in the viewer when it is open. Chosen files are attached as references.
- `/` at the start of the prompt opens the command palette.
- `↑` on the first line and `↓` on the last line browse prompt history (per project).
- A draft is kept when switching sessions or quitting by accident.

### 10.3 Themes

- Built-in themes: **Pigeon Dark** (default), **Pigeon Light**, **High Contrast**, **Dusk**.
- Switch with `/theme` (live preview while moving through the list) or `theme = "pigeon-light"` in `config.toml`.
- Custom themes: `~/.config/pigeon/themes/<name>.toml` with named colors (`bg`, `panel`, `border`, `fg`, `dim`, `accent`, `accent2`, `ok`, `warn`, `error`, `diff_add`, `diff_del`, `selection`) and a syntax-highlighting theme name.
- Uses true color when the terminal supports it, falls back to 256 colors, and respects `NO_COLOR`.
- Rounded borders by default; `borders = "plain"` for terminals with poor box-drawing fonts. Nerd Font icons are optional (`icons = "nerd"`), plain symbols otherwise.

### 10.4 Keys

| Key | Action |
|---|---|
| Enter | Send |
| Shift+Enter / Alt+Enter / Ctrl+J | New line |
| Esc | Cancel the running turn; close an overlay |
| Shift+Tab | Cycle permission mode |
| Ctrl+B | Move the running command to the background |
| Ctrl+P | Model picker |
| / | Command palette (at the start of the prompt) |
| @ | File completion |
| Alt+1 / Alt+2 / Alt+3 | Focus chat / viewer / editor |
| Ctrl+← / Ctrl+→ | Resize the split (when chat or viewer is focused) |
| ? | Keys and commands (in an empty prompt) |
| Ctrl+O | Open the last step in the viewer |
| Ctrl+\ | Show or hide the viewer |
| f | Viewer: follow the agent or pin the current view |
| d | Viewer: unified or side-by-side diff |
| F12 | Viewer: Events tab |
| PgUp / PgDn | Scroll the focused panel |
| Mouse wheel | Scroll the panel under the pointer; click focuses a panel |
| Drag | Select text in the chat or viewer; copied to the clipboard on release (Ctrl+C copies again) |
| y | Chat: copy the selected tool's output or the last reply. Viewer: copy the whole tab without line numbers |
| Ctrl+C twice | Quit (Ctrl+C with a selection copies) |

### 10.5 Slash commands

`/model`, `/mode`, `/theme`, `/resume`, `/clear`, `/context`, `/cost`, `/copy`, `/events`, `/debug`, `/tasks`, `/help`, `/exit`.

Clipboard: `wl-copy`, then `xclip` / `xsel` on Linux; `pbcopy` on macOS; `arboard` on Windows; plus an OSC 52 escape for SSH and tmux. `mouse = false` in config turns mouse capture off so the terminal's own selection works.

---

## 11. CLI

```
pigeon                          # TUI in the current directory
pigeon -p "task"                # headless: run until done, print the answer
pigeon -p "task" --output json          # one JSON object at the end
pigeon -p "task" --output stream-json   # every AgentEvent as a JSON line
pigeon --model ollama:gemma4:e4b
pigeon --mode accept-edits
pigeon --continue | --resume [id]
pigeon --step                   # pause before each model call and tool call
pigeon --debug-http             # save raw requests and SSE streams
pigeon login <provider> | logout <provider>
pigeon config                   # print the merged config and where each value came from
pigeon doctor                   # check keys, provider reachability, SearXNG
pigeon sessions                 # list sessions for this directory
pigeon inspect <session>        # turn-by-turn timeline
pigeon replay <session>         # show a saved session in the TUI
```

Headless mode cannot ask questions: a call that would need a prompt is denied (and the model is told why) unless the mode or a saved rule allows it. Example: `pigeon -p "fix the tests" --mode accept-edits` with `allow = ["shell:cargo test*"]`.

In text mode, tool progress goes to stderr and the answer to stdout, so `pigeon -p ... > answer.md` captures only the answer.

Exit codes in headless mode: 0 done, 1 error, 2 refused, 3 max turns reached, 130 cancelled.

---

## 12. Debugging the agent loop

- **Logs:** `tracing` with spans for turn, model call and tool call (ids, provider, latency, tokens, stop reason). Written to `<state_dir>/pigeon/logs/`, never to the screen. Level from `PIGEON_LOG` or `--log-level`.
- **HTTP capture:** `--debug-http` writes `turn-NNN.request.json` and `turn-NNN.sse` next to the session, with keys and auth headers removed.
- **Timeline:** `pigeon inspect` and `pigeon replay` read the session file.
- **`/context`:** shows the next request: system prompt, tool list, message count, estimated tokens.
- **Debug panel (F12):** live `AgentEvent` stream, turn counter, tool timings.
- **Step mode:** `--step` pauses before each model call and tool call: continue, skip, edit input, abort.
- **Tests:** `MockProvider` plays scripted responses; a record/replay provider records a real run once and replays it offline in `cargo test`.
- **Async:** optional `tokio-console` feature.
- **Record and replay from the command line:** `--record <file>` saves each model response's events; `--replay <file>` plays them back instead of calling a model.

---

## 13. Testing

- `cargo fmt --check`, `cargo clippy -- -D warnings`, `cargo test --workspace`.
- Loop tests with `MockProvider`: multiple tool calls per turn, tool errors, invalid JSON, max turns, cancel mid-stream and mid-tool.
- Tool tests in temporary directories: edit uniqueness, gitignore handling, shell timeout, output truncation, paths outside the project.
- Permission matrix: every mode × tool kind × saved rule.
- Adapter tests: recorded SSE fixtures per provider, served by `wiremock`, asserting the assembled blocks.
- End to end: `pigeon -p` against local Ollama ("create hello.rs, compile it, run it"). Paid providers only with the owner's approval.
- CI file for Linux, macOS and Windows (written, not pushed).

---

## 14. Roadmap

| Phase | Adds |
|---|---|
| 1 | This document |
| 2 ✓ | Skills (`skills/*/SKILL.md`, loaded on demand), sub-agents (`agents/*.md`, `task` tool), todo tool, ask-user tool (see 16) |
| 3 ✓ | MCP client (`rmcp`; stdio and streamable HTTP), deferred tool loading, browser control through Playwright MCP or chrome-devtools-mcp (see 17) |
| 4 ✓ | Background processes, LSP diagnostics after edits and the `lsp` tool, debugger (DAP) tool (see 18) |
| 5 ✓ | Images in messages, screenshots, computer use (see 19) |
| 6 ✓ | Memory, hooks, automatic compaction, prompt caching tuning, token budgets and reports (see 20) |
| Tickets ✓ | Approved plans become tickets that sessions work on (see 21) |
| 7 | Sandbox backend for `Executor` (design pending from the owner; microsandbox is the candidate), git worktrees, scheduled runs |

---

## 15. Open questions

1. Sandbox design: the owner means the model of `os-operator/scripts/taskbench` (run freely in a box, approve what leaves it). Platforms and how changes reach the project aren't decided.
2. ~~OpenCode Zen base URL~~: resolved (see 4.2). Auth is a Bearer key per its examples; not yet tested against the live service.
3. Default model when no config exists: implemented as Anthropic if a key is present, otherwise the first model of a running Ollama, otherwise the TUI opens the model picker (headless mode exits with an explanation).

---

## 16. Phase 2 (built 2026-11-28)

Plumbing: each tool call gets `ToolCtx.services` (`AgentServices`): an event sink, the `interactive` flag, the call id, session records the agent writes after the batch, a `UserPrompter` (pigeond) and, for `task` calls only, a `ParentHandle` (provider, tools, permissions, handlers, config, context, model resolver, session path). New events: `Todos`, `Question` (reply channel, not serializable), `QuestionAnswered`, `SubAgent{call_id, agent, model, event}`; all except `Question` round-trip through JSON. Session record `Todos` restores the list on resume.

| Piece | Where | Notes |
|---|---|---|
| `todo_write` | pigeon-tools/todo.rs | Replaces the list; one item in progress. TUI Plan tab + progress line; desktop Plan tab + "n/m tasks" on cards; `AgentInfo.todos`. |
| `ask_user` | pigeon-tools/ask.rs | 2–4 options, multi-select, "Other" text, dismiss. TUI card; pigeond `questions.list/answer`, events `question.added/resolved`; desktop cards in the workspace and Approvals inbox; `pigeon questions`; `--watch` asks in the terminal; `--attach` bridges it. Headless: "no user available". |
| Skills | pigeon-config/skills.rs, pigeon-tools/skill.rs | Folders: project `.pigeon/skills` (nearest first), global Pigeon, project `.claude/skills`, `~/.claude/skills`; first name wins. `[skills] disabled`. Index in the system prompt; `skill` tool returns the body and file list; skill folders are read roots (no outside-project prompt for read-only tools). `/name …` expanded in the TUI and by pigeond (so the desktop, CLI and attach get it). |
| Sub-agents | pigeon-config/subagents.rs, pigeon-tools/task.rs | Definitions from the same four folder kinds (`agents/`), built-ins general/explore/plan, `[subagents.models]`. `task` (kind Read, so calls in one response run in parallel) builds a child `Agent`: own provider via the resolver (falls back to the parent's with a note), tools narrowed and without `task` (one level), parent's permissions and handlers wrapped to label prompts, fresh read set and cwd, transcript in `<session>/tasks/`. Child events wrapped as `SubAgent`; its prompts and questions go to the user unwrapped. Cost of children is added to the agent's cost using the child's model. |
| Desktop | views/skills.rs | Skills screen (project chips, search, on/off, open file) and Sub-agents tab; palette "Skill: …" fills `/name ` into the message box. |

Fixed while building: pigeond could show an agent as Running while it waited on an approval or question (a late "turn started" event overwrote Waiting).

---

## 17. Phase 3: MCP (built 2026-11-28)

New crate `pigeon-mcp` (rmcp 3.12, client features plus a test server binary `pigeon-mcp-test-server`, which is not packaged).

| Piece | Where | Notes |
|---|---|---|
| Discovery | config.rs | Pigeon `[mcp.servers]` (project, then global), then Claude Code: `~/.claude.json` project entry, `.mcp.json`, `~/.claude.json` user servers; first name wins; `[mcp] disabled`, `import_claude`. `${VAR}`, `${VAR:-x}`, `${keychain:name}`. SSE-only servers are listed but not supported (rmcp 3.12 has no SSE client). |
| Hub | hub.rs | One per agent (user's choice). Connects servers in parallel; statuses Connecting/Ready/NeedsAuth/Failed/Disabled; stderr to `<state>/logs/mcp/<server>.log`; `tools/list_changed` refresh. Implements core's new `ToolSource` (runtime tools, prompt section, `ready()` waited before the first request, up to `[mcp] startup_timeout`, default 20 s). |
| Tools | hub.rs `McpTool` | `mcp__<server>__<tool>`; kind Read when `readOnlyHint`, else Execute; per-call timeout (default 120 s, `timeout` per server); content → text, images saved to `<data>/artifacts`. Rules: tool part may end in `*`; "always allow" saves the tool name. |
| Deferred tools | hub.rs `tool_search` | Auto when definitions exceed 10% of the context window; names listed in the system prompt; `select:a,b` or keywords (top 5). |
| Resources and prompts | extras.rs | `list_mcp_resources`, `read_mcp_resource`; `@server:uri` mentions; `/mcp__server__prompt args` (positional; last takes the rest). Expanded by the TUI and by pigeond before the run. |
| Remote and OAuth | http.rs, auth.rs | Streamable HTTP with headers/bearer; 401 → NeedsAuth. OAuth via rmcp `AuthorizationManager`/`AuthorizationSession`, tokens in the OS keychain (`KeychainStore`), callback listener on 127.0.0.1:random. |
| Editing and presets | edit.rs | toml_edit add/remove/disable, comments kept; presets `playwright` and `chrome-devtools` (`npx -y … --isolated`, optional `--headless`). |
| Surfaces | CLI `pigeon mcp …`, TUI `/mcp` + status hint, pigeond `mcp.*` methods + `AgentInfo.mcp` + `mcp.login_done`, desktop MCP screen and agent chips, sub-agents get the parent's MCP tools filtered by their `tools` (`mcp__x__*` allowed). |

Verified live: your gitnexus server's 13 tools listed; Playwright (headless) opened a local page, read it and saved a real screenshot; Chrome DevTools read the page's console. Not verified live: the OAuth browser flow against a hosted server.

---

## 18. Phase 4: background processes, code intelligence, debugger (built 2026-11-28)

| Piece | Where | Notes |
|---|---|---|
| Process table | pigeon-core/process.rs | One per agent (sub-agents share it); ids `bg_1`, `bg_2`, …; output to `<state>/processes/<agent>/<id>.log` plus an in-memory copy. `Executor::spawn_child` starts commands in their own process group; `kill_tree` ends the group. Everything stops with the agent: pigeond stop/archive, TUI exit, end of a headless run (`ToolCtx::stop_background`, which also runs `on_stop` hooks such as the debug session). |
| Shell changes | pigeon-tools/shell.rs | `run_in_background: true` returns at once with the id. A foreground command that reaches its timeout moves to the background instead of being killed; so does one the user moves with Ctrl+B (`Proc::wait_or_detach`, `ProcessTable::detach`, `processes.background` in pigeond). |
| Finish notices | process.rs, agent.rs | A background command that ends on its own is reported once to the main agent as `Block::Notice` (exit code, last 2,000 characters): with the next tool results, before the turn ends, or with the user's next message. When the agent is idle the TUI or pigeond starts it again (`ProcessTable::should_wake`, `Agent::run_finished_commands`), but not after an interruption or error, or after 10 such turns in a row. Not reported: stopped commands, and ones whose end was read with `process_output`. A notice is never the user's words: auto mode's check, titles and turn counts skip it. |
| Process tools | pigeon-tools/processes.rs | `process_output {id, all?, filter?}` (new output since the last read, status, exit code), `process_stop {id}`, `process_list`; none ask (the agent started the processes). `AgentEvent::Process`. |
| LSP client | pigeon-lsp | Content-Length framing (`framing.rs`, shared with DAP); `LspClient` (initialize, didOpen/didChange/didSave, `workspace/configuration` answered from settings, publishDiagnostics with per-file generations). `LspHub`: built-in servers rust-analyzer, typescript-language-server, pyright, gopls, clangd plus `[lsp.servers.<name>]`; started on first use per file type; up to 3 restarts. |
| Diagnostics after edits | `CodeIntel::after_write` | `write_file`/`edit_file` wait for the server's report (until it settles; longer while a new server indexes, `[lsp] diagnostics_wait_ms`, default 1500) and append new problems (first 20) or "No problems left". `AgentEvent::Diagnostics`. |
| `lsp` tool | pigeon-lsp/tool.rs | Read kind. definition, references, hover, document_symbols, workspace_symbols, implementation, incoming_calls, outgoing_calls, diagnostics. 1-based line plus `symbol` (name on that line) or `character`. Retries once while a new server is still indexing. |
| Installs | pigeon-lsp/install.rs, pigeon-dap/presets.rs | A missing server or debugger is offered once per session as a question under the tool step ("Install" / "Not now"); the command shown is run as a visible process (10 min limit). Commands with sudo, doas, su, pkexec or runas are refused. `pigeon lsp status`, `pigeon lsp install <name>`. |
| DAP client | pigeon-dap/session.rs | stdio or TCP; initialize → launch (its response may come after configurationDone, as with debugpy) → `initialized` → breakpoints → exception filters → configurationDone. Reverse requests: `startDebugging` opens a child connection and configures it (js-debug), `runInTerminal` starts the program directly. Adapters run in their own session (`setsid`) so a debuggee can't take the terminal from the TUI; stop disconnects with `terminateDebuggee` and kills the adapter's process group. Errors use `body.error.format` when given. |
| Debuggers | pigeon-dap/presets.rs | Python: debugpy (the user's interpreter if it has debugpy, else a venv in `<data>/adapters/debugpy`; `python` launch argument = the project's venv or python3). Go: Delve `dlv dap --listen=127.0.0.1:0`, `outputMode: remote`; installs the Delve release made for the installed Go (`v1.<minor+2>`, else latest). Rust/C/C++: CodeLLDB from `<data>/adapters/codelldb` (stdio), else `lldb-dap` on PATH; Cargo projects are built first (`cargo build --message-format=json-render-diagnostics`) and the executable is debugged; `bin` picks one of several. JS/TS: js-debug `dapDebugServer.js` (TCP, child sessions), `pwa-node`. Evaluate uses `watch` for LLDB (its REPL runs debugger commands). |
| `debug` tool | pigeon-dap/tool.rs | Actions launch, set_breakpoints, continue, next, step_in, step_out, pause, wait, stack, variables, evaluate, stop. New `Tool::kind_for`: launch is Execute (asks; "always allow" saves `launch <program>`), the rest are Read. Each step reports location, the source line, the stack, locals and new program output; an exited program ends the session. Main agent only. `DebugSlot` keeps the session and the last `DebugInfo`. |
| Surfaces | TUI, desktop, pigeond | TUI tabs Processes, Problems, Debug (opens when a session starts; code around the stopped line, stack, variables), status bar counts, `/tasks [stop ID]`, `/debug [stop]` (the Events tab moved to `/events`). Desktop: Processes (Stop, tail), Problems and Debug (Stop) in the agent workspace; error count and "debugging" on board cards. pigeond: `AgentInfo.processes/problems/debug`, `processes.output`, `processes.stop`, `debug.stop`. |

Tests: a fake language server and a fake debug adapter (both test-only binaries, stdio; the adapter also speaks TCP with a js-debug-style child session), plus tests against the real debugpy 1.8, Delve 1.26, js-debug 1.140 and CodeLLDB 1.12 that are skipped when they aren't installed.

Verified live in the TUI with qwen-plus: a background HTTP server started, read and stopped; rust-analyzer installed through the question card, a type error reported after an edit, and `lsp definition` found the function; a Python off-by-one bug found by stopping at a breakpoint and reading the variables, then `/debug stop`.

Fixed while building: the install question was not shown in the TUI (its id matched no step); diagnostics arrived as an empty list first and the real list later; a debuggee took over the terminal's foreground process group and the TUI stopped receiving keys.

---

## 19. Phase 5: images and computer use (built 2026-11-28)

| Piece | Where | Notes |
|---|---|---|
| Image block | pigeon-core/message.rs, image.rs | `Block::Image(ImageRef)` and `images` on `Block::ToolResult` / `ToolOutput` (serde defaults: old sessions parse, results without images serialize as before). `ImageStore` normalizes (long edge 1568, about 1.15 MP; PNG, or JPEG q85 above 1 MB without alpha) and stores by content hash in `<data>/images`; sessions keep only the path. Context estimate: w·h/750 tokens. |
| Pruning | agent.rs `prune_images` | Requests keep the newest `[images] keep_recent` images (default 5); older ones become `[image removed to save context: <path>]`. |
| Vision | pigeon-providers/vision.rs, pigeon-config `model_vision` | `[models."p:m"] vision`, then a name table (Claude, Gemini, GPT-4o/4.1/5, o3/o4, *-vl-*, llava, pixtral, gemma3/4, llama4, …; known text-only families), then Ollama `/api/show` capabilities; unknown means no. Without vision, a message with images is refused (`AgentEvent::Error`) and tool images are replaced by a note. Re-checked on model switch. |
| Providers | anthropic.rs, openai_compat.rs, gemini.rs | Anthropic `image` blocks (also inside `tool_result.content`); OpenAI-style content arrays with data URLs, tool-result images in a user message after the tool messages; Gemini `inlineData` parts (after the `functionResponse`). A missing file becomes `[image missing: path]`. |
| Getting images in | fs.rs, pigeon-mcp, TUI, desktop, protocol | `read_file` returns image files as images; MCP image content reaches the model (still saved to `<data>/artifacts`). TUI: Ctrl+V clipboard image (arboard), pasted/dropped image paths, `@image.png`, prompt title lists `[Image #n w×h]`, Backspace in an empty prompt removes the last. Desktop: paste, drop, Attach image, chips, timeline thumbnails (click opens). `agents.send {images: [{path}|{data}]}`; `pigeon sessions send --image`. |
| Backends | pigeon-computer | Picked at runtime, no settings. Wayland: screenshot portal (ashpd, non-interactive; the file it writes is read and removed) + kernel uinput device (absolute pointer, wheel, keys; US-layout typing; any compositor; cursor position can't be read). X11: X server GetImage + enigo (x11rb). macOS/Windows: xcap (primary monitor) + enigo. On Linux xcap isn't used: it needs PipeWire headers. Without uinput access, the tool explains the udev rule; Pigeon never runs sudo. |
| `computer` tool | pigeon-computer/tool.rs | screenshot, zoom (full-resolution crop), cursor_position, wait, mouse_move, left/right/middle/double/triple_click (with modifiers), left_click_drag, scroll, type, key, hold_key. Coordinates are screenshot pixels mapped to the screen (scale from the store, clamped). Input actions return a fresh screenshot after `[desktop] settle_ms` (default 500). Main agent only. `[desktop] enabled = false` removes it. |
| Permissions | permission.rs | `ToolKind::Observe` / `ToolKind::Control` through `Tool::kind_for`. Per-mode table checked before bypass so every cell is configurable (`[desktop.permissions] <mode> = { screenshot, input }`, values allow/ask/once/deny). Defaults: default ask/ask, accept-edits allow/once, plan allow/deny, bypass allow/allow. "Allow for this session" grants the kind for the session; "once" grants after the first approval. Deny rules still apply. |
| Safety | tool.rs, TUI, desktop, pigeond | If the cursor moved since Pigeon's last action (backends that can read it), control stops, held keys are released and the input grant is withdrawn. `AgentEvent::Computer {state, backend, action}`: TUI status bar ("controlling your computer · Esc stops"), desktop banner with Stop (`computer.stop`), "controlling computer" on board cards, an OS notification when control starts; `AgentInfo.computer`. Esc/Stop cancels the turn and releases keys. Screenshots stay in `<data>/images` for review. |

Tests: image normalization and dedup, pruning, refusal without vision, old-session compatibility, provider request JSON for all three families, `read_file` and MCP images, TUI paste-path detection; the computer tool against a fake desktop (coordinate mapping, clicks with modifiers, keys, typing, scroll, drag, zoom, takeover) and the permission table for every mode through the agent loop.

Not verified: live screenshots and input on a real screen; macOS and Windows backends (not compiled here); a vision model live.

---

## 20. Phase 6: compaction, caching, memory, hooks, budgets (built 2026-11-28)

| Piece | Where | Notes |
|---|---|---|
| Context windows | pigeon-providers/limits.rs, pigeon-config `model_context_window` | `[models."p:m"] context_window`, then the provider (Ollama: the server's effective `num_ctx`, 4096 by default; Gemini `inputTokenLimit`; OpenAI-style `context_length` / `max_input_tokens`), then a table, then 128k (a guess: warned once per model, shown as `~` in the TUI meter, lowered when the provider rejects a request as too long). Compaction that frees too little is held off (to 95% of a known window, or until an overflow error for a guess) instead of repeating every step. Remembered so `pricing::context_window` (TUI meter, MCP deferral) sees it; refreshed on model switch. |
| Compaction | pigeon-core/compact.rs, `Agent::compact` | Before each model call at `[compaction] threshold` (0.85) of the window, and once after a context-length error. Keeps the last `keep_recent_turns` (2) user turns; within one long turn, the last steps (never splitting a call from its result). The summary request uses the normal system prompt and tools (cached prefix reused) plus a summary prompt; the text is not streamed to the UI. The summary goes in front of the kept messages with the list of files read (the read set is cleared, so they are re-read before edits). Session record `Compact { messages }` replaces history on load. `AgentEvent::Compacted`; `/compact [instructions]`, `agents.compact`, a desktop Compact button. A failed automatic attempt isn't retried until the conversation grows. |
| Prompt caching | agent.rs `prune_images`, anthropic.rs | Image pruning moves in steps of keep/2 so old messages stay identical; `[providers.<name>] cache_ttl = "1h"` (Anthropic); `/context` shows the session's cache-hit rate. Anthropic already had tool, system and automatic conversation caching. |
| Memory | pigeon-core/memory.rs, pigeon-tools/memory.rs | Project folder `<data>/memory/<project key>`, global `<config>/memory`; one file per memory (frontmatter name, description, type user/feedback/project/reference) and a `MEMORY.md` index (one line per memory). Both indexes (200 lines each) and guidance go into the system prompt; the folders are read roots. `memory` tool (save/read/delete/list; Read kind). `# note`: TUI asks project memory / global memory / PIGEON.md, saves without a model call and tells the running conversation; desktop saves to project memory. `/memory`, `pigeon memory list|show|add|rm`, `memory.list/add/delete`, desktop Memory tab. Instruction files also load `~/.claude/CLAUDE.md`; `@path` imports (relative or `~/`, 5 levels, once each, not in code blocks). |
| Hooks | pigeon-core/hooks.rs (interface), pigeon-hooks | Claude Code's events, stdin JSON (session_id, transcript_path, cwd, permission_mode, hook_event_name + event fields), exit codes (2 blocks, others are non-blocking errors) and JSON output (`decision`, `reason`, `continue`/`stopReason`, `hookSpecificOutput.permissionDecision` deny > ask > allow, `additionalContext`). Plain stdout is context for UserPromptSubmit and SessionStart. Sources: Pigeon's global config `[[hooks.<Event>]]`, the project's `.pigeon/config.toml` and `.pigeon/hooks.json`, and with `[hooks] import_claude = true` Claude Code's `~/.claude/settings.json` and project `.claude/settings{,.local}.json`. Project hooks run only after `pigeon hooks trust` (fingerprint per project in `<state>/trusted-hooks.json`; editing them ends the trust). Matchers are anchored regexes matched against Pigeon or Claude tool names; Claude-sourced hooks get Claude tool names and `file_path`. Wiring: UserPromptSubmit before the prompt is added (block or context); PreToolUse before the permission check (allow skips the prompt, ask forces it, deny refuses; deny rules still win); PostToolUse appends to the result; Stop/SubagentStop can continue the agent (3 times at most); PreCompact; SessionStart output goes into the system prompt; SessionEnd at TUI exit, headless end, archive; Notification on permission prompts. Sub-agents run the parent's hooks. `AgentEvent::Hook`; blocks and failures shown in the TUI and desktop; `pigeon hooks list|trust|test`. |
| Budgets | pigeon-core/budget.rs, pigeon-config/usage.rs | Tokens = input + output + cache writes + cache reads/10. `[budget] per_session` (alias `per_agent`), `daily` ("2M", "500k" or numbers). Checked before each model call: a warning at 80%, at 100% the turn stops with a clear error (pigeond marks the agent Stopped). Every process appends one JSON line per usage event to `<state>/usage/YYYY-MM-DD.jsonl`, so the daily budget covers all agents. `/budget [tokens]` shows them and changes the agent's for the session. |
| Reports, no dollars | CLI, TUI, desktop | `pigeon usage [--by day|project|model|session] [--days N]`; `usage.report` in pigeond; a desktop Usage screen (by day, project, model; cache hit). Dollar amounts are hidden everywhere for now: the TUI status bar shows tokens, `/cost` (alias `/usage`) shows tokens and cache share, the desktop shows "Tokens today" and tokens per agent, `pigeon daemon status` and `pigeon sessions` show tokens. The price table stays in pigeon-config for later. |

Verified live with qwen-plus: compaction mid-task (20k window, threshold 0.5) kept a fact that existed only in the summary; memories saved by the CLI were used by a new session and the agent saved one itself; a PreToolUse hook blocked `rm -rf` and a Stop hook made the agent list files before finishing; a 6k per-agent budget stopped the run, and `pigeon usage` reported it.

---

## 21. Tickets (built 2026-11-29)

Plan: `docs/plans/tickets-plan.md`.

| Piece | Where | Notes |
|---|---|---|
| Plans | pigeon-core/plan.rs, pigeon-tools/plan.rs, `Agent::offer_plan` | `submit_plan` (Plan only mode and the `plan` sub-agent): title, complete plan, steps with key, details, files, `depends_on`, blockers, acceptance, sub-steps. Checked (keys, cycles, paths inside the project); always ends in a verification step after everything. A checklist or plan-mode `todo_write` becomes a plan too, one step after another. Offered only when a turn ends normally and the agent didn't go on to do the work. The id stays while it's discussed, the revision grows; `Record::Plan` / `PlanApproved`. |
| Store | pigeon-tickets | SQLite `<data>/tickets.db`, written by pigeond only. Main ticket (complete plan), step tickets, sub-step tickets, numbered per project. Stored: open, starting, running, needs_you, done, cancelled. Blocked and Ready are worked out. A cancelled step counts as not needed. |
| Approval | pigeond `tickets.approve` | Names id and revision; refused while the session works. Nothing exists before it. |
| Scheduler | pigeon-daemon/scheduler.rs | One session per step. Starts when dependencies are done, no blocker is open, files don't overlap a running ticket's (none listed = runs alone, and isn't starved) and fewer than 3 run in the project. Claim with a run id, create the session, link it, then send. |
| Done | `ticket_settled` | Only when the turn ended normally, nothing is queued, every sub-step was reported with `ticket_update` and the run is current. Otherwise Needs you, with the reason; nothing that depends on it starts. Sessions that forget are reminded, then get a turn in which `ticket_update` is the only tool. `AgentStatus::Done` isn't used: it covers cut-off answers too. |
| A ticket's session | `instructions` | In the system prompt, so compaction keeps it. Mode (ask first or accept edits) and model are fixed on the run, also on resume; never bypass. No install offers, no background commands. Writing to the session continues a ticket that needs the user. |
| Safety in one folder | `FileClaims`, `command_lock` in `ToolCtx` | `write_file`/`edit_file` refuse a file another running ticket has (by where the path leads); a free one is claimed until the run ends. Commands of ticket sessions run one at a time per project, locked after approval. |
| Surfaces | desktop Tickets board and plan card, TUI `/plan` `/tickets`, `pigeon tickets` | |

Limits: a shell command can still change any file, and a build can see another step's half-finished work (worktrees or the sandbox would fix that). Whether a sub-step is really finished is the session's own word; the verification step is the check on it.

Verified live with qwen-plus: planning with correct dependencies, approval in the TUI, and a four-step plan worked through in parallel to a working result. qwen-plus sometimes writes its report as text instead of calling the tool; when the reminders don't help the ticket waits for the user. Not verified: the board in the running desktop app; macOS and Windows.
