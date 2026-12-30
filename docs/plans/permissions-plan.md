# Permissions plan

Status: approved 2026-11-29 (all four recommendations in §5 accepted). Stage 1 (trust, T1–T3 and T5) and project rules outside the repository are built; the rest waits for the sandbox decision. Replaces the "safe shell rules / outside reads / read-only commands" fixes, which would each have patched a symptom.

## 1. What's wrong

Pigeon decides from four values: the tool name, its kind, one string and one `outside_project` flag (`permission.rs`, `PermissionState::check`). It never works out what a call will touch. Every problem below follows from that, or from trusting the wrong source of rules.

Found by running the real crates from a throwaway project ("probe"), or by reading the code ("code").

| # | Problem | Result | How found |
|---|---|---|---|
| **Trust** | | | |
| T1 | A project's `.pigeon/config.toml` can set `mode = "bypass"` and allow rules | a cloned repo approves its own commands | probe: loaded and allowed `rm -rf ~` (check only) |
| T2 | It can also allow screenshots and mouse/keyboard | same | probe: loaded |
| T3 | Its MCP servers are started with no trust check (hooks do have one) | opening a folder can run its program | config: probe; start: code. Run it before fixing |
| T4 | Accept-edits may write `.pigeon/config.toml`, `.pigeon/hooks.json`, `.git/hooks/*` | the agent can grant itself permissions | probe |
| T5 | A project can redefine `[providers]` base URLs | may send the user's API key elsewhere | suspected, verify first |
| **Shell** | | | |
| S1 | `shell:cargo test*` allows `cargo test && rm -rf ~`, `; curl…\|sh`, newline, `$(…)`, `> ~/.bashrc`, `cargo testevil` | allow rules mean "anything after this" | probe |
| S2 | Deny `shell:rm -rf*` is evaded by `cd . &&`, `FOO=1`, `timeout 5`, `bash -c`, `/bin/rm`, `$(…)` | deny rules don't hold | probe |
| S3 | Suggested rules: `cd /tmp/aims*`, `bash*`, `python3*`, `sudo rm*`, `ls*` | one click approves arbitrary code | probe |
| S4 | Plan mode refuses even `ls` | can't explore | probe |
| **Paths** | | | |
| P1 | "Inside the project" is decided on the text of the path, so a symlink escapes | a file outside was read with no prompt | probe |
| P2 | A session with no folder uses home as its project, so `~/.ssh` is "inside" | private keys readable with no prompt | probe |
| P3 | Deny `read_file:.env` misses `./sub/../.env`, `grep`, and shell `cat` | deny rules are per tool and per spelling | probe (`cat`: code) |
| P4 | An outside path asks before allow rules are looked at | "always allow" does nothing | probe; seen live |
| P5 | The rule suggested for one outside read is all of `read_file` | fixing P4 by reordering would open every file on disk | probe |
| **Approval** | | | |
| A1 | Desktop "allow in this project" for a write saves `write_file` forever; the TUI's switches to accept-edits for the session | same question, two meanings | code |
| A2 | The TUI (connected to the service) labels the choice with the call's summary, not the rule it saves | the user approves something they weren't shown | code |
| A3 | "Always allow" is recorded as "allowed once" | no audit trail | code |
| A4 | A hook's "allow" overrides the outside-project question | | code |
| A5 | Bypass ignores deny rules (by design today, DESIGN §7) | | probe |
| N1 | `web_fetch` is approved by host but follows 5 redirects to any host | approval covers more than shown | code |

Checked and fine: `glob`/`grep` patterns with `..` or absolute paths don't leak, and a sibling folder sharing the project's name prefix isn't "inside".

## 2. How Claude Code does it

From its docs (permissions, permission-modes, sandboxing, security pages, read 2026-11-29). Where the docs are silent this plan decides for itself.

