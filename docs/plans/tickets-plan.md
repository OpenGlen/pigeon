# Tickets: from an approved plan to parallel work

Status: built 2026-11-29, all six stages (see DESIGN §21).

## Context

In Pigeon a plan is a checklist (`Todo` in `pigeon-core/src/services.rs`) stored in one session's file. It has no ids or dependencies, the full plan text isn't kept, and nothing can work from it outside that session.

The owner wants an approved plan to become tickets: **a main ticket with the complete plan, a sub ticket per checklist step, and sub tickets under those for each sub-checklist item.**

Decided by the owner:
- Tickets are created when the plan is **approved**.
- They live in **Pigeon's own database**, grouped by project.
- They run **in parallel**; the plan defines each ticket's **dependencies and blockers**.
- Desktop view: a **Kanban board**.

Design checked against the code, partly by an independent review; the facts marked † were confirmed by reading the code directly.

## What the user sees

1. Plan only mode (or the `plan` sub agent) produces a plan: text, steps, sub-steps, and for each step its dependencies, blockers and files.
2. A plan card appears in the chat: **Create tickets · Create and start · Keep planning**. It shows the order of work ("2 and 3 can run together, after 1"), blockers, and asks for mode (Ask first or Accept edits), model and the most it can spend.
3. Tickets are created, numbered per project:

```
#12  Add dark mode                      main ticket, complete plan
 ├ #13  Theme tokens                    no dependencies
 │   ├ #14  tokens.rs: add dark values
 │   └ #15  test: contrast
 ├ #16  Settings toggle                 after #13
 ├ #17  Logo variant                    blocked: needs the dark logo file
 └ #18  Verify                          after all
```

4. On the board, cards are **step tickets**, with sub-steps as a checklist on the card: **Blocked · Ready · In progress · Needs you · Done**, filtered by main ticket. A card opens a side panel: details, dependencies, blockers (Resolve), files, sub-steps, notes, sessions, Start / Retry / Continue. Opening the main ticket shows the complete plan.

## Design

### Plan format
New tool `submit_plan` (Plan only mode and the `plan` sub agent only):

`{title, plan (Markdown), steps: [{key, title, details, files[], depends_on[], blockers[], acceptance, substeps: [{title, details}]}]}`

- **Dependency** = another step must finish first. **Blocker** = something only the user can provide (a decision, key or file).
- Validated: unique keys, known dependencies, no cycles, relative file paths only. A final verification step is added when missing (STATE.md open item 3) and always depends on everything.
- It creates a **draft** with an id and revision. Approval names both, so a click can't approve a version the user hasn't seen.
- **Weak models:** a checklist answer or plan-mode `todo_write` still becomes a draft, with **each step depending on the one before** and no files, so it runs one at a time. Reuse `checklist_from_markdown`.
- Draft only on a normal end of turn. † `finish` runs `adopt_plan_from_answer` for every stop reason today.
- The `plan` sub agent's draft is promoted in `task.rs` `run_child`, next to the existing checklist handling. Don't add the tool to the shared `READ_ONLY` list; `explore` uses it too.
- Keep emitting `Todos`, so the current Plan tab keeps working.

### Storage
New crate `pigeon-tickets`: SQLite at `<data>/tickets.db` (the workspace already has `rusqlite`).

- Tables: `tickets` (project, number, parent, kind, title, body, status, position, acceptance, note), `deps`, `blockers`, `files`, `runs` (one row per attempt: session, mode, model, result), `events`.
- **Only pigeond writes.** TUI and CLI go through it with `Client::connect_or_start`†, so there are no cross-process races.
- Stored status: open, starting, running, needs_you, done, cancelled. **Blocked and Ready are computed**, never stored.
- `busy_timeout`, foreign keys, `user_version` migrations, immediate transactions. Creation is one transaction, idempotent per draft.

### Scheduler (pigeond)
Each step ticket runs as its own session, so approvals, stop, resume and history work as they do now. A ticket starts when:
1. every dependency is done;
2. no blocker is open;
3. its files don't overlap a running ticket's (**no declared files = runs alone**);
4. fewer than 3 tickets are running in the project (oldest first; a ticket that must run alone stops newer ones from starting).

Starting: claim in a transaction with a `run_id` → create the session without a prompt → save its ids → recheck → send. A failure at any point releases the claim and shows Needs you.

**Done** needs all of: the turn ended normally, the queue is empty, every sub-step is done, and the `run_id` is current. Anything else is **Needs you**, with the reason; running out of turns offers Continue. † `AgentStatus::Done` can't be used: it also covers a reply cut off by the token limit, and sessions that never ran.

- A failed ticket never starts its dependents; unrelated tickets continue. A daily-budget stop pauses the run.
- After a pigeond restart, interrupted tickets become Needs you; nothing is re-run by itself.
- The main ticket is done when all its steps are.

### What a ticket session gets
- Its instructions in the **system prompt** (main goal, its step, acceptance, notes from finished dependencies), so compaction can't lose them. Plan text is fenced; it must not trigger `/skill` or `@mention` expansion.
- `ticket_update` for **its own** ticket only: sub-step status, note, "blocked because…". Bound to the `run_id`; not given to its sub agents.
- Mode and model saved on the run and passed on every start and resume. Never Don't ask or Plan only, and never from project config. † `resume_agent` passes no mode today.

