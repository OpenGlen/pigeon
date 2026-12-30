<p align="center">
  <img src="packaging/icons/pigeon.svg" width="120" alt="Pigeon icon">
</p>

<h1 align="center">Pigeon</h1>

<p align="center">An open coding agent that works with any model, in the terminal and on the desktop. Written in Rust.</p>

![Pigeon in the terminal: it reads a file, fixes a crash, runs the tests and reports back](docs/images/tui.png)

Pigeon reads and edits files, runs commands, searches code and the web, and asks before it changes anything. It works with Anthropic, Google Gemini, OpenAI, Ollama, OpenRouter, Alibaba DashScope (Qwen), OpenCode Zen, and any OpenAI-compatible endpoint. You can switch models in the middle of a conversation.

- **You decide what runs.** Five permission modes, from asking about everything to Auto, where a model check runs safe steps and asks you about the rest.
- **Plans become tickets.** Approve a plan and sessions work through its steps, up to three at a time.
- **Made to extend.** Skills, sub-agents, MCP servers, hooks and memory, including the ones you already have for Claude Code.
- **Knows your code.** Language servers report errors after each edit, and a debugger the agent can drive.

This is an early release. See [docs/DESIGN.md](docs/DESIGN.md) for the full design.

| Auto mode asks before a risky step | The desktop app, with a session's changes |
|---|---|
| ![A deploy command waiting for approval, with the reason](docs/images/tui-auto.png) | ![A desktop session with its steps and the changed file beside it](docs/images/desktop-session.png) |

![The ticket board in the desktop app, with blocked, running and finished steps](docs/images/desktop-tickets.png)

*Screenshots use sample projects and scripted replies.*

## Install

### Packages