- **Order:** deny, then ask, then allow; specificity doesn't matter. Deny holds in every mode, including bypass.
- **Compound commands:** split on `&& || ; | |& &` and newlines; every part must be allowed. Deny and ask also look inside subshells, substitutions and loops.
- **Saving an approval:** one rule per part that needed it, at most 5.
- **Wrappers:** `timeout`, `time`, `nice`, `nohup`, `stdbuf`, `command`, `builtin` are stripped before matching; runners such as `npx` and `docker exec` aren't. Allow doesn't match past an unknown leading assignment; deny does.
- **Doesn't parse, or over 10,000 characters:** asks.
- **Redirections** are checked as file writes/reads, including `tee`.
- **Read-only commands** run unprompted in every mode, with conditions on flags and globs. The set is fixed.
- **Paths:** working directories plus added ones; allow must match both the requested path and what it resolves to, deny either. File denies also cover recognised shell commands like `cat`.
- **Protected paths** (`.git`, `.claude`, shell startup files…) are never pre-approved by settings rules; `rm` on critical paths isn't approved by any rule.
- **Project allow rules** wait for workspace trust.
- **Sandbox** is a separate, OS-enforced layer, off by default. Auto-allow lets sandboxed commands run unprompted. Docs: "Permission rules and sandboxing control different things."
- **Not documented:** which git subcommands are read-only, and what "don't ask again" means for an outside read in the default mode.

The lesson: its rules are about *effects on resources*, one evaluator serves every tool, uncertainty means ask, and the sandbox, not a longer allowlist, is what safely removes most prompts.

## 3. Design

```
call ──► 1 describe ──► accesses ──► 2 decide ──► allow | ask(grants) | deny(reason)
             (tool)                  (one function)        │
trusted rules + grants + mode + workspace ─────┘           ▼
                                               3 grants shown, saved, recorded
```

### 3.1 Accesses: what a call will do
Each tool describes a call as a list of accesses:

`Read(path)`, `Write(path)`, `Run(argv)`, `Opaque(text)`, `Net(host)`, `Observe`, `Control`, `Tool(name)`.

`outside_project` and `rule_subject` go away. A tool that can't describe a call returns `Opaque`. Paths hold both the requested and the resolved form; for a file that doesn't exist yet, the nearest existing parent is resolved. Tools open the path that was checked, to narrow the gap between check and use.

### 3.2 One decision function
For each access, first match wins; the call gets the strictest result over all its accesses.

1. Deny rule (either path form) → deny, in every mode.
2. Protected or critical path being written → ask, in every mode except bypass; critical deletes ask even there.
3. Ask rule → ask.
4. Mode forbids it (plan: writes and non-read-only commands) → deny.
5. Bypass → allow.
6. Allow rule or grant (both path forms) → allow.
7. Built in: reads in the workspace, read-only commands whose paths are readable, edits in accept-edits → allow.
8. Otherwise → ask.

A hook may deny, or turn step 8's ask into allow. It can't override steps 1–4. `Opaque` can only be allowed by bypass or an exact-text rule.

### 3.3 Workspace instead of "inside the project"
A set of folders with read or write access: the project, folders the user adds, skill folders (read) and a private per-session scratch folder (read and write, exported as `TMPDIR`, mode 0700).