### Parallel safety in one folder
There are no worktrees or sandbox yet, so:
- **File claims are enforced** in `write_file`/`edit_file` through `ToolCtx`: an undeclared file is claimed if free, refused if another running ticket holds it. † `FileGuard` alone only reports conflicts, and only those tools use it. Claims are held until the turn has really ended, not when the session is archived.
- **Shell commands from ticket sessions run one at a time per project**, locked after approval is given. Background commands are refused in ticket sessions, as are git commit, stash and branch changes by instruction.
- Remaining limit, shown at approval: a shell command can still touch another ticket's files, and a build can see half-finished work. The sandbox or worktrees are the real fix.

### Protocol, TUI, CLI
- RPCs: `tickets.list/get/approve/update/resolve_blocker/start/pause/retry`; event `ticket.updated`. `AgentInfo` gets an optional `ticket` field. **No new `AgentStatus`** (older apps couldn't read it) and no `[tickets]` config section yet (older versions reject unknown keys).
- An older running service answers "method not found": show "restart the service".
- TUI: plan approval prompt, `/tickets` list and detail. CLI: `pigeon tickets list|show|start|resolve|retry`.
- The sidebar groups ticket sessions under their main ticket.

## Stages

Each is committed separately, leaves Pigeon working, and can be stopped after.

| # | What | Main files |
|---|---|---|
| 1 | **Drafts:** format, validation, `submit_plan`, fallback, promotion | `pigeon-core/src/{services,agent,events,session}.rs`, `pigeon-tools/src/{plan (new),task}.rs`, `pigeon-config/src/subagents.rs` |
| 2 | **Store:** crate, RPCs, approval card in desktop and TUI, CLI list/show | `pigeon-tickets` (new), `pigeon-protocol`, `pigeon-daemon/src/{lib,server}.rs`, `pigeon-cli` |
| 3 | **Kanban board**, manual changes only (move, resolve blocker, cancel, done) | `pigeon-gui/src/views/{kanban (new),shell,agent}.rs`, `pigeon-gui/src/state` |
| 4 | **Daemon groundwork:** "session settled" hook in `kick`, panic guard (a panic leaves a session busy forever), `SpawnOptions`, status after answering one of several approvals, idle and shutdown aware of ticket runs | `pigeon-daemon/src/{lib,server}.rs` |
| 5 | **Run one at a time:** scheduler, `ticket_update`, retry, restart, compaction | `pigeon-daemon/src/scheduler.rs` (new), `pigeon-tools` |
| 6 | **Run three at a time:** file claims, command lock, conflict fixes | `pigeon-core/src/tool.rs`, `pigeon-tools/src/{fs,edit,shell}.rs` |

**Stages 1–3 can start now** and give the whole ticket tree and board.

**Before stage 5, the trust stage of `docs/plans/permissions-plan.md` must land.** Until then a project's own config can allow commands without asking, which is much worse when sessions run unattended. Stage 6 is better still after the sandbox.

## Reuse
`checklist_from_markdown`, `todo_rows`, `todo_progress` (services.rs) · SQLite pattern of `pigeon-daemon/src/ledger.rs` · `spawn_agent`, approvals and event bus · `plan_list` (gui agent.rs) · `Choice`/`Group` dropdowns (choices.rs) · `model_name`, `Mode::title` · `views/board.rs` already exists (labels), hence `kanban.rs`.

## Verification

- **Plan format:** cycles, unknown and duplicate keys, `..` paths; fallback is sequential; verify step added; stale revision refused; cancelled turn makes no draft.
- **Store:** tree created as above; approving twice creates once; concurrent numbering; migration; computed Blocked/Ready as a table test.
- **Scheduler:** a test provider that waits at gates (MockProvider can't, and parallel tickets need request-aware replies), so order is asserted without sleeps: dependency order, blocker, overlapping files, no-files alone, max 3, starvation, failure isolation.
- **Done rule:** token limit, max turns, cancel, stop before start, archive mid-turn, panic, old `run_id`: none becomes Done.
- **Restart:** a running ticket becomes Needs you; a second pigeond that fails to start changes nothing (reconcile only after it owns the socket).
- **Safety:** a ticket session can't write a file another holds, run two commands at once, change another ticket, or get Don't ask from project config. Property: no two running tickets ever hold overlapping claims.
- **UI:** board grouping as plain unit tests; offscreen renders of the board, detail panel and approval card; the real TUI in tmux with a scratch `PIGEON_HOME`.
- **Live:** qwen-plus (approved) in a scratch project: plan → approve → board; after stage 5 a three-step plan end to end; after stage 6 two independent steps at once.
- Every stage: `cargo test --workspace`, clippy clean, old sessions still load, DESIGN.md and STATE.md updated.

## Not included
GitHub/Linear sync, worktrees, sandbox, assigning people, due dates, more than three levels, editing dependencies on the board (change the plan instead).
