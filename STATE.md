# Pigeon: current state

Last updated 2026-11-29. Branch `permissions-redesign` (not merged into `main`), no remote.

## Where things stand

- **Phases 1–6 are done:**
  - Phase 1: core agent, providers, TUI.
  - Phase 2: skills, sub agents, todos, ask_user.
  - Phase 3: MCP.
  - Phase 4: background processes, LSP, debugger.
  - Phase 5: images and computer use.
  - Phase 6: compaction, caching, memory, hooks, token budgets.
- **Desktop app (GPUI):** the G0–G6 phases are done, and so is the UI redesign below.
- **Checks:** `cargo test --workspace` passes and `cargo clippy --workspace --all-targets` is clean.

### Desktop redesign (approved, done)

- **Sessions and projects:**
  - Everything is a session that belongs to a project folder.
  - With no folder, a session belongs to the home folder.
  - Open folder is Ctrl O.
- **Left sidebar** (as in the mock):
  - A project switcher at the top; its menu lists every project, Open folder and the start screen.
  - A single New session button (Ctrl N).
  - ACTIVE and EARLIER sessions for the selected project.
  - Approvals and Settings at the bottom.
- **Start screen:** full window, with Open folder, Start without a folder and recent projects.
- **Right rail:**
  - Labelled icons for Diff, Output, File, Plan, Processes, Problems and Debug, plus one icon per sub agent.
  - Each icon opens or closes its side panel.
- **Sub agents:**
  - A collapsible card in the chat, with a type tag, steps and state.
  - A panel with the full run.
- **Settings:**
  - A full-window hub: General, Models, Permissions and Keyboard, plus Skills, Sub Agents, Memory, MCP servers, Hooks and Usage.
  - Today's numbers moved to Usage.
- **Message box:**
  - **+** attaches images or any file (text files up to 100 KB go inline, other files by path).
  - A permission mode chip with a menu.
  - The model chip sits next to Send.
- **Look:**
  - Primary buttons use a raised surface, not white.
  - Tool names are readable (Read, Search, Run…).
  - No MCP chips or stats line in the session header.
- **Logo:** option D, "in flight":
  - `crates/pigeon-gui/assets/logo-mark.svg`;
  - `packaging/icons/` (SVG, the hicolor PNGs, `windows/pigeon.ico`).
- **Wording:** "agents" are "sessions" in the desktop app, the TUI and the CLI.
  - `pigeon sessions` lists running then saved sessions.
  - `pigeon agents` is kept as an alias.
  - `[budget] per_session` works, with `per_agent` as an alias.

### Plans and task lists

- **Sub-items:** task-list items can have `subtasks` (the `todo_write` schema). The Plan panel in the desktop app and the TUI show them indented.
- **`plan` sub agent:**
  - Always answers with a Markdown checklist where every step has a sub-checklist.
  - Pigeon turns that checklist into the session's task list.
- **Plan only mode:**
  - The system prompt tells the agent to hand the plan over with `submit_plan` and then stop; the user approves it.
  - A checklist written in the answer instead still becomes the task list.
  - Verified live with qwen-plus.

### Tickets (done, see DESIGN §21)

- An approved plan becomes a main ticket with the complete plan, a ticket per step and one per sub-step, with dependencies and blockers.
- Sessions work on them, up to three at a time per project. Desktop board, TUI `/plan` and `/tickets`, `pigeon tickets`.
- Project trust (stage 1 of the permissions plan) is in: a folder's own settings can't run or allow anything until trusted.

### Other changes on 2026-11-29

- Context windows: unknown models get 128k, no compaction loops.
- Readable tool, model and mode names in both apps; Settings > Defaults uses searchable dropdowns.

## Open items

1. **Sandbox.** The owner means the model in `/home/wasif/work/personal/os-operator/scripts/taskbench`. Undecided: Linux first (bubblewrap, recommended) or all three systems at launch; and changes reviewed as a diff per turn (recommended) or written directly. Then rewrite `docs/plans/permissions-plan.md` around it.
2. **Permissions plan, stages 2 and later:** not started. Known holes until then: allow rules match anything after the prefix (`cargo test && rm -rf ~`), deny rules are easy to evade, symlinks leave the project, and a session with no folder can read all of home. Ticket sessions have these too.
3. **Checking a site visually:** vision works live with `qwen3.8-omni-flash`. Offering a browser and a vision model isn't built.
4. **Compaction** trusts the model's summary completely; a factual record of what was really done isn't built.
5. **Not checked in the running app:** the ticket board, plan and trust cards and the new dropdowns in the desktop app (offscreen renders only); the `.deb`.
6. **Sub-agents** on another model inherit their parent's context window and vision setting.
7. **Never run:** macOS and Windows packaging, the release workflow and the computer-use backends on those systems.

## Plans and design files

| What | Where |
|---|---|
| Overall design (kept in sync with the code) | `docs/DESIGN.md` |
| Desktop app plan (phases G0–G6) | `docs/GUI-PLAN.md` |
| Tickets plan (done) | `docs/plans/tickets-plan.md` |
| Permissions plan (stage 1 done) | `docs/plans/permissions-plan.md` |
| Phase 6 plan (memory, hooks, compaction, caching, budgets) | `docs/plans/phase-6-plan.md` (copy of `~/.claude/plans/sorted-fluttering-hammock-of-97332805-db60-4512-bdf3-ca8532d5e86d.md`) |
| Desktop redesign mocks (approved) | `docs/design/ui-redesign/` (Main, SubAgent, OpenFolder, Settings) · https://claude.ai/artifact/CRc71Zej2DhYax6CrzJhh3 |
| Logo options (D chosen) | `docs/design/logo/options.html` · https://claude.ai/artifact/NqbD92L3BZB5QcWbFAca9q |
| Packaging notes | `packaging/README.md` |

## Running it

```sh
cargo build -p pigeon-daemon && cargo run -p pigeon-gui --bin pigeon-desktop   # desktop app
target/debug/pigeon daemon stop        # restart the service after rebuilding
SNAPSHOT_DIR=/tmp/snap cargo test -p pigeon-gui snapshot -- --ignored          # render screens to PNG
```

## Working rules

- **Live tests:**
  - DashScope qwen-plus is approved, with the key in `QWEN_API_KEY`.
  - Use a scratch `PIGEON_HOME` with `[mcp] import_claude = false`.
  - Ask before using any other paid API or vision model.
  - Ask before taking screenshots of the owner's screen.
  - Don't call the owner's railway MCP tools in tests.
- **System:** no sudo, and ask before each install.
