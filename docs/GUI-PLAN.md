# Pigeon Desktop: plan

Status: **plan for review**. Nothing here is built yet.
Mockups: https://claude.ai/artifact/H7bchPETNALtLiNBBBHb89

## 1. Decisions

| Topic | Decision |
|---|---|
| What it is | An agent control center: several agents working at once, an approvals queue, sessions, settings |
| Framework | **GPUI** (Zed's UI framework, Apache-2.0) with **gpui-component** for ready-made widgets. No comparison spike. |
| Where agents run | A background service, **`pigeond`**. The GUI and the TUI are both clients. Agents keep running when the window closes. |
| Concurrent agents in one project | **Same folder.** Pigeon guards against agents overwriting each other's edits (section 5). |
| Order | Build the GUI now for what exists today. MCP and Skills screens are added when Phases 2–3 land. |
| Design | Raycast design language from awesome-design-md, as in the mockups. Copy passes `unslop --deterministic`. |
| Platforms | Linux (Wayland and X11, tested on COSMIC), macOS, Windows |

## 2. Why GPUI

GPUI is the framework Zed is built on, so it already handles the hard parts of this app at production scale: fast text rendering, a real editor, long virtualized lists, and keyboard-first UIs. gpui-component adds 60+ styled widgets, including a Tree-sitter code editor, virtualized tables and lists, dock layouts and accessibility roles.

How it compared:

| | GPUI | iced 0.14 | Slint 1.19 | egui 0.37 |
|---|---|---|---|---|
| Built for editor-like apps | yes (Zed) | general purpose | embedded focus | tools/debug UIs |
| Code editor | gpui-component (Tree-sitter) | basic `text_editor` | basic | basic |
| Custom, dense dark design | strong | good | good (own markup language) | limited styling |
| API stability | pre-1.0, breaking changes often | "experimental" | stable 1.x | breaking changes |
| License | Apache-2.0 | MIT | GPL / royalty-free / commercial | MIT/Apache |

**Risks we accept, and how we contain them:**

- **Breaking changes.** GPUI says it is pre-1.0 and that breaking changes happen often.
  - Pin exact versions of `gpui` and `gpui-component` in `Cargo.lock`, and upgrade only on purpose.
  - Keep all GPUI code inside `pigeon-gui`. Nothing else depends on it.
  - Put thin wrappers (`ui::Button`, `ui::List`…) between screens and gpui-component, so an upgrade touches one layer.
- **Tied to Zed.** Its maintainers say GPUI is tied to Zed for now and changes are made there. Expect less documentation than iced; the Zed source code and gpui-component's examples are the reference.
- **Version pairing (resolved in G0).** `gpui 0.2.2` on crates.io is *not* what gpui-component uses. Pigeon depends on **`gpui-kit = "=0.11.0"`**, which pins `gpui-pre 0.3.14` (a published snapshot of Zed's GPUI, zed@f126950), `gpui-pre-platform 0.3.14` (Wayland always on, X11 optional) and `gpui-component 0.11.0`. Upgrades change this one line on purpose.

## 3. Architecture

```
┌──────────────┐   ┌──────────────┐   ┌──────────────┐
│ Pigeon       │   │ pigeon (TUI) │   │ pigeon -p    │
│ Desktop      │   │ client mode  │   │ (headless,   │
│ (GPUI)       │   │              │   │  in-process) │
└──────┬───────┘   └──────┬───────┘   └──────────────┘
       │  local socket, JSON-RPC 2.0 + event stream
       └─────────┬────────┘
          ┌──────▼──────────────────────────────┐
          │ pigeond                             │
          │  AgentManager: many Agent tasks      │
          │  ApprovalQueue (all agents)          │
          │  FileGuard (same-folder safety)      │
          │  Sessions, usage and cost ledger     │
          │  Config + keys (pigeon-config)       │
          └──────┬──────────────────────────────┘
                 │ uses unchanged
     pigeon-core · pigeon-providers · pigeon-tools
```

- **Transport:** a Unix domain socket on Linux and macOS (`$XDG_RUNTIME_DIR/pigeon/pigeond.sock`); a named pipe on Windows (`\\.\pipe\pigeon-<user>`). It is local only, and the socket is readable by the user alone. No TCP port.
- **Starting it:** the GUI or TUI starts `pigeond` when it isn't running. `pigeond` keeps running while agents are busy. It exits after a configurable idle time (default 10 min with no agents and no clients). `pigeon daemon status|stop|logs` manages it.
- **Headless `pigeon -p`** keeps running in-process. Scripts and CI don't need a service.
- **TUI:** it gains a client mode (`pigeon --attach`) in a later step. Its current in-process mode stays as is.

### New crates

| Crate | Purpose |
|---|---|
| `pigeon-protocol` | Request, response and event types shared by `pigeond` and clients (serde) |
| `pigeon-daemon` | The `pigeond` binary: AgentManager, ApprovalQueue, FileGuard, socket server |
| `pigeon-client` | Async client used by the GUI and TUI: connect, auto-start, reconnect, subscribe |
| `pigeon-gui` | The GPUI app (binary `pigeon-desktop`) |

## 4. Protocol (JSON-RPC 2.0 over the socket, one JSON object per line)

**Requests:**

| Area | Methods |
|---|---|
| Agents | `agents.list` · `agents.create` · `agents.send` · `agents.stop` · `agents.archive` · `agents.set_model` · `agents.set_mode` · `agents.history` |
| Approvals | `approvals.list` · `approvals.answer` (`allow_once`, `allow_project`, `allow_global`, `deny`, with an optional note) |
| Projects and sessions | `projects.list` · `projects.open` · `sessions.list` · `sessions.resume` · `sessions.timeline` |
| Config | `providers.list` · `providers.test` · `providers.set_key` · `models.list` · `rules.list` · `rules.add` · `rules.remove` · `config.get` |
| Daemon | `daemon.version` · `daemon.shutdown` |

**Events:** clients subscribe with `events.subscribe {agent_id?}`. Each event carries `agent_id` and a monotonically increasing `seq`, so a client that reconnects can ask for everything after its last `seq`.

Event types:
- Today's `AgentEvent`s (made serializable)
- `agent.status_changed`
- `approval.added`, `approval.resolved`
- `usage.updated`
- `file.conflict`

**Approvals become data, not channels.** Today `PermissionAsk` holds a oneshot reply channel. In the service it becomes an `Approval { id, agent_id, tool, kind, summary, preview, created_at }` stored in the ApprovalQueue:
- Any client can answer it.
- The first answer wins.
- An approval survives a GUI restart.

## 5. Same-folder safety (FileGuard)

Several agents editing one checkout need protection that a single agent didn't:

1. **Stale-write check.** When an agent reads a file, record its content hash. `edit_file` and `write_file` refuse to write if the file on disk no longer matches what that agent last read. The tool result tells the model the file changed and to read it again. This also catches edits you make in your own editor.
2. **Per-file write lock.** Writes to one path are serialized across agents.
3. **Overlap warning.** If two active agents have both written the same file in the last N minutes, show a `file.conflict` event and a badge on both agent cards.
4. **Shell commands can't be guarded.** `cargo fmt`, `git checkout` and the like aren't covered by FileGuard. The board shows which agents are running commands in the same project, and the plan accepts this risk, as chosen.

## 6. Core changes (in `pigeon-core`, used by daemon, TUI and headless)

- **Serializable events:** `AgentEvent` gets serde support. The permission and step requests carry an id instead of a reply channel; a small adapter keeps the current TUI working.
- **Permission handler:** the Agent asks a `PermissionHandler` trait object instead of emitting a channel:
  - In-process TUI and headless: the current behaviour
  - Daemon: the ApprovalQueue
- **Agent metadata:** `AgentInfo { id, title, project, model, mode, status, started, steps, usage, cost }`, plus status transitions: Running → Waiting → Done / Stopped / Failed.
- **Rule usage counts and "asked often":** record each rule hit and each approval in a small SQLite database (`rusqlite`, bundled) in the data directory. It feeds the Permissions screen's "used N×" and "Asked often this week".
- **Cost ledger:** per-request usage and price, saved to the same database for "Spend today" and per-project monthly totals. Prices come from a table in `pigeon-config` that users can extend.
- **Project-scoped rules:** "allow in this project" writes to `<project>/.pigeon/config.toml`.
- **Read-hash tracking:** `read_files` becomes `HashMap<PathBuf, Hash>` for the stale-write check.

## 7. GUI structure (`pigeon-gui`)

```
pigeon-gui/src/
├── main.rs            app start, window, connect to pigeond (start it if needed)
├── theme.rs           Raycast-language tokens (from the mockups) → gpui-component theme
├── ui/                thin wrappers over gpui-component (button, list, table, input, toggle, tag, kbd)
├── state/             client-side store: agents, approvals, sessions, settings; fed by events
├── views/
│   ├── shell.rs       titlebar, sidebar, status bar, routing
│   ├── board.rs       Agents board + approvals rail
│   ├── agent.rs       timeline, inline approval, composer, viewer (File/Diff/Output/Context/Events)
│   ├── approvals.rs   inbox and detail
│   ├── projects.rs    projects and recent sessions
│   ├── settings/      providers.rs, models.rs, permissions.rs, appearance.rs, keyboard.rs, logs.rs
│   ├── palette.rs     Ctrl K command palette
│   └── model_picker.rs  Ctrl M
└── keymap.rs          all shortcuts in one table (shown in Settings → Keyboard)
```

- **Timeline and diff:** virtualized lists, so long sessions stay fast. Streaming text is appended in place, and Markdown is rendered per message and cached. Syntax highlighting uses gpui-component's Tree-sitter highlighter; it must look the same in the timeline and the viewer.
- **Composer:** gpui-component's multi-line input, with `@` file mentions and `/` commands. A message typed while the agent works is queued and sent after the current step, as in the mockup.
- **Keyboard-first:** every action on the mockups has a shortcut:
  - Ctrl K: command palette
  - Ctrl M: model picker
  - Ctrl N: new agent
  - Ctrl 1–9: switch agent
  - J / K: move through approvals
  - A / D: allow / deny
  - Esc: stop
- **Theme:** Pigeon Dark (the mockup tokens), Pigeon Light, High Contrast and Dusk, shared with the TUI through `theme` in config.toml.
- **Desktop notifications** when an agent starts waiting for approval or finishes, if the window isn't focused. Uses the platform notification API through `notify-rust`.

## 8. Phases

Each phase ends with a commit and something you can run.

| Phase | Builds | Done when |
|---|---|---|
| **G0 Foundations** ✓ | Confirm a working `gpui` + `gpui-component` version pair; hello-world window on Linux (COSMIC Wayland and X11), macOS and Windows CI; `pigeon-gui` crate with theme tokens and the `ui/` wrappers | Window opens with the mockup titlebar, sidebar and status bar on Linux; CI builds all three platforms |
| **G1 Service** ✓ | `pigeon-protocol`, `pigeon-daemon` (`pigeond`), `pigeon-client`; core changes from section 6; FileGuard; `pigeon daemon status/stop` | Two agents run at once through `pigeond` from a test client; approvals answered over the socket; stale-write check covered by tests |
| **G2 Agents board + workspace** ✓ (not yet checked by eye) | Board with live cards and approvals rail; agent workspace with timeline, inline approvals, composer, viewer tabs | You start two agents from the GUI, approve their edits, and watch both stream |
| **G3 Approvals, projects, sessions** ✓ (not yet checked by eye) | Approvals inbox; projects and recent sessions; resume and read-only replay | Approvals from several agents are cleared from the inbox with the keyboard |
| **G4 Settings, palette, model picker** ✓ (not yet checked by eye) | Providers and keys (with connection test), models, permissions (rules, usage counts, "asked often"), keyboard, logs; Ctrl K and Ctrl M | Settings changes are saved to config/keychain and take effect without restarting |
| **G5 TUI client mode** ✓ | `pigeon --attach` connects the TUI to `pigeond` and shows or controls the same agents | The same agent is visible and answerable from both the GUI and the TUI |
| **G6 Polish and packaging** ✓ (macOS/Windows packages not run yet) | Light theme and the TUI themes; notifications; accessibility check (keyboard-only, screen reader labels); packages: `.deb` + AppImage (Linux), `.dmg` (macOS), `.msi` (Windows) | Installable builds for all three platforms, built by CI |
| **Later, with Phases 2–3** | MCP servers screen, Skills screen, per-tool MCP permissions | — |

## 9. Testing

- **Protocol and daemon:** integration tests start `pigeond` on a temporary socket and drive several agents with `MockProvider`. They cover approvals, reconnect after `seq`, and the stale-write and lock behaviour.
- **FileGuard:** unit tests for the read-hash check, concurrent writes and conflict events.
- **GUI:** view-model tests for `state/` (plain Rust, no window), plus GPUI's test harness for key flows where it allows (approve with keyboard, switch agent). Manual checks against the mockups use screenshots on COSMIC.
- **Live:** your DashScope key and local Ollama for end-to-end runs; other paid providers only with your OK.
- **CI:** build and test on Linux, macOS and Windows; packaging jobs from G6.

## 10. Open questions

1. **Package formats:** `.deb` + AppImage for Linux is the default. Flatpak is possible but needs sandbox permissions for running shell commands in your projects. Do you want it?
2. **Signing:** unsigned macOS and Windows builds show security warnings. Are signing certificates available, or are unsigned builds fine for now?
3. **Idle shutdown:** `pigeond` exits after 10 minutes with no agents and no clients. Should it instead stay running, or start at login?
4. **Still open from the TUI:** permission-prompt keys in COSMIC Terminal. The fix waits for your `PIGEON_LOG=debug` test. It doesn't block the GUI.

## 11. G0 results (2026-11-28)

- `crates/pigeon-gui` (binary `pigeon-desktop`): Raycast tokens applied to the gpui-component theme; bundled Inter and JetBrains Mono (SIL OFL, licences in `assets/fonts`); `ui.rs` wrappers; window frame with title bar, sidebar navigation, status bar and an empty state per section.
- Runs on COSMIC (Wayland), checked against a screenshot. The window asks for client-side decorations, so Pigeon's title bar (◆ mark, search, window buttons) is the only one; with the default server-side decorations COSMIC added a second bar above it.
- **Wayland by default; X11 opt-in** (`--features x11`) for X11-only desktops. Linux build dependencies: `libwayland-dev libfreetype-dev libfontconfig-dev libvulkan-dev`; X11 adds `libxkbcommon-x11-dev libxcb1-dev`. Release and CI builds include X11.
- CI installs those packages on Linux and builds the workspace on Linux, macOS and Windows. It has not run yet: there is no remote.

## 12. G1 results (2026-11-28)

- New crates: `pigeon-protocol` (JSON-RPC types, event kinds, socket path), `pigeon-daemon` (`pigeond`: agents, approvals, event bus with replay, SQLite ledger, socket server, idle exit), `pigeon-client` (connect, auto-start, calls, event stream).
- Core: `FileGuard` (per-file write lock, conflict events) and a stale-write check (edits refused when the file changed since the agent read it); `PermissionHandler` so the service answers approvals; rule-based allows are reported; shared price table; rule editing that keeps config comments.
- CLI: `pigeon daemon status|start|stop|run|logs`, `pigeon agents list|new|send|stop|archive|history|watch|model|mode`, `pigeon approvals [answer]`.
- Tests: two agents through the socket with approvals (scripted model), cancelling a waiting approval, rules and single-instance, event replay, and the final answer arriving before "done".
- Live: two DashScope `qwen-plus` agents at once in one project; approvals answered from the CLI; "project" answer saved `shell:python3*` in `.pigeon/config.toml`.
- Found and fixed while testing live: time-ordered ids shared their first 8 characters (now random); "done" could be published before the final answer (status now comes from the agent's own events, in order).
- Known gaps: agents aren't restored after `pigeond` restarts (their sessions are saved; resume comes with G3); spend is only known for models in the price table (not DashScope yet); Windows named-pipe code compiles only on Windows and hasn't been run.

## 13. G2 results (2026-11-28)

- Desktop app talks to `pigeond`: a small tokio runtime runs the socket client; results and events come back into GPUI through channels. It starts `pigeond` when needed and reconnects (and replays missed events) if the service restarts.
- Agents board: cards with status, title, project, model, last three steps, waiting approval, steps / context / cost; filter chips; "New agent" form (project folder, model, prompt; Enter starts it); approvals rail with Allow / Deny and today's totals.
- Agent workspace: timeline (your messages, Markdown replies, tool steps with status and timing), inline approval (allow once, allow in this project, deny), composer (Enter sends, Shift+Enter new line; queued while the agent works), Stop / Archive, and a viewer with Diff (pending diff first), Output and File tabs.
- Approvals inbox: list and detail, with allow once / in this project / everywhere / deny; J / K / A / D keys.
- Keys: Ctrl N new agent, Ctrl 1 agents, Ctrl 2 approvals, Ctrl . stop, Ctrl Q quit. Sidebar uses Lucide icons from gpui-kit.
- Tests: timeline reducer unit tests; live smoke test with two DashScope agents while the app was open (no errors).
- Fixed while testing: the service never noticed a subscribed client closing (subscription kept the writer alive, so idle exit never happened after using the app), and dropping a client didn't close its socket. Both covered by a regression test; idle exit verified live.
- Not yet verified by eye: the new screens' layout. Screenshots need someone at the desktop (COSMIC asks for confirmation).

## 14. G3 results (2026-11-28)

- Service: `projects.list` (projects found from saved sessions plus live agents, with branch, instruction files, session count, last activity), `sessions.list` across all projects, `agents.resume` (a saved session becomes a live agent again with its history; the same session can't be opened twice).
- Desktop: Projects screen (project cards, "New agent here", "Open folder" with the system folder picker), Sessions screen (all sessions with Resume and Replay), read-only Replay view with "Resume as agent".
- Found while testing: sessions didn't record their project folder in listings (an edit hadn't applied); fixed and covered by tests.

## 15. G4 results (2026-11-28)

- Service: `providers.set_key` / `providers.remove_key` (system keychain), `config.get` / `config.set` for model, mode, theme, SearXNG URL and idle minutes. Edits keep the comments in config.toml, including a comment above a removed key.
- Settings screen: Providers & keys (status from a live connection check, masked key field, save/remove, models found), Defaults, Permissions (add allow/deny rules, rules with how often each was used, remove, "asked often" approvals turned into an allow rule with one click), Keyboard, Logs & data (paths, open the logs folder, service idle stop).
- Ctrl K palette: commands, agents, sessions (replay) and "resume as agent"; every typed word must match. Ctrl M model picker: models from all providers; changes the open agent's model, or the default model on other screens; a typed `provider:model` not in the list is accepted.
- Zoom (asked for during G4): Ctrl = / Ctrl + / Ctrl − / Ctrl 0, 60–200% in 10% steps, saved between runs (`<state>/desktop-zoom`). All app sizes go through a scaled `px()`; the widget library's text size and the root font size follow it.
- New shortcuts: Ctrl 3 sessions, Ctrl 4 projects, Ctrl , settings.

## 16. G5 results (2026-11-28)

- `pigeon --attach [AGENT]` (`-a`) opens the TUI on an agent in `pigeond` (short ids work); with no id, the first message starts a new agent in the current folder there. Starts the service if needed.
- The TUI is unchanged inside: service events are turned back into its normal events (`AgentEvent::from_json`, the inverse of `to_json`, with a round-trip test). An approval from the service becomes the usual prompt; answers go back as allow once / always allow in this project / deny. Esc stops the agent's current turn; mode and model changes go to the service.
- Answered elsewhere (desktop app or `pigeon approvals answer`): the TUI's prompt closes when the decision arrives.
- Quitting the TUI leaves the agent running and prints the reattach command. `/clear` and `/resume` are not available while attached.
- Tests: bridge tests against a real `pigeond` with mock models (new agent + approval from the TUI; attach to a waiting agent, answer elsewhere). Live check in tmux with DashScope `qwen-plus`: agent started with the CLI, attached, approved in the TUI, a second approval answered from the CLI closed the TUI prompt, detached with the agent still listed.
- Limits: a message sent to the agent from another window doesn't appear in the attached TUI's chat until you reattach (its reply and tool steps do).

## 17. G6 results (2026-11-28)

- Themes: Pigeon Dark (mockup design), Pigeon Light, High Contrast and Dusk. Ids are the TUI's, and the choice is the shared `theme` setting, so both apps follow it. Switch in Settings → Appearance or with "Theme: …" in Ctrl K; it applies at once.
- Accessibility: a test checks WCAG contrast for every theme (body text 7:1, secondary and hint text 4.5:1 on all surfaces). Hint text was below 4.5:1 in three themes and was adjusted (Pigeon Dark's dim gray is now #7c7e81 instead of the mockup's #6b6d70). Text fields and the icon-only button have accessible labels; the screens can be driven from the keyboard (Ctrl K and the shortcuts). Zoom covers larger text.
- Notifications: a desktop notification when an agent needs approval and the window isn't focused (notify-rust: D-Bus on Linux, Notification Center on macOS, toasts on Windows). On by default; toggle in Settings → Appearance. Desktop-only preferences (zoom, notifications) live in `<state>/desktop.json`.
- Packaging (`packaging/README.md`): app icon, Linux desktop entry and AppStream metadata (both validated), `.deb` via cargo-deb (built and checked here: programs run from the unpacked package, desktop app starts its packaged pigeond), AppImage script (AppDir built and checked; the final step needs appimagetool), macOS `.app`/`.dmg` script, Windows WiX installer, and `.github/workflows/release.yml` that builds all of them for a `v*` tag into a draft release. Release Linux builds include X11 as well as Wayland. The desktop app has no console window on Windows release builds.
- Not run yet: the macOS script, the Windows installer and the release workflow (no macOS/Windows machine or GitHub remote here). Notifications were not triggered live, to avoid popping notifications on your desktop.