Download the file for your system from the [latest release](https://github.com/OpenGlen/pigeon/releases/latest). Each one has the terminal app (`pigeon`), the desktop app (`pigeon-desktop`) and the background service (`pigeond`).

**Debian and Ubuntu** (`.deb`, x86_64):

```sh
sudo apt install ./pigeon_*.deb
```

**Other Linux** (`.AppImage`, x86_64):

```sh
chmod +x Pigeon-*.AppImage
./Pigeon-*.AppImage            # the desktop app
./Pigeon-*.AppImage pigeon     # the terminal app
```

**macOS** (`.dmg`, Apple Silicon): open it and drag Pigeon into Applications. The app isn't notarized yet, so macOS blocks it the first time: allow it under System Settings › Privacy & Security › Open Anyway. To use `pigeon` in a terminal:

```sh
sudo ln -s /Applications/Pigeon.app/Contents/MacOS/pigeon /usr/local/bin/pigeon
```

**Windows** (`.msi`): run the installer, then open a new terminal. It isn't signed yet, so SmartScreen may warn you.

### From source

Requires Rust 1.88 or newer.

```sh
git clone https://github.com/OpenGlen/pigeon
cd pigeon
cargo install --path crates/pigeon-cli       # pigeon, the terminal app
cargo install --path crates/pigeon-daemon    # pigeond, for background sessions
```

For the desktop app, see [Desktop app](#desktop-app-preview).

## Use it

**1. Connect a model.** Either store an API key, or run a model on your own computer with [Ollama](https://ollama.com):

```sh
pigeon login anthropic                   # the key goes into your system's keychain
pigeon doctor                            # check keys, providers and web search
```

**2. Start it in your project:**

```sh
cd your-project
pigeon                                   # or: pigeon --model ollama:gemma4:e4b
```

With no configuration, Pigeon uses Anthropic's `claude-opus-5-5` when a key is available, otherwise the first model of a running local Ollama, otherwise it asks you to pick one.

**3. Say what you want,** for example `The login test fails. Find out why and fix it.` Pigeon shows each step, and asks before it edits a file or runs a command.

**4. Get to know these keys:**

| Key | What it does |
|---|---|
| `Shift+Tab` | Change the permission mode: Ask first, Accept edits, Auto, Plan only |
| `@` | Attach a file |
| `/` | Commands, such as `/model`, `/skills` and `/resume` |
| `Ctrl+P` | Switch models |
| `Ctrl+B` | Let a long command go on in the background |
| `Ctrl+O` | See the last step in full |
| `Esc` | Interrupt |
| `?` | Every key |

**Without the interface,** for scripts and quick questions:

```sh
pigeon -p "run the tests and fix any failure" --mode accept-edits
pigeon --continue                        # go on with the last session here
```

## Models

Models are named `provider:model`.

| Provider | Example | Key |
|---|---|---|
| `anthropic` | `anthropic:claude-opus-5-5` | `ANTHROPIC_API_KEY` or `pigeon login anthropic` |
| `gemini` | `gemini:<model-id>` | `GEMINI_API_KEY` / `GOOGLE_API_KEY` |
| `openai` | `openai:<model-id>` | `OPENAI_API_KEY` |
| `ollama` | `ollama:gemma4:e4b` | none (local) |
| `openrouter` | `openrouter:qwen/qwen3-coder` | `OPENROUTER_API_KEY` |
| `dashscope` | `dashscope:qwen-plus` | `DASHSCOPE_API_KEY` |
| `opencode-zen` | `opencode-zen:<model-id>` | `OPENCODE_API_KEY` |
| custom | `my-vllm:<model-id>` | set `key_env` in config |

Environment variables take precedence over keys stored with `pigeon login`. Press `Ctrl+P` in the TUI to see every provider, whether its key was found, and its models.

## Configuration

Global: `~/.config/pigeon/config.toml` on Linux; the platform's usual config folder on macOS and Windows (`pigeon config` prints the exact paths). Project: `.pigeon/config.toml`, merged over the global file. `pigeon config` prints the merged result.

```toml
model = "anthropic:claude-opus-5-5"
mode = "default"            # default, accept-edits, auto, plan, bypass
theme = "pigeon-dark"       # pigeon-dark, pigeon-light, high-contrast, dusk, or a custom theme
mouse = true                # false: no mouse capture, use the terminal's own text selection

[providers.anthropic]
effort = "high"

[providers.dashscope]       # workspace-specific endpoint
base_url = "https://<WorkspaceId>.ap-southeast-1.maas.aliyuncs.com/compatible-mode/v1"

[providers.my-vllm]         # any OpenAI-compatible server
kind = "openai_compat"
base_url = "http://gpu-box:8000/v1"
key_env = "MY_VLLM_KEY"

[web_search]
searxng_url = "http://localhost:8888"   # SearXNG with the json format enabled

[permissions]
allow = ["shell:cargo test*", "web_fetch:docs.rs"]
deny  = ["shell:rm -rf*", "shell:git push*"]
```

Pigeon also reads instruction files into its system prompt: `~/.config/pigeon/PIGEON.md`, then `PIGEON.md`, `AGENTS.md` and `CLAUDE.md` in every directory from the filesystem root down to the working directory.

## Tools

| Tool | What it does | Asks in default mode |
|---|---|---|
| `read_file` | Read a file with line numbers | no |
| `glob` | Find files by pattern (respects .gitignore) | no |
| `grep` | Search contents with a regex (ripgrep engine) | no |
| `write_file` | Create or replace a file | yes, shows a diff |
| `edit_file` | Replace exact text in a file | yes, shows a diff |
| `shell` | Run a command (bash/sh, PowerShell on Windows) | yes |
| `web_fetch` | Fetch a page as Markdown | yes |
| `web_search` | Search through your SearXNG instance | yes |
| `submit_plan` | Hand over a finished plan for approval (Plan only mode) | no |
| `todo_write` | Keep a task list you can see (Plan tab) | no |
| `ask_user` | Ask you a question with 2–4 options (or your own answer) | no |
| `skill` | Load a skill's instructions | no |
| `task` | Start a sub-agent and return its report | no (what it does asks as usual) |
| `process_output`, `process_stop`, `process_list` | Read, stop and list commands running in the background | no |
| `lsp` | Ask the language server: definition, references, hover, symbols, implementations, callers and callees, current problems | no |
| `debug` | Run a program under a debugger: breakpoints, stepping, variables, expressions | launching asks; stepping and inspecting don't |
| `computer` | Screenshots, mouse and keyboard (computer use) | depends on the mode (see below) |

Anything outside the project directory always asks, except in bypass mode. Files inside skill folders can be read without asking.

## Skills and sub-agents

**Skills** are folders with a `SKILL.md` (a `name` and `description` header, then instructions; the same format as Claude Code). Pigeon looks in `<project>/.pigeon/skills`, `~/.config/pigeon/skills`, `<project>/.claude/skills` and `~/.claude/skills`, in that order; the first skill with a name wins. Agents see the list and load one with the `skill` tool when a task matches, and you can start one yourself with `/name …` in the TUI or the desktop app. `/skills` in the TUI lists them, starts one and switches them on or off; `pigeon skills` lists them; `pigeon skills disable <name>` turns one off.

**Tickets.** Plan something in Plan only mode; when the plan is ready, approve it to create tickets: one with the complete plan, one per step and one per sub-step, with what depends on what and what's blocked. Start them and sessions work through the steps, up to three at a time when they change different files; `pigeon approvals` shows what they ask. A ticket that didn't clearly finish waits for you. See them in the desktop app (Tickets), in the TUI (`/plan`, `/tickets`) or with:

```sh
pigeon tickets                        # this project's tickets
pigeon tickets show 1                 # the complete plan
pigeon tickets start 1 --accept-edits # work on it
pigeon tickets pause 1 --stop
```

**Project trust.** A project's own `.pigeon/config.toml` and `.mcp.json` can only make Pigeon stricter until you trust them (`pigeon trust`). Changing them ends the trust.

**Sub-agents** run inside the agent that starts them (the `task` tool): their steps show nested under the task step, several run in parallel, and their final answer is the tool result. Built in: `general` (same tools), `explore` and `plan` (read-only). `plan` always answers with a checklist where each step has a sub-checklist of its concrete changes, and that checklist becomes the session's task list (the Plan panel), sub-items included. `todo_write` items can have `subtasks` too. Add your own as `<name>.md` in `.pigeon/agents` or `~/.config/pigeon/agents` (header: `name`, `description`, `tools`, `model`; body: extra instructions). Claude Code's `.claude/agents` files work too: tool names like `Read`/`Bash` and models like `sonnet` are mapped. Sub-agents follow the same permission mode and rules as their parent; their prompts are labelled with their name. Give one a cheaper model with:

```toml
[subagents.models]
explore = "ollama:qwen3:8b"
```

`pigeon subagents` lists them.

## MCP servers

Agents can use tools from [MCP](https://modelcontextprotocol.io) servers: local programs (stdio) and remote services (streamable HTTP, with headers or an OAuth sign-in).

```sh
pigeon mcp add-preset playwright           # browser control (also: chrome-devtools; --headless)
pigeon mcp add github --url https://api.githubcopilot.com/mcp/ --oauth
pigeon mcp login github                    # opens your browser; the token goes to the system keychain
pigeon mcp add fs -- npx -y @modelcontextprotocol/server-filesystem ~/work
pigeon mcp list | test NAME | tools | disable NAME | logs NAME
```

Servers come from `[mcp.servers.<name>]` in Pigeon's config (global or `.pigeon/config.toml`) and, read-only, from Claude Code's `~/.claude.json` and `.mcp.json` (turn that off with `[mcp] import_claude = false`). Strings can use `${VAR}`, `${VAR:-default}` and `${keychain:name}`. Each agent starts its own servers.

- Tools appear as `mcp__<server>__<tool>`. Tools the server marks read-only run without asking; the rest ask, and "always allow" saves a rule such as `mcp__github__get_issue` (or `mcp__github__*` for a whole server).
- When MCP tool definitions would take more than about 10% of the model's context window, they are loaded on demand with `tool_search` (`[mcp] tool_search = "auto" | "always" | "never"`).
- Resources: `@server:uri` in a message attaches one; agents can also list and read them. Server prompts are `/mcp__server__prompt args` commands. Servers' own instructions go into the system prompt.
- In the TUI, `/mcp` shows server status (`/mcp retry NAME`, `/mcp login NAME`). The desktop app has an MCP screen for all of this.

**Questions**: when an agent asks you something (`ask_user`), answer in the TUI, the desktop app, `pigeon sessions new --watch`, or with `pigeon questions answer <id> <number|label|text>`. In headless runs (`pigeon -p`) the agent is told no one is there and decides itself.

## Background commands, code intelligence and debugging

**Background commands.** Agents start dev servers, watchers and long builds with `shell` and `run_in_background`, then read their output with `process_output` and end them with `process_stop`. A command that runs past its timeout moves to the background instead of being killed. `Ctrl+B` moves the one that is running there right away. When a background command ends, the agent is told its exit code and last output, and goes on by itself if it was idle (not after you interrupted it, and at most 10 times without a message from you). `pigeond` doesn't quit for being idle while one is running. They all stop when the agent stops, is archived, or the TUI exits. See them in the TUI's Processes tab (`/tasks`, `/tasks stop bg_1`) or the desktop app's Running tab.

**Language servers.** After every `write_file` or `edit_file`, the language server's new errors and warnings are added to the result, so the agent sees a type error right after making it. The `lsp` tool answers code-navigation questions. Built in: rust-analyzer (`.rs`), typescript-language-server (`.ts`, `.tsx`, `.js`, `.jsx`), pyright (`.py`), gopls (`.go`) and clangd (`.c`, `.cpp`, `.h`). When one is missing, Pigeon asks once whether to install it and shows the exact command (never with sudo). `pigeon lsp status` lists them; `pigeon lsp install rust-analyzer` installs one. Add or change servers:

```toml
[lsp]
diagnostics_wait_ms = 1500   # how long an edit waits for the server's report
disabled = ["clangd"]

[lsp.servers.zls]
command = "zls"
extensions = { ".zig" = "zig" }
```

**Debugger.** With the `debug` tool, an agent sets breakpoints, launches the program, steps through it and reads variables and expressions. You watch in the Debug tab (TUI) or panel (desktop) and can stop it (`/debug stop`, or Stop). Supported: Python (debugpy), Go (Delve), Rust, C and C++ (CodeLLDB, or `lldb-dap` if it's on your PATH; Cargo projects are built first) and JavaScript/TypeScript on Node (js-debug). Missing debuggers are offered for install the same way: debugpy into a venv, CodeLLDB and js-debug from their GitHub releases (all three under `~/.local/share/pigeon/adapters`), and Delve with `go install`.

## Images

Models that can see images get them wherever they come from:
- **TUI:** paste one with Ctrl+V, drop or paste an image file's path, or mention it with `@shot.png`. Attached images are listed above the prompt; Backspace in an empty prompt removes the last one.
- **Desktop app:** paste, drag and drop, or use the + button (it also attaches other files).
- **CLI:** `pigeon sessions send <id> "what's wrong here?" --image shot.png`.
- **Agents themselves:** `read_file` shows image files as images, and screenshots from MCP tools (Playwright, Chrome DevTools) reach the model too.

Images are scaled down to sizes models accept and kept in `~/.local/share/pigeon/images`. Only the newest five stay in each request (`[images] keep_recent`).

Pigeon tells you when the current model can't read images. If it guesses wrong:

```toml
[models."ollama:my-vision-model"]
vision = true
```

## Computer use

With the `computer` tool, an agent takes screenshots and uses the mouse and keyboard. It clicks, types, presses shortcuts, scrolls and drags, and checks each step with a new screenshot. While it works, the TUI footer and the desktop app show it (with a Stop button, and a notification when control starts). Esc stops it. If you move the mouse yourself, Pigeon stops, where the system lets it read the cursor (X11, macOS, Windows).

What asks depends on the permission mode:

| Mode | Screenshot | Mouse and keyboard |
|---|---|---|
| default | asks each time ("this session" stops asking) | asks each time |
| accept-edits | no | asks once per session |
| auto | no | asks once per session |
| plan | no | not allowed |
| bypass | no | no |

```toml
[desktop.permissions]
accept_edits = { input = "ask" }   # allow, ask, once, deny
bypass = { input = "once" }

[desktop]
enabled = true                     # false removes the tool
settle_ms = 500                    # wait before the screenshot after an action
```

It works on Linux (X11, and Wayland through the desktop's screenshot portal and a virtual input device), macOS and Windows:
- **macOS:** your terminal needs Screen Recording and Accessibility permission.
- **Linux on Wayland:** typing is limited to US-layout characters, and your user needs access to `/dev/uinput`. Pigeon tells you the one-line udev rule if it's missing.

## Long sessions, memory, hooks and budgets

**Compaction.** Near the model's context limit (85% by default), Pigeon has the model summarize the older part of the conversation and continues from the summary; the full history stays in the session file. Run `/compact` yourself, optionally with what to keep (`/compact keep the error messages`). Pigeon finds each model's context window from the provider; set it yourself with `[models."ollama:my-model"] context_window = 32768`. Settings: `[compaction] auto`, `threshold`, `keep_recent_turns`.

**Memory.** Agents remember things across sessions: your preferences, corrections, project facts. They save them with the `memory` tool into a folder per project and a global one, and see the list in every new session. Start a message with `#` to save a note yourself (`# deploys happen on Thursdays`); Pigeon asks whether it goes to this project's memory, your global memory or PIGEON.md. `/memory` and `pigeon memory list|show|add|rm` manage them; the desktop app has a Memory tab. Instruction files can include others with `@path/to/file.md`, and Claude Code's `~/.claude/CLAUDE.md` is read too.

**Hooks.** Run your own commands on agent events, in Claude Code's format (same events, JSON input, exit code 2 to block, JSON output):

```toml
[[hooks.PreToolUse]]
matcher = "Bash"          # Claude Code's tool names work, as do Pigeon's (shell)
hooks = [{ type = "command", command = "~/bin/check-command.sh" }]

[[hooks.Stop]]           # exit 2 sends the agent back with the message on stderr
hooks = [{ type = "command", command = "cargo test -q >/dev/null 2>&1 || { echo 'Tests fail; fix them before finishing.' >&2; exit 2; }" }]
```

Events: PreToolUse, PostToolUse, UserPromptSubmit, Stop, SubagentStop, PreCompact, SessionStart, SessionEnd, Notification. Hooks that come with a project (`.pigeon/config.toml`, `.pigeon/hooks.json`) run only after you check them and run `pigeon hooks trust` there. Your Claude Code hooks (`~/.claude/settings.json`, `.claude/settings.json`) run too if you set `[hooks] import_claude = true`. `pigeon hooks list` shows every hook and where it comes from; `pigeon hooks test PreToolUse --tool shell --input 'rm -rf /'` tries one.

**Token budgets and usage.** Limit how many tokens agents use:

```toml
[budget]
per_session = "2M"   # one session
daily = "20M"        # all agents together, per day
```

Pigeon warns at 80% and stops at the limit (`/budget 5M` raises this agent's for the session). Cache reads count a tenth. `pigeon usage --by day|project|model|session` reports what was used; the desktop app has a Usage screen. Costs in dollars are hidden for now; the TUI and desktop show tokens.

## Permission modes

`Shift+Tab` cycles default → accept-edits → auto → plan.

| Mode | Reads | File edits | Commands | Web |
|---|---|---|---|---|
| default | run | ask | ask | ask |
| accept-edits | run | run | ask | ask |
| auto | run | run | checked | checked |
| plan | run | blocked | blocked | ask |
| bypass | run | run | run | run |

In **auto** mode, a separate request to the session's model checks each command, web request and MCP action. Clearly safe steps run; for the rest Pigeon asks you and says why. It always asks about paths outside the project, `.git` and settings files, `sudo`, `git push`, deleting folders and similar, and whenever the check is unclear or fails. The check uses tokens and is only as good as the model: it can be wrong, and it isn't a sandbox. With a small local model, prefer accept-edits.

Bypass is only available through `/mode bypass` or `--mode bypass`, and asks you to confirm. Headless mode (`-p`) can't ask, so calls that need approval are denied unless the mode or an allow rule permits them.

## The TUI

One column: the chat, a progress line with the task list, the prompt, and a footer with the mode, model and context. Each step shows its result, diff or first lines of output under it. A side viewer with File, Diff, Output, Plan, Context, Events and other tabs opens on the right when you ask for it (`Ctrl+O` for the last step, `Ctrl+\`). `?` in an empty prompt or `/help` lists every key. Highlights:

- `Enter` sends, `Alt+Enter` / `Ctrl+J` (or `Shift+Enter` where the terminal supports it) adds a line.
- `@` completes file paths and attaches the file; `/` opens the command palette.
- `Ctrl+Z` / `Ctrl+Y` undo and redo, `Shift`+arrows select, `Ctrl+E` expands collapsed pastes.
- `Alt+1/2/3` focus chat, viewer, prompt. `Ctrl+\` shows or hides the viewer.
- Mouse wheel or `PgUp`/`PgDn` scrolls the chat or the viewer; click a panel to focus it.
- **Copying:** drag over text in the chat or viewer and it is copied when you let go. `/copy` copies the last reply; `y` copies the selected tool's output (chat) or the whole tab without line numbers (viewer). Linux uses `wl-copy`, `xclip` or `xsel`; macOS `pbcopy`. Pigeon also sends OSC 52, so copying works over SSH in terminals that support it. Prefer your terminal's own selection? Set `mouse = false` in config.toml.
- `Ctrl+B` lets the command the agent is waiting for go on in the background (in tmux, press it twice).
- `Esc` interrupts the agent. `Ctrl+C` twice quits.

Custom themes go in `~/.config/pigeon/themes/<name>.toml` with any of `bg`, `panel`, `border`, `fg`, `dim`, `accent`, `accent2`, `ok`, `warn`, `error`, `diff_add_bg`, `diff_add_fg`, `diff_del_bg`, `diff_del_fg`, `selection`, `status_bg` (hex colors) and `syntax` (a syntect theme name).

## Sessions and debugging

Every conversation is saved as JSONL under Pigeon's data directory.

```sh
pigeon sessions                 # running sessions, then saved ones in this directory
pigeon sessions saved           # only the saved ones
pigeon inspect <id>             # turn-by-turn timeline
pigeon replay <id>              # open it read-only in the TUI
pigeon --debug-http             # save raw requests and responses next to the session (no keys)
pigeon --step                   # pause before every model call and tool call
pigeon -p "..." --output stream-json   # every agent event as a JSON line
PIGEON_LOG=debug pigeon         # verbose log file (never printed to the screen)
```

In the TUI, `F12` opens the Events tab and `/context` shows what the next request will contain. `--record <file>` saves model responses and `--replay <file>` plays them back offline (useful for bug reports and tests). Build with `--features tokio-console` to inspect async tasks.

`PIGEON_HOME=<dir>` keeps all config, sessions and logs under one directory.

## Background sessions (`pigeond`)

`pigeond` runs sessions in the background, several at once, so they keep working after you close a window. Pigeon Desktop uses it; you can drive it from the command line too:

```sh
cargo install --path crates/pigeon-daemon     # installs pigeond next to pigeon
pigeon sessions new "add tests for the parser" --watch   # starts pigeond if needed
pigeon sessions                                 # what's running, then saved sessions here
pigeon approvals                              # requests no rule covers
pigeon approvals answer <id> once|project|global|deny [--note "use pnpm instead"]
pigeon sessions send <id> "also update the README"
pigeon sessions stop|archive|history|watch|model|mode <id> …
pigeon daemon status | stop | logs
```

`pigeon agents …` still works as another name for `pigeon sessions …`.

- Sessions in the same folder can't overwrite each other's edits: an edit is refused if the file changed since that session read it, and writes to one file wait their turn.
- "project" and "global" answers save an allow rule in `.pigeon/config.toml` or your global `config.toml`.
- It listens on a local socket only (`$XDG_RUNTIME_DIR/pigeon/pigeond.sock`, or a named pipe on Windows), and exits after 10 idle minutes (`[daemon] idle_minutes`, 0 = never).
- Spend, tool calls and approval decisions are recorded in `ledger.sqlite` in Pigeon's data folder.

## Desktop app (preview)

`crates/pigeon-gui` is Pigeon Desktop, built with GPUI (see [docs/GUI-PLAN.md](docs/GUI-PLAN.md)). It talks to `pigeond`.

- **Start.** Write a task on the start screen (Ctrl N) and choose its project below the box; **Open folder…** (Ctrl O) adds one. With no project, a session works in your home folder.
- **Sidebar.** Every project's sessions: a blue dot is working, a yellow one asks you something. Open a finished one to read it or continue it. Click a project's name to start a session there.
- **Permission prompts** take the message box's place: **Enter** allows once, **A** always allows it in this project, **Esc** refuses, or say what to do instead. If you were writing a message, it is kept, and the keys do nothing until you click the prompt.
- **Side panel.** Click a step, or the button at the top right, to see the changes, output, plan and background commands. Files, problems, the debugger and sub-agents are under **…**.
- **Background commands.** A running command has a **Run in background** button (Ctrl B): the session goes on without waiting, and hears when the command ends.
- **Skills.** Type `/` to choose one of the project's skills.
- **Attachments.** The **+** button in the composer attaches images or files. Images go to the model as images; small text files go into the message; other files are passed by path.
- **Settings** holds Skills, Sub-agents, Memory, MCP servers, Hooks and Usage (today's numbers and the token reports).

```sh
cargo run -p pigeon-gui --bin pigeon-desktop            # Wayland (default)
cargo run -p pigeon-gui --features x11 --bin pigeon-desktop   # also X11
```

Linux build dependencies (Debian/Ubuntu): `libwayland-dev libfreetype-dev libfontconfig-dev libvulkan-dev`; for X11 also `libxkbcommon-x11-dev libxcb1-dev`.

### Desktop shortcuts

Ctrl K command palette · Ctrl M model picker · Ctrl N new session · Ctrl O open folder · Ctrl 1 start screen · Ctrl 2 approvals · Ctrl , settings · Ctrl . stop session · Ctrl B move the running command to the background · Ctrl = / Ctrl − / Ctrl 0 zoom · Enter / A / Esc answer a permission prompt · Ctrl Q quit.

### Attach the TUI to the service

`pigeon --attach` starts a new session in `pigeond` from the TUI; `pigeon --attach <id>` opens a running one (see `pigeon sessions`). Approvals can be answered in the TUI, the desktop app or with `pigeon approvals answer`. Quitting the TUI leaves the session running.

## Development

```sh
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all
```

Crates: `pigeon-core` (message model, agent loop, permissions, sessions), `pigeon-providers` (adapters), `pigeon-tools` (tools and host executor), `pigeon-config` (config, keys, model resolution), `pigeon-tui`, `pigeon-cli` (the `pigeon` binary).

Building the installers: [packaging/README.md](packaging/README.md).

## License

Licensed under either of [Apache License 2.0](LICENSE-APACHE) or [MIT](LICENSE-MIT), at your option.