- Home, `/` and other top-level folders are never an implicit workspace. A session with no folder gets only its scratch folder, plus what the user grants.
- Sensitive paths (`~/.ssh`, `~/.gnupg`, `~/.aws`, keyrings, Pigeon's own config and state, …) ask to read even inside a workspace.
- Protected paths (`.git`, `.pigeon`, `.claude`, `.mcp.json`, shell startup files, …) always ask to write.

### 3.4 Shell analysis
A real bash grammar, `tree-sitter-bash`, behind a small interface so it can be replaced. The walker accepts a **closed list of node types**; anything else, any parse error, or over 10,000 characters is `Opaque`.

- Splits lists, pipelines, newlines, subshells, loops and substitutions, into one `Run` each.
- Follows `cd` with a literal path; after a `cd` it can't follow, relative paths are unknown and ask.
- Strips the wrappers above; keeps assignments, and lets allow match past only harmless ones (`LANG`, `NO_COLOR`, …).
- Redirections and `tee` become `Read`/`Write`.
- Deny matching also compares the program's base name, and looks into literal `bash -c '…'`.
- Dynamic program names (`$X foo`), `eval`, `source`, function definitions → `Opaque`.
- Read-only programs come from a table of *program → allowed flags and path arguments*, not names alone. Not in it: anything that can run code or write (`awk`, `sed -i`, `find -exec`, `convert`, `xargs`, interpreters). `git` is limited to read-only subcommands and flags; repository config can make even those run programs (pager, fsmonitor, external diff), so each needs review before it's listed.
- PowerShell: always `Opaque` until it has its own analyser.

### 3.5 Rules and grants
- Shell patterns match one parsed command at a word boundary: `cargo test*` is read as `cargo test` + arguments, never `cargo testevil`.
- New path and network rules (`read:`, `write:`, `net:`) apply to every tool, shell included. Old `read_file:`/`write_file:` rules load as these.
- An ask carries the **exact grants** it offers, built by the decision function: one per access that needed asking, 5 at most. Clients show those and send back the chosen one; they never compute a rule.
- Never generalised (once only, or exact text): interpreters, shells, `sudo`, `env`, `xargs`, runners, `cd`, `Opaque`.
- An outside read offers "read this folder" for the session. Never offered for sensitive paths or top-level folders.
- An edit offers "accept edits in this project for this session", the same in both apps.
- Scopes: once, session, project, everywhere. Project grants are stored in **Pigeon's own state** keyed by project, not in the repository.
- The session file records the decision, the access, the rule and the scope.

### 3.6 Trust
Until the user trusts a folder, its `.pigeon/config.toml`, `.mcp.json` and project agents/skills can only **restrict** (deny and ask rules). Ignored: `mode`, allow rules, desktop permissions, MCP servers, LSP commands, hooks, provider URLs. One trust prompt lists what the project wants; trust is tied to a fingerprint of those files and ends when they change. `pigeon hooks trust` becomes part of it. `mode = "bypass"` is never taken from a project, trusted or not.

### 3.7 What this doesn't do
Analysing commands is not containment. `cargo test` runs project code that can do anything the user can. This layer asks the right question about what is *visible*; only the sandbox (on hold for the owner's design) limits what actually happens. The decision function returns accesses, so a sandbox can be configured from the same data, and "runs in the sandbox" becomes one more reason to allow at step 7.

## 4. Order of work

Each stage lands separately, with its tests, and leaves Pigeon working.

| Stage | What | Done when |
|---|---|---|
| 0 | Commit current work. Turn the probe into failing tests; run T3 and verify T5 | every row in §1 has a test |
| 1 | Trust (3.6). **First: T1–T3 need no mistake by the user beyond opening a folder** | an untrusted repo can't start, allow or redirect anything |
| 2 | Accesses + decision function, with today's shell behaviour as `Opaque` + exact rules (S1–S3 closed at once, at the cost of more prompts until stage 4) | mode × access × rule table test |
| 3 | Paths: resolution, workspace, scratch, sensitive/protected (P1–P5, T4) | symlink, `..`, missing-file and home tests |
| 4 | Shell analysis and read-only table (S1–S4) | tests below |
| 5 | Grants through agent, protocol, daemon, desktop, TUI, CLI (A1–A4); redirect check (N1) | both apps show the same choices for the same call |
| 6 | Migration and docs | old rules load; unsafe ones (`shell:bash*`, `shell:cd …*`, bare `shell`) are listed for review, not silently kept or dropped |

**Tests that check the model, not examples**
- Adding a command, redirection or substitution never makes a decision more permissive.
- Unparsed or unknown input is never allowed outside bypass and exact rules.
- Deny gives the same answer for every spelling of a path, and for every tool.
- Generated scripts run in a throwaway container with logged `execve`/file opens: everything that ran must appear in the analysis, or the analysis must have said `Opaque`.
- Fuzzing: no panics, bounded time.
- Replay of recorded sessions (including the 24-prompt design review) reports prompts before and after. Reported as measured, with no target that would push the rules towards being loose.

## 5. Decisions for the owner

1. **Deny rules in bypass.** Recommended: deny wins everywhere, as in Claude Code. Changes DESIGN §7.
2. **Sessions with no folder.** Recommended: no implicit access to home (3.3). More prompts there, but today such a session can read `~/.ssh` silently.
3. **Project grants outside the repository** (3.5). Recommended: yes. They stop travelling with the repo.
4. **`tree-sitter-bash`** adds a C grammar to the build. Recommended over a hand-written parser. The alternative, `brush-parser`, is pure Rust.

## 6. Not in this plan
The sandbox; a classifier ("auto" mode); the nudge for models that call tools endlessly; compaction's factual record; sub-agents inheriting the parent's window and vision settings.
