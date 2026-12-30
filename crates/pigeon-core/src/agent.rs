//! The agent loop: send the conversation, stream the answer, run the tools the
//! model asked for, send the results back, repeat until the model stops.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use futures::StreamExt;
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use tracing::{Instrument, info, info_span, warn};

use crate::events::{
    AgentEvent, ApprovalRequest, PermissionAsk, PermissionHandler, PermissionReply, StepAsk,
    StepReply,
};
use crate::message::{Block, Message, Role};
use crate::permission::{Mode, PermissionState, Verdict};
use crate::provider::{Effort, Event, Provider, ProviderRequest, StopReason, Usage};
use crate::session::{Record, SessionWriter};
use crate::tool::{Tool, ToolCtx, ToolKind, ToolOutput, ToolRegistry};

/// Added to the system prompt while the session is in plan mode.
/// How often in a row finished background commands start the agent again
/// without a message from the user.
const MAX_WAKES: u32 = 10;

const PLAN_MODE_PROMPT: &str = "\n\n# Plan only mode\nYou can read and search but not change anything. When asked to plan, \
study the code, then hand the plan over with submit_plan before you answer: the complete plan as text, and one step per \
piece of work that can be done and checked on its own. For every step give its substeps (concrete changes: files, functions, \
tests), the files it changes, the steps it depends on, and as blockers anything only the user can provide. Steps that don't \
depend on each other will be worked on at the same time, so don't leave out a dependency. End with a verification step. Once \
the plan is handed over, stop: don't try to make the changes (edits and commands are refused in this mode) and don't keep \
researching. Answer with a short summary of the plan and any questions; the user approves it or asks for changes.";

#[derive(Clone, Debug)]
pub struct AgentConfig {
    /// Model id sent to the provider, e.g. `claude-opus-5-5`.
    pub model: String,
    /// What the user sees, e.g. `anthropic:claude-opus-5-5`.
    pub model_label: String,
    pub system_prompt: String,
    pub max_tokens: u32,
    pub effort: Option<Effort>,
    pub max_turns: u32,
    /// Tool output longer than this (characters) keeps its head and tail.
    pub output_limit: usize,
    /// Pause before every model call and tool call.
    pub step: bool,
    /// False in headless mode: calls that need a prompt are denied.
    pub interactive: bool,
    /// Whether the model reads images. When false, images are refused.
    pub vision: bool,
    /// Images kept in requests (older ones are replaced by a note).
    pub keep_images: usize,
    /// Tokens the model takes in.
    pub context_window: u64,
    /// The window is only a default: nothing is known about the model.
    pub context_window_guessed: bool,
    pub compaction: crate::compact::CompactSettings,
    /// A sub-agent (its Stop hook event is SubagentStop).
    pub subagent: bool,
    /// Token limits.
    pub budget: crate::budget::Budget,
}

impl Default for AgentConfig {
    fn default() -> Self {
        Self {
            model: String::new(),
            model_label: String::new(),
            system_prompt: String::new(),
            max_tokens: 32_000,
            effort: None,
            max_turns: 50,
            output_limit: 30_000,
            step: false,
            interactive: true,
            vision: true,
            keep_images: 5,
            context_window: 128_000,
            context_window_guessed: false,
            compaction: crate::compact::CompactSettings::default(),
            subagent: false,
            budget: crate::budget::Budget::default(),
        }
    }
}

pub struct Agent {
    pub provider: Arc<dyn Provider>,
    pub tools: ToolRegistry,
    pub permissions: Arc<Mutex<PermissionState>>,
    pub ctx: ToolCtx,
    pub config: AgentConfig,
    pub messages: Vec<Message>,
    /// Usage summed over the whole session.
    pub usage: Usage,
    /// Input tokens of the most recent request (how full the context is).
    pub last_input_tokens: u64,
    events: mpsc::UnboundedSender<AgentEvent>,
    session: Option<SessionWriter>,
    /// Who answers permission questions; `None` means emit events (TUI).
    pub permission_handler: Option<Arc<dyn PermissionHandler>>,
    /// Session records tools asked for (e.g. the todo list), written after the batch.
    extra_records: Mutex<Vec<Record>>,
    /// While true, model text isn't streamed to the UI (compaction summaries).
    quiet: bool,
    /// Message count when automatic compaction last failed.
    compact_failed_at: Option<usize>,
    /// Set when automatic compaction freed too little: (the window it was for,
    /// tokens at which to try again).
    compact_guard: Option<(u64, u64)>,
    /// While set, only this tool is offered to the model.
    pub only_tool: Option<String>,
    /// Turns started by finished commands since the user's last message.
    wakes: u32,
    /// The plan waiting for the user's approval.
    pub plan: Option<crate::plan::PlanDraft>,
    /// Plans handed over in this turn, with the call that did.
    proposed: Mutex<Vec<(String, crate::plan::PlanDraft)>>,
    /// The task list written in this turn.
    turn_todos: Mutex<Option<Vec<crate::services::Todo>>>,
    /// The model the "context window is a guess" warning was given for.
    window_warned: Option<String>,
    /// The user's hooks (commands run on events).
    pub hooks: Option<Arc<dyn crate::hooks::Hooks>>,
    /// Where model usage is logged (daily budget, reports).
    pub usage_sink: Option<Arc<dyn crate::budget::UsageSink>>,
    /// Budget warnings already given (80% of the agent's, of the day's).
    budget_warned: (bool, bool),
    /// Who answers `ask_user` questions; `None` means emit events (TUI).
    pub prompter: Option<Arc<dyn crate::events::UserPrompter>>,
    /// Lets the `task` tool give sub-agents their own model.
    pub model_resolver: Option<crate::services::ModelResolver>,
    /// Tools that appear at runtime (MCP servers).
    pub tool_sources: Vec<Arc<dyn crate::tool::ToolSource>>,
}

/// What auto mode made of a call.
#[derive(PartialEq)]
enum AutoCheck {
    /// Not auto mode, or nothing for it to decide.
    Off,
    Allowed,
    /// Left to the user, and why.
    Ask(String),
}

struct ToolCallReq {
    id: String,
    name: String,
    input: Value,
}

impl Agent {
    pub fn new(
        provider: Arc<dyn Provider>,
        tools: ToolRegistry,
        permissions: Arc<Mutex<PermissionState>>,
        mut ctx: ToolCtx,
        config: AgentConfig,
        events: mpsc::UnboundedSender<AgentEvent>,
    ) -> Self {
        ctx.processes.set_events(events.clone());
        ctx.permissions = Some(permissions.clone());
        Self {
            provider,
            tools,
            permissions,
            ctx,
            config,
            messages: Vec::new(),
            usage: Usage::default(),
            last_input_tokens: 0,
            events,
            session: None,
            permission_handler: None,
            extra_records: Mutex::new(Vec::new()),
            prompter: None,
            model_resolver: None,
            tool_sources: Vec::new(),
            quiet: false,
            compact_failed_at: None,
            compact_guard: None,
            window_warned: None,
            only_tool: None,
            wakes: 0,
            plan: None,
            proposed: Mutex::default(),
            turn_todos: Mutex::default(),
            hooks: None,
            usage_sink: None,
            budget_warned: (false, false),
        }
    }

    pub fn set_session(&mut self, s: SessionWriter) {
        self.plan = crate::session::load_plan(&s.path);
        self.session = Some(s);
    }

    pub fn session_path(&self) -> Option<&std::path::Path> {
        self.session.as_ref().map(|s| s.path.as_path())
    }

    pub fn session_id(&self) -> Option<&str> {
        self.session.as_ref().map(|s| s.id.as_str())
    }

    /// Switch model or provider. The conversation is kept.
    pub fn set_provider(&mut self, provider: Arc<dyn Provider>, model: String, label: String) {
        self.provider = provider;
        self.config.model = model;
        self.config.model_label = label.clone();
        self.record(Record::ModelChange { model: label });
    }

    /// Run the hooks of `event` with the common fields added; None if there are none.
    async fn hook(
        &self,
        event: &str,
        tool: Option<&str>,
        mut payload: Value,
    ) -> Option<crate::hooks::HookOutcome> {
        let hooks = self.hooks.clone()?;
        if !hooks.has(event, tool) {
            return None;
        }
        payload["session_id"] = json!(self.session_id().unwrap_or(""));
        payload["transcript_path"] = json!(
            self.session_path()
                .map(|p| p.display().to_string())
                .unwrap_or_default()
        );
        payload["cwd"] = json!(self.ctx.project_root.display().to_string());
        payload["permission_mode"] = json!(self.permissions.lock().unwrap().mode.label());
        payload["hook_event_name"] = json!(event);
        let out = hooks.run(event, tool, payload).await;
        for r in &out.ran {
            let text = if r.stderr.trim().is_empty() {
                &r.stdout
            } else {
                &r.stderr
            };
            self.emit(AgentEvent::Hook {
                event: event.into(),
                command: r.command.clone(),
                exit_code: r.exit_code,
                output: text.chars().take(2000).collect(),
            });
        }
        Some(out)
    }

    /// Notification hooks (permission prompts, questions), in the background.
    fn notify_hook(&self, message: String) {
        let Some(hooks) = self.hooks.clone() else {
            return;
        };
        if !hooks.has("Notification", None) {
            return;
        }
        let payload = json!({
            "session_id": self.session_id().unwrap_or(""),
            "transcript_path": self.session_path().map(|p| p.display().to_string()).unwrap_or_default(),
            "cwd": self.ctx.project_root.display().to_string(),
            "hook_event_name": "Notification",
            "message": message,
        });
        tokio::spawn(async move {
            hooks.run("Notification", None, payload).await;
        });
    }

    /// SessionStart hooks (`source`: startup, resume, clear, compact). Their output
    /// is added to the system prompt (before the first request, so it's cached).
    pub async fn session_start(&mut self, source: &str) {
        if let Some(o) = self
            .hook("SessionStart", None, json!({"source": source}))
            .await
            && let Some(ctx) = o.context_text()
        {
            self.config.system_prompt.push_str(&format!(
                "\n\n# From the user's SessionStart hooks\n{ctx}\n"
            ));
        }
    }

    /// SessionEnd hooks (`reason`: exit, clear, other).
    pub async fn session_end(&self, reason: &str) {
        self.hook("SessionEnd", None, json!({"reason": reason}))
            .await;
    }

    /// If a budget is used up, the message to stop with; warns once at 80%.
    fn budget_check(&mut self) -> Option<String> {
        use crate::budget::{human, weighted};
        let b = self.config.budget.clone();
        let mine = weighted(&self.usage);
        if let Some(limit) = b.per_agent {
            if mine >= limit {
                return Some(format!(
                    "Token budget reached: this session used {} of its {} tokens. Raise it with /budget <tokens> (or [budget] per_session in config).",
                    human(mine),
                    human(limit)
                ));
            }
            if !self.budget_warned.0 && mine * 10 >= limit * 8 {
                self.budget_warned.0 = true;
                self.emit(AgentEvent::Warning(format!(
                    "This agent has used {} of its {} token budget.",
                    human(mine),
                    human(limit)
                )));
            }
        }
        if let (Some(limit), Some(sink)) = (b.daily, &self.usage_sink) {
            let today = sink.today();
            if today >= limit {
                return Some(format!(
                    "Daily token budget reached: {} of {} used today by all agents. Raise [budget] daily in config.",
                    human(today),
                    human(limit)
                ));
            }
            if !self.budget_warned.1 && today * 10 >= limit * 8 {
                self.budget_warned.1 = true;
                self.emit(AgentEvent::Warning(format!(
                    "{} of today's {} token budget is used.",
                    human(today),
                    human(limit)
                )));
            }
        }
        None
    }

    /// Where this agent's events go (for work started outside a turn).
    pub fn event_sender(&self) -> mpsc::UnboundedSender<AgentEvent> {
        self.events.clone()
    }

    /// Tokens the next request would use (reported, or estimated).
    pub fn context_used(&self) -> u64 {
        let req = self.build_request();
        let est = crate::estimate_tokens(
            req.system.len()
                + req
                    .tools
                    .iter()
                    .map(|t| t.description.len() + t.schema.to_string().len())
                    .sum::<usize>()
                + req.messages.iter().map(|m| m.char_len()).sum::<usize>(),
        );
        est.max(self.last_input_tokens)
    }

    /// Replace older messages with a summary written by the model.
    /// Returns (tokens before, tokens after).
    pub async fn compact(
        &mut self,
        instructions: Option<&str>,
        auto: bool,
        cancel: &CancellationToken,
    ) -> anyhow::Result<(u64, u64)> {
        if let Some(o) = self
            .hook(
                "PreCompact",
                None,
                json!({"trigger": if auto { "auto" } else { "manual" }, "custom_instructions": instructions.unwrap_or("")}),
            )
            .await
            && let Some(r) = o.block
        {
            anyhow::bail!("a PreCompact hook stopped it: {r}");
        }
        let before = self.context_used();
        let mut at =
            crate::compact::split_point(&self.messages, self.config.compaction.keep_recent_turns);
        if at == 0 {
            at = crate::compact::split_within_turn(&self.messages, 2);
        }
        if at == 0 {
            at = crate::compact::split_within_turn(&self.messages, 1);
        }
        if at == 0 {
            anyhow::bail!("there's nothing to compact yet");
        }
        let mut older = self.messages[..at].to_vec();
        let mut ask = crate::compact::SUMMARY_PROMPT.to_string();
        if let Some(i) = instructions.filter(|i| !i.trim().is_empty()) {
            ask.push_str(&format!("\n\nAlso, from the user: {}", i.trim()));
        }
        match older.last_mut() {
            Some(m) if m.role == Role::User => m.content.push(Block::Text { text: ask }),
            _ => older.push(Message::user_text(ask)),
        }
        // Same system prompt and tools as usual, so the cached prefix is reused.
        let req = self.request_for(&older);
        self.quiet = true;
        let r = self.stream_response(req, cancel).await;
        self.quiet = false;
        let (blocks, _, stop) = match r {
            // Even the older part is too long: shorten its tool output.
            Err(e) if is_context_error(&format!("{e:#}")) => {
                crate::compact::shorten_outputs(&mut older, 1000);
                let req = self.request_for(&older);
                self.quiet = true;
                let r = self.stream_response(req, cancel).await;
                self.quiet = false;
                r?
            }
            r => r?,
        };
        if stop == StopReason::Cancelled {
            anyhow::bail!("cancelled");
        }
        let summary = Message::assistant(blocks).text();
        if summary.trim().len() < 40 {
            anyhow::bail!("the model didn't write a usable summary");
        }
        // Notes the summary may miss: files to re-read before editing.
        let mut files: Vec<String> = self
            .ctx
            .read_files
            .lock()
            .unwrap()
            .keys()
            .map(|p| p.display().to_string())
            .collect();
        files.sort();
        files.truncate(40);
        let notes = if files.is_empty() {
            String::new()
        } else {
            format!(
                "Files read earlier (read them again before editing; their contents aren't in this summary):\n{}",
                files
                    .iter()
                    .map(|f| format!("- {f}"))
                    .collect::<Vec<_>>()
                    .join("\n")
            )
        };
        let kept = self.messages[at..].to_vec();
        self.messages = crate::compact::apply(&summary, &notes, kept);
        // The model must read files again before editing them.
        self.ctx.read_files.lock().unwrap().clear();
        self.record(Record::Compact {
            messages: self.messages.clone(),
        });
        self.last_input_tokens = 0;
        let after = self.context_used();
        info!(before, after, auto, "compacted");
        self.emit(AgentEvent::Compacted {
            before,
            after,
            auto,
        });
        self.guard_compaction(after, auto);
        Ok((before, after))
    }

    /// Tokens at which automatic compaction starts.
    fn compact_trigger(&self) -> f64 {
        self.config.compaction.threshold * self.config.context_window as f64
    }

    /// After a compaction that left the context nearly full, hold off the next
    /// one: otherwise every step or two would compact again.
    fn guard_compaction(&mut self, after: u64, auto: bool) {
        let window = self.config.context_window;
        if window == 0 || (after as f64) < 0.75 * self.compact_trigger() {
            self.compact_guard = None;
            return;
        }
        if !auto {
            return;
        }
        let ceiling = (window as f64 * self.config.compaction.threshold.max(0.95)) as u64;
        // With a guessed window, carry on until the provider says it's full.
        // With a known one, use what's left of it, unless there's nothing left.
        let resume = if self.config.context_window_guessed || after >= ceiling / 10 * 9 {
            u64::MAX
        } else {
            ceiling
        };
        let first = self.compact_guard.is_none_or(|(w, _)| w != window);
        self.compact_guard = Some((window, resume));
        if first {
            let label = &self.config.model_label;
            self.emit(AgentEvent::Warning(format!(
                "Compacting freed little: {after} of {window} tokens are still in use, so Pigeon will compact less often. \
                 If {label} takes more than that, set `context_window` under [models.\"{label}\"] in the config; \
                 otherwise start a new session or switch to a model with a larger context."
            )));
        }
    }

    /// Say once per model that its context window is a guess.
    fn warn_guessed_window(&mut self) {
        let label = self.config.model_label.clone();
        if !self.config.context_window_guessed
            || self.config.subagent
            || self.window_warned.as_ref() == Some(&label)
        {
            return;
        }
        self.emit(AgentEvent::Warning(format!(
            "Pigeon doesn't know {label}'s context window and assumes {} tokens. Set `context_window` under [models.\"{label}\"] in the config.",
            self.config.context_window
        )));
        self.window_warned = Some(label);
    }

    fn needs_compaction(&self) -> bool {
        let c = &self.config.compaction;
        // Don't retry a failed attempt until the conversation has grown.
        self.compact_failed_at != Some(self.messages.len())
            && c.auto
            && self.config.context_window > 0
            && {
                let used = self.context_used();
                used as f64 >= self.compact_trigger()
                    && self
                        .compact_guard
                        .is_none_or(|(w, at)| w != self.config.context_window || used >= at)
            }
    }

    pub fn clear(&mut self) {
        self.messages.clear();
        self.compact_guard = None;
        self.plan = None;
        self.last_input_tokens = 0;
        self.record(Record::Clear);
    }

    pub fn record_mode(&mut self, mode: Mode) {
        self.record(Record::ModeChange {
            mode: mode.label().into(),
        });
    }

    fn record(&mut self, r: Record) {
        if let Some(s) = &mut self.session
            && let Err(e) = s.append(&r)
        {
            warn!("could not write session: {e}");
        }
    }

    /// A sender for this agent's event stream (for messages from outside the loop).
    pub fn events_sender(&self) -> mpsc::UnboundedSender<AgentEvent> {
        self.events.clone()
    }

    fn emit(&self, e: AgentEvent) {
        let _ = self.events.send(e);
    }

    fn push(&mut self, m: Message) {
        self.record(Record::Message { message: m.clone() });
        // Merge consecutive user messages (e.g. after a failed request).
        if let (Some(last), Role::User) = (self.messages.last_mut(), m.role)
            && last.role == Role::User
        {
            last.content.extend(m.content);
            return;
        }
        self.messages.push(m);
    }

    fn planning(&self) -> bool {
        self.permissions
            .lock()
            .map(|p| p.mode == Mode::Plan)
            .unwrap_or(false)
    }

    /// The request the next model call would send.
    pub fn build_request(&self) -> ProviderRequest {
        self.request_for(&self.messages)
    }

    /// A request with the agent's system prompt and tools and these messages.
    fn request_for(&self, history: &[Message]) -> ProviderRequest {
        let pname = self.provider.name().to_string();
        let mut messages: Vec<Message> = history
            .iter()
            .map(|m| Message {
                role: m.role,
                content: m
                    .content
                    .iter()
                    .filter(|b| !matches!(b, Block::Opaque { provider, .. } if *provider != pname))
                    .cloned()
                    .collect(),
            })
            .filter(|m| !m.content.is_empty())
            .collect();
        prune_images(&mut messages, self.config.keep_images);
        let mut system = self.config.system_prompt.clone();
        if self.planning() {
            system.push_str(if self.config.subagent {
                "\n\n# Plan only mode\nYou can read and search but not change anything: edits and commands are refused."
            } else {
                PLAN_MODE_PROMPT
            });
        }
        for s in &self.tool_sources {
            if let Some(extra) = s.prompt_section() {
                system.push_str("\n\n");
                system.push_str(&extra);
            }
        }
        ProviderRequest {
            model: self.config.model.clone(),
            system,
            messages,
            tools: self.all_specs(),
            max_tokens: self.config.max_tokens,
            effort: self.config.effort,
        }
    }

    /// Built-in tools, then runtime tools (each list in a stable order).
    pub fn all_specs(&self) -> Vec<crate::provider::ToolSpec> {
        if let Some(only) = &self.only_tool {
            return self
                .tools
                .specs()
                .into_iter()
                .filter(|t| t.name == *only)
                .collect();
        }
        let mut specs = self.tools.specs();
        // Only for planning (and the sub-agents that were given it).
        if !self.planning() && !self.config.subagent {
            specs.retain(|t| t.name != crate::plan::SUBMIT_PLAN);
        }
        for s in &self.tool_sources {
            let mut more = s.specs();
            more.sort_by(|a, b| a.name.cmp(&b.name));
            specs.extend(
                more.into_iter()
                    .filter(|m| self.tools.get(&m.name).is_none()),
            );
        }
        specs
    }

    /// A tool by name: built-in first, then runtime sources.
    pub fn find_tool(&self, name: &str) -> Option<Arc<dyn Tool>> {
        self.tools
            .get(name)
            .or_else(|| self.tool_sources.iter().find_map(|s| s.get(name)))
    }

    /// Estimated tokens of the next request, by part.
    pub fn context_breakdown(&self) -> ContextBreakdown {
        let req = self.build_request();
        let tools_chars: usize = req
            .tools
            .iter()
            .map(|t| t.name.len() + t.description.len() + t.schema.to_string().len())
            .sum();
        let msg_chars: usize = req.messages.iter().map(|m| m.char_len()).sum();
        let mut largest = None::<(String, usize)>;
        for m in &self.messages {
            for b in &m.content {
                if let Block::ToolResult { output, id, .. } = b
                    && largest.as_ref().is_none_or(|(_, n)| output.len() > *n)
                {
                    let name = crate::message::tool_name_for_id(&self.messages, id)
                        .unwrap_or("tool")
                        .to_string();
                    largest = Some((name, output.len()));
                }
            }
        }
        ContextBreakdown {
            system: crate::estimate_tokens(req.system.len()),
            tools: crate::estimate_tokens(tools_chars),
            tool_count: req.tools.len(),
            messages: crate::estimate_tokens(msg_chars),
            message_count: req.messages.len(),
            largest_result: largest.map(|(n, c)| (n, crate::estimate_tokens(c))),
            last_reported_input: self.last_input_tokens,
            session_input: self.usage.input + self.usage.cache_read + self.usage.cache_write,
            cache_read: self.usage.cache_read,
            cache_write: self.usage.cache_write,
        }
    }

    /// Run one user request to completion.
    pub async fn run(&mut self, prompt: String, cancel: CancellationToken) -> StopReason {
        self.run_with_images(prompt, Vec::new(), cancel).await
    }

    /// Run a turn whose message has images attached.
    pub async fn run_with_images(
        &mut self,
        prompt: String,
        images: Vec<crate::image::ImageRef>,
        cancel: CancellationToken,
    ) -> StopReason {
        let span = info_span!("request", model = %self.config.model_label);
        self.run_inner(Some(prompt), images, cancel)
            .instrument(span)
            .await
    }

    /// Go on because background commands finished; the user said nothing new.
    pub async fn run_finished_commands(&mut self, cancel: CancellationToken) -> StopReason {
        let span = info_span!("request", model = %self.config.model_label);
        self.run_inner(None, Vec::new(), cancel)
            .instrument(span)
            .await
    }

    /// Background commands that ended since the model last heard. Sub-agents
    /// leave them to the main agent, which outlives them.
    fn finished_commands(&self) -> Vec<Block> {
        if self.config.subagent {
            return Vec::new();
        }
        self.ctx
            .processes
            .take_finished()
            .into_iter()
            .map(|text| Block::Notice { text })
            .collect()
    }

    /// The refusal for models that can't read images.
    pub fn no_vision_message(&self) -> String {
        format!(
            "{} can't read images. Switch to a model that can (/model), or set `vision = true` for it under [models] if it does.",
            self.config.model_label
        )
    }

    async fn run_inner(
        &mut self,
        prompt: Option<String>,
        images: Vec<crate::image::ImageRef>,
        cancel: CancellationToken,
    ) -> StopReason {
        let started = Instant::now();
        // Give runtime tools (MCP servers) a moment to finish starting.
        for s in self.tool_sources.clone() {
            tokio::select! {
                _ = s.ready() => {}
                _ = cancel.cancelled() => break,
            }
        }
        if !images.is_empty() && !self.config.vision {
            self.emit(AgentEvent::Error(self.no_vision_message()));
            return self.finish(StopReason::Other("error".into()), started);
        }
        let mut content = Vec::new();
        if let Some(mut prompt) = prompt {
            self.wakes = 0;
            if let Some(o) = self
                .hook("UserPromptSubmit", None, json!({"prompt": prompt}))
                .await
            {
                if let Some(r) = o.stop.clone().or(o.block.clone()) {
                    self.emit(AgentEvent::Warning(format!(
                        "A UserPromptSubmit hook stopped this message: {r}"
                    )));
                    return self.finish(StopReason::Other("blocked by hook".into()), started);
                }
                if let Some(ctx) = o.context_text() {
                    prompt.push_str(&format!("\n\n<hook-context>\n{ctx}\n</hook-context>"));
                }
            }
            content = self.finished_commands();
            content.push(Block::Text { text: prompt });
            content.extend(images.into_iter().map(Block::Image));
        } else {
            self.wakes += 1;
            content.extend(self.finished_commands());
            if content.is_empty() {
                return self.finish(StopReason::EndTurn, started);
            }
        }
        self.push(Message {
            role: Role::User,
            content,
        });
        self.proposed.lock().unwrap().clear();
        *self.turn_todos.lock().unwrap() = None;
        self.warn_guessed_window();
        let mut stop_continues = 0u32;
        let mut context_retry = false;
        let mut last_sig = String::new();
        let mut repeats = 0u32;

        for turn in 1..=self.config.max_turns {
            if cancel.is_cancelled() {
                return self.finish(StopReason::Cancelled, started);
            }
            self.emit(AgentEvent::TurnStarted { turn });
            if self.config.step
                && self
                    .step_gate(format!("model call (turn {turn})"), &cancel)
                    .await
                    != StepReply::Continue
            {
                return self.finish(StopReason::Cancelled, started);
            }

            if let Some(msg) = self.budget_check() {
                self.emit(AgentEvent::Error(msg));
                return self.finish(StopReason::Other("budget".into()), started);
            }
            if self.needs_compaction() {
                if let Err(e) = self.compact(None, true, &cancel).await {
                    self.compact_failed_at = Some(self.messages.len());
                    warn!(error = %format!("{e:#}"), "automatic compaction failed");
                    self.emit(AgentEvent::Warning(format!(
                        "The conversation is close to the context limit and couldn't be compacted: {e:#}"
                    )));
                }
                if cancel.is_cancelled() {
                    return self.finish(StopReason::Cancelled, started);
                }
            }
            let req = self.build_request();
            let est = crate::estimate_tokens(
                req.system.len() + req.messages.iter().map(|m| m.char_len()).sum::<usize>(),
            );
            self.emit(AgentEvent::RequestSent {
                turn,
                provider: self.provider.name().into(),
                model: req.model.clone(),
                messages: req.messages.len(),
                tools: req.tools.len(),
                est_tokens: est,
            });
            info!(
                turn,
                messages = req.messages.len(),
                est_tokens = est,
                "model call"
            );
            let t0 = Instant::now();
            let (blocks, invalid, stop) = match self.stream_response(req, &cancel).await {
                Ok(x) => x,
                Err(e) => {
                    let msg = format!("{e:#}");
                    // Too long for the model: compact and try once more.
                    if !context_retry && is_context_error(&msg) {
                        context_retry = true;
                        // The guess was too large: less than this fits.
                        if self.config.context_window_guessed {
                            self.config.context_window = self
                                .config
                                .context_window
                                .min(self.context_used())
                                .max(8_000);
                        }
                        warn!(error = %msg, "context too long; compacting");
                        if self.compact(None, true, &cancel).await.is_ok() {
                            continue;
                        }
                    }
                    warn!(error = %msg, "model call failed");
                    self.emit(AgentEvent::Error(msg));
                    return self.finish(StopReason::Other("error".into()), started);
                }
            };
            context_retry = false;
            info!(turn, ms = t0.elapsed().as_millis() as u64, stop = %stop.label(), "model response");

            let msg = Message::assistant(blocks);
            let calls: Vec<ToolCallReq> = msg
                .tool_calls()
                .into_iter()
                .map(|(id, name, input)| ToolCallReq {
                    id: id.into(),
                    name: name.into(),
                    input: input.clone(),
                })
                .collect();
            if !msg.content.is_empty() {
                self.emit(AgentEvent::AssistantMessage(msg.clone()));
                self.push(msg);
            }

            if stop == StopReason::Cancelled {
                if !calls.is_empty() {
                    let results = calls
                        .iter()
                        .map(|c| Block::ToolResult {
                            id: c.id.clone(),
                            output: "Cancelled by the user.".into(),
                            is_error: true,
                            images: vec![],
                        })
                        .collect();
                    self.push(Message {
                        role: Role::User,
                        content: results,
                    });
                }
                return self.finish(StopReason::Cancelled, started);
            }
            if calls.is_empty() {
                // A command finished while the model wrote its answer.
                if stop == StopReason::EndTurn && turn < self.config.max_turns {
                    let content = self.finished_commands();
                    if !content.is_empty() {
                        self.push(Message {
                            role: Role::User,
                            content,
                        });
                        continue;
                    }
                }
                // Stop hooks can send the agent back to work (at most 3 times).
                if stop == StopReason::EndTurn && stop_continues < 3 {
                    let ev = if self.config.subagent {
                        "SubagentStop"
                    } else {
                        "Stop"
                    };
                    if let Some(o) = self
                        .hook(ev, None, json!({"stop_hook_active": stop_continues > 0}))
                        .await
                    {
                        if let Some(r) = o.stop {
                            self.emit(AgentEvent::Warning(format!(
                                "A {ev} hook ended the session: {r}"
                            )));
                        } else if let Some(r) = o.block {
                            stop_continues += 1;
                            self.push(Message::user_text(format!("[{ev} hook] {r}")));
                            continue;
                        }
                    }
                }
                return self.finish(stop, started);
            }

            for c in &calls {
                let sig = format!("{}:{}", c.name, c.input);
                if sig == last_sig {
                    repeats += 1;
                    if repeats + 1 >= 3 {
                        let w = format!(
                            "The model called {} with identical input {} times in a row.",
                            c.name,
                            repeats + 1
                        );
                        warn!("{w}");
                        self.emit(AgentEvent::Warning(w));
                    }
                } else {
                    last_sig = sig;
                    repeats = 0;
                }
            }

            let mut results = self.run_tools(calls, &invalid, &cancel).await;
            results.extend(self.finished_commands());
            self.push(Message {
                role: Role::User,
                content: results,
            });
            if cancel.is_cancelled() {
                return self.finish(StopReason::Cancelled, started);
            }
        }
        let w = format!("Stopped after {} turns (max_turns).", self.config.max_turns);
        self.emit(AgentEvent::Warning(w));
        self.finish(StopReason::MaxTurns, started)
    }

    fn finish(&mut self, stop: StopReason, started: Instant) -> StopReason {
        if stop == StopReason::EndTurn {
            self.offer_plan();
        }
        if !self.config.subagent {
            // After an interruption or error, and after many turns without the
            // user, finished commands wait for the user's next message.
            let often = self.wakes >= MAX_WAKES;
            if often && stop == StopReason::EndTurn {
                self.emit(AgentEvent::Warning(format!(
                    "Pigeon went on by itself {MAX_WAKES} times after background commands. It waits for your next message now."
                )));
            }
            self.ctx
                .processes
                .hold_wakes(often || stop != StopReason::EndTurn);
        }
        let duration_ms = started.elapsed().as_millis();
        info!(stop = %stop.label(), ms = duration_ms as u64, "request finished");
        self.emit(AgentEvent::TurnFinished {
            stop: stop.clone(),
            duration_ms,
        });
        stop
    }

    /// The plan of the turn that just ended normally: handed over with
    /// `submit_plan`, or in plan mode written as a task list or a checklist in
    /// the answer. It waits for the user's approval.
    fn offer_plan(&mut self) {
        let proposed = std::mem::take(&mut *self.proposed.lock().unwrap());
        let todos = self.turn_todos.lock().unwrap().take();
        // This turn: the messages after the user's last prompt.
        let start = self
            .messages
            .iter()
            .rposition(|m| {
                m.role == Role::User && m.content.iter().any(|b| matches!(b, Block::Text { .. }))
            })
            .unwrap_or(0);
        let turn = &self.messages[start..];
        // Calls can finish in any order; the last one the model made counts.
        let order: Vec<&str> = turn
            .iter()
            .flat_map(|m| m.tool_calls())
            .map(|(id, _, _)| id)
            .collect();
        let last = proposed
            .into_iter()
            .max_by_key(|(id, _)| order.iter().rposition(|o| o == id));
        // A list from todo_write is on screen already, with its own statuses.
        let mut listed = false;
        let draft = match last {
            Some((_, d)) => d,
            None => {
                if !self.planning() {
                    return;
                }
                let answer: String = turn
                    .iter()
                    .filter(|m| m.role == Role::Assistant)
                    .map(|m| m.text())
                    .filter(|t| !t.trim().is_empty())
                    .collect::<Vec<_>>()
                    .join("\n");
                let todos = todos.filter(|t| !t.is_empty());
                listed = todos.is_some();
                let todos =
                    todos.unwrap_or_else(|| crate::services::checklist_from_markdown(&answer));
                if todos.len() < 2 {
                    return;
                }
                let title = turn.first().map(|m| m.text()).unwrap_or_default();
                match crate::plan::PlanDraft::from_checklist(&title, &answer, &todos) {
                    Ok(d) => d,
                    Err(e) => {
                        warn!("the checklist isn't a plan: {e}");
                        return;
                    }
                }
            }
        };
        if self.plan.as_ref().is_some_and(|p| p.same_as(&draft)) {
            return;
        }
        let draft = draft.following(self.plan.as_ref());
        self.plan = Some(draft.clone());
        if !listed {
            self.emit(AgentEvent::Todos(draft.todos()));
            self.record(Record::Todos {
                todos: draft.todos(),
            });
        }
        self.record(Record::Plan {
            draft: draft.clone(),
        });
        self.emit(AgentEvent::Plan(Box::new(draft)));
    }

    /// The user approved the plan: the next one starts fresh.
    pub fn plan_approved(&mut self, draft_id: &str) {
        if self.plan.as_ref().is_some_and(|p| p.id == draft_id) {
            self.plan = None;
        }
        self.record(Record::PlanApproved {
            draft_id: draft_id.into(),
        });
    }

    async fn step_gate(&self, what: String, cancel: &CancellationToken) -> StepReply {
        let (ask, rx) = StepAsk::new(what);
        self.emit(AgentEvent::Step(ask));
        tokio::select! {
            r = rx => r.unwrap_or(StepReply::Abort),
            _ = cancel.cancelled() => StepReply::Abort,
        }
    }

    /// Stream one response. Returns the assembled blocks, the ids of tool
    /// calls whose arguments were not valid JSON, and the stop reason.
    async fn stream_response(
        &mut self,
        req: ProviderRequest,
        cancel: &CancellationToken,
    ) -> anyhow::Result<(Vec<Block>, HashMap<String, String>, StopReason)> {
        let mut asm = Assembler::new(self.provider.name());
        let mut stream = tokio::select! {
            s = self.provider.stream(req) => s?,
            _ = cancel.cancelled() => {
                let (b, i) = asm.finish();
                return Ok((b, i, StopReason::Cancelled));
            }
        };
        loop {
            tokio::select! {
                _ = cancel.cancelled() => {
                    let (b, i) = asm.finish();
                    return Ok((b, i, StopReason::Cancelled));
                }
                item = stream.next() => match item {
                    None => break,
                    Some(Err(e)) => return Err(e),
                    Some(Ok(ev)) => {
                        match &ev {
                            Event::TextDelta { text } if !self.quiet => self.emit(AgentEvent::TextDelta(text.clone())),
                            Event::Usage { usage } => {
                                self.usage.add(usage);
                                if let Some(sink) = &self.usage_sink {
                                    sink.record(&self.config.model_label, self.session_id().unwrap_or(""), usage);
                                }
                                if usage.input > 0 {
                                    self.last_input_tokens = usage.input + usage.cache_read + usage.cache_write;
                                }
                                self.emit(AgentEvent::Usage(usage.clone()));
                                self.record(Record::Usage { usage: usage.clone() });
                            }
                            _ => {}
                        }
                        asm.push(ev);
                    }
                }
            }
        }
        let has_tools = asm.has_tools();
        let stop = match asm.stop.clone() {
            Some(s) => s,
            None if has_tools => StopReason::ToolUse,
            None => StopReason::EndTurn,
        };
        let (b, i) = asm.finish();
        Ok((b, i, stop))
    }

    fn auto_mode(&self) -> bool {
        self.permissions.lock().unwrap().mode == Mode::Auto
    }

    /// Auto mode's say on a call the rules allow or would ask about.
    #[allow(clippy::too_many_arguments)]
    async fn auto_check(
        &mut self,
        verdict: Verdict,
        call: &ToolCallReq,
        tool: &Arc<dyn Tool>,
        kind: ToolKind,
        subject: &str,
        outside: bool,
        cancel: &CancellationToken,
    ) -> (Verdict, AutoCheck) {
        match (&verdict, kind) {
            // Edits run, except to files that change what runs later.
            (Verdict::Allow, ToolKind::Write) => {
                let ruled = self
                    .permissions
                    .lock()
                    .unwrap()
                    .matching_allow(&call.name, subject)
                    .is_some();
                let paths = tool.paths(&call.input, &self.ctx);
                if !ruled && paths.iter().any(|p| crate::auto::protected(p)) {
                    let why = "It changes settings that decide what runs later.";
                    return (Verdict::Ask, AutoCheck::Ask(why.into()));
                }
                (verdict, AutoCheck::Off)
            }
            // Outside the project the user decides, and always about the desktop.
            (Verdict::Ask, ToolKind::Execute | ToolKind::Network | ToolKind::Write) if !outside => {
                match self.auto_review(call, kind, subject, cancel).await {
                    Ok(()) => (Verdict::Allow, AutoCheck::Allowed),
                    Err(why) => (verdict, AutoCheck::Ask(why)),
                }
            }
            _ => (verdict, AutoCheck::Off),
        }
    }

    /// Ask the model, in a request of its own, whether a call can run without
    /// the user. `Err` says why the user should decide.
    async fn auto_review(
        &mut self,
        call: &ToolCallReq,
        kind: ToolKind,
        subject: &str,
        cancel: &CancellationToken,
    ) -> Result<(), String> {
        if kind == ToolKind::Execute
            && let Some(why) = crate::auto::always_ask(subject)
        {
            return Err(why.into());
        }
        let folders = format!(
            "{} (commands start in {})",
            self.ctx.project_root.display(),
            self.ctx.cwd.lock().unwrap().display()
        );
        let ask = crate::auto::question(
            &self.messages,
            self.config.subagent,
            &folders,
            &call.name,
            kind,
            &call.input,
        )?;
        let req = ProviderRequest {
            model: self.config.model.clone(),
            system: crate::auto::REVIEW_PROMPT.into(),
            messages: vec![Message::user_text(ask)],
            tools: vec![],
            max_tokens: 2_000,
            effort: None,
        };
        let provider = self.provider.clone();
        let mut text = String::new();
        let mut used = Usage::default();
        let run = async {
            let mut stream = provider.stream(req).await?;
            let mut stop = None;
            while let Some(ev) = stream.next().await {
                match ev? {
                    Event::TextDelta { text: t } => text.push_str(&t),
                    Event::Usage { usage } => used.add(&usage),
                    Event::Stop { reason } => stop = Some(reason),
                    _ => {}
                }
            }
            anyhow::Ok(stop)
        };
        let done = tokio::select! {
            r = tokio::time::timeout(std::time::Duration::from_secs(45), run) => r,
            _ = cancel.cancelled() => return Err("Cancelled.".into()),
        };
        self.count_review(&call.id, used);
        match done {
            Ok(Ok(Some(StopReason::EndTurn))) => crate::auto::answer(&text),
            Ok(Ok(_)) => Err("The automatic check gave no clear answer.".into()),
            Ok(Err(e)) => {
                tracing::warn!("auto mode check failed: {e:#}");
                Err("The automatic check failed.".into())
            }
            Err(_) => Err("The automatic check took too long.".into()),
        }
    }

    /// The check's tokens count towards usage and budgets, not towards how
    /// full this conversation's context is.
    fn count_review(&mut self, call_id: &str, usage: Usage) {
        if usage == Usage::default() {
            return;
        }
        self.usage.add(&usage);
        if let Some(sink) = &self.usage_sink {
            sink.record(
                &self.config.model_label,
                self.session_id().unwrap_or(""),
                &usage,
            );
        }
        self.record(Record::Usage {
            usage: usage.clone(),
        });
        let ev = AgentEvent::Usage(usage);
        self.emit(if self.config.subagent {
            ev
        } else {
            AgentEvent::SubAgent {
                call_id: call_id.into(),
                agent: "auto".into(),
                model: self.config.model_label.clone(),
                event: Box::new(ev),
            }
        });
    }

    async fn run_tools(
        &mut self,
        calls: Vec<ToolCallReq>,
        invalid: &HashMap<String, String>,
        cancel: &CancellationToken,
    ) -> Vec<Block> {
        let n = calls.len();
        let mut results: Vec<Option<(Block, Option<Record>)>> = (0..n).map(|_| None).collect();
        let mut batch: Vec<(usize, ToolCallReq, Arc<dyn Tool>)> = Vec::new();

        for (i, call) in calls.into_iter().enumerate() {
            if cancel.is_cancelled() {
                results[i] = Some((err_block(&call.id, "Cancelled by the user."), None));
                continue;
            }
            if let Some(e) = invalid.get(&call.id) {
                self.emit_started(&call, None);
                let msg = format!(
                    "Your arguments for {} were not valid JSON ({e}). Send the call again with a valid JSON object.",
                    call.name
                );
                self.emit_finished(&call, &ToolOutput::error(&msg), 0);
                results[i] = Some((err_block(&call.id, &msg), None));
                continue;
            }
            let Some(tool) = self.find_tool(&call.name) else {
                self.emit_started(&call, None);
                let msg = format!(
                    "There is no tool named {}. Available tools: {}.",
                    call.name,
                    self.all_specs()
                        .iter()
                        .map(|s| s.name.clone())
                        .collect::<Vec<_>>()
                        .join(", ")
                );
                self.emit_finished(&call, &ToolOutput::error(&msg), 0);
                results[i] = Some((err_block(&call.id, &msg), None));
                continue;
            };
            self.emit_started(&call, Some(&tool));

            let kind = tool.kind_for(&call.input);
            let subject = tool.rule_subject(&call.input);
            let outside = tool.paths(&call.input, &self.ctx).iter().any(|p| {
                let allowed = self.ctx.is_inside_project(p)
                    || (kind == ToolKind::Read && self.ctx.is_in_read_root(p));
                !allowed
            });
            let hook = self
                .hook(
                    "PreToolUse",
                    Some(&call.name),
                    json!({"tool_name": call.name, "tool_input": call.input}),
                )
                .await;
            let base = self
                .permissions
                .lock()
                .unwrap()
                .check(&call.name, kind, &subject, outside);
            // A hook can allow, ask or deny; deny rules still win.
            let verdict = match (&hook, base) {
                (_, Verdict::Deny(r)) => Verdict::Deny(r),
                (Some(o), b) => match (&o.block, &o.permission) {
                    (Some(r), _) | (None, Some((crate::hooks::HookPermission::Deny, r))) => {
                        Verdict::Deny(format!("a PreToolUse hook blocked it: {r}"))
                    }
                    (None, Some((crate::hooks::HookPermission::Allow, _))) => Verdict::Allow,
                    (None, Some((crate::hooks::HookPermission::Ask, _))) => Verdict::Ask,
                    (None, None) => b,
                },
                (None, b) => b,
            };

            let hook_spoke = hook.as_ref().is_some_and(|o| o.permission.is_some());
            let (verdict, auto) = if hook_spoke || !self.auto_mode() {
                (verdict, AutoCheck::Off)
            } else {
                self.flush_batch(&mut batch, &mut results, cancel).await;
                self.auto_check(verdict, &call, &tool, kind, &subject, outside, cancel)
                    .await
            };

            if let Verdict::Deny(reason) = &verdict {
                self.flush_batch(&mut batch, &mut results, cancel).await;
                let msg = format!("Permission denied: {reason}.");
                self.emit(AgentEvent::PermissionDecided {
                    id: call.id.clone(),
                    decision: format!("denied ({reason})"),
                });
                self.emit_finished(&call, &ToolOutput::error(&msg), 0);
                results[i] = Some((
                    err_block(&call.id, &msg),
                    Some(tool_record(&call, true, 0, Some("denied by rule"))),
                ));
                continue;
            }
            if verdict == Verdict::Allow {
                let rule = self
                    .permissions
                    .lock()
                    .unwrap()
                    .matching_allow(&call.name, &subject)
                    .map(|r| r.to_string());
                if let Some(rule) = rule {
                    self.emit(AgentEvent::PermissionDecided {
                        id: call.id.clone(),
                        decision: format!("allowed by rule {rule}"),
                    });
                }
            }
            if verdict == Verdict::Allow && kind == ToolKind::Read && !self.config.step {
                batch.push((i, call, tool));
                continue;
            }
            self.flush_batch(&mut batch, &mut results, cancel).await;

            let mut decision = "allowed";
            if auto == AutoCheck::Allowed {
                decision = "allowed by auto mode";
                self.emit(AgentEvent::PermissionDecided {
                    id: call.id.clone(),
                    decision: decision.into(),
                });
            }
            let reason = match auto {
                AutoCheck::Ask(r) => Some(r),
                _ => None,
            };
            if verdict == Verdict::Ask {
                let preview = match tool.preview(&call.input, &self.ctx).await {
                    Ok(p) => p,
                    Err(e) => {
                        let out = ToolOutput::error(&e);
                        self.emit_finished(&call, &out, 0);
                        results[i] = Some((
                            err_block(&call.id, &e),
                            Some(tool_record(&call, true, 0, None)),
                        ));
                        continue;
                    }
                };
                if !self.config.interactive {
                    let mut msg = "Permission denied: this call needs the user's approval, and Pigeon is running non-interactively. Allow it with --mode or an allow rule in config.toml.".to_string();
                    if let Some(r) = &reason {
                        msg.push_str(&format!(" The automatic check said: {r}"));
                    }
                    let msg = msg.as_str();
                    self.emit(AgentEvent::PermissionDecided {
                        id: call.id.clone(),
                        decision: "denied (non-interactive)".into(),
                    });
                    self.emit_finished(&call, &ToolOutput::error(msg), 0);
                    results[i] = Some((
                        err_block(&call.id, msg),
                        Some(tool_record(&call, true, 0, Some("denied: non-interactive"))),
                    ));
                    continue;
                }
                let reply = if let Some(handler) = self.permission_handler.clone() {
                    let req = ApprovalRequest {
                        call_id: call.id.clone(),
                        tool: call.name.clone(),
                        kind,
                        summary: tool.describe(&call.input),
                        subject: subject.clone(),
                        preview,
                        outside_project: outside,
                        reason,
                    };
                    tokio::select! {
                        r = handler.ask(req) => r,
                        _ = cancel.cancelled() => PermissionReply::Deny { note: Some("cancelled".into()) },
                    }
                } else {
                    let (mut ask, rx) = PermissionAsk::new(
                        call.id.clone(),
                        call.name.clone(),
                        kind,
                        tool.describe(&call.input),
                        preview,
                        outside,
                    );
                    ask.reason = reason;
                    self.notify_hook(format!("Pigeon needs your permission to use {}", call.name));
                    self.emit(AgentEvent::PermissionRequest(ask));
                    tokio::select! {
                        r = rx => r.unwrap_or(PermissionReply::Deny { note: None }),
                        _ = cancel.cancelled() => PermissionReply::Deny { note: Some("cancelled".into()) },
                    }
                };
                match reply {
                    PermissionReply::AllowOnce => {
                        decision = "allowed once";
                        if matches!(kind, ToolKind::Observe | ToolKind::Control) {
                            self.permissions.lock().unwrap().grant_desktop(kind, false);
                        }
                    }
                    PermissionReply::AllowSession => {
                        decision = "allowed for session";
                        let mut p = self.permissions.lock().unwrap();
                        if matches!(kind, ToolKind::Observe | ToolKind::Control) {
                            p.grant_desktop(kind, true);
                        } else if kind == ToolKind::Write {
                            if p.mode == Mode::Default {
                                p.mode = Mode::AcceptEdits;
                            }
                        } else if let Some(rule) =
                            PermissionState::session_rule_for(&call.name, kind, &subject)
                        {
                            p.session_allow.push(rule);
                        }
                    }
                    PermissionReply::Deny { note } => {
                        let mut msg = String::from("The user denied this tool call.");
                        if let Some(n) = note.filter(|n| !n.trim().is_empty()) {
                            msg.push_str(&format!(" Their note: {n}"));
                        }
                        self.emit(AgentEvent::PermissionDecided {
                            id: call.id.clone(),
                            decision: "denied by user".into(),
                        });
                        self.emit_finished(&call, &ToolOutput::error(&msg), 0);
                        results[i] = Some((
                            err_block(&call.id, &msg),
                            Some(tool_record(&call, true, 0, Some("denied by user"))),
                        ));
                        continue;
                    }
                }
                self.emit(AgentEvent::PermissionDecided {
                    id: call.id.clone(),
                    decision: decision.into(),
                });
            }
            if self.config.step {
                match self
                    .step_gate(
                        format!("{} {}", call.name, tool.describe(&call.input)),
                        cancel,
                    )
                    .await
                {
                    StepReply::Continue => {}
                    StepReply::Skip => {
                        let msg = "The user skipped this tool call.";
                        self.emit_finished(&call, &ToolOutput::error(msg), 0);
                        results[i] = Some((err_block(&call.id, msg), None));
                        continue;
                    }
                    StepReply::Abort => {
                        cancel.cancel();
                        results[i] = Some((err_block(&call.id, "Cancelled by the user."), None));
                        continue;
                    }
                }
            }
            let (block, mut rec) = self.exec_tool(&call, tool, cancel).await;
            if let Record::ToolEvent { decision: d, .. } = &mut rec {
                *d = Some(decision.into());
            }
            results[i] = Some((block, Some(rec)));
        }
        self.flush_batch(&mut batch, &mut results, cancel).await;

        let mut out = Vec::with_capacity(n);
        for r in results {
            let (block, rec) = r.expect("every tool call gets a result");
            if let Some(rec) = rec {
                self.record(rec);
            }
            out.push(block);
        }
        let extra = std::mem::take(&mut *self.extra_records.lock().unwrap());
        for r in extra {
            self.record(r);
        }
        out
    }

    async fn flush_batch(
        &self,
        batch: &mut Vec<(usize, ToolCallReq, Arc<dyn Tool>)>,
        results: &mut [Option<(Block, Option<Record>)>],
        cancel: &CancellationToken,
    ) {
        if batch.is_empty() {
            return;
        }
        let items = std::mem::take(batch);
        let futs = items
            .iter()
            .map(|(_, call, tool)| self.exec_tool(call, tool.clone(), cancel));
        let outs = futures::future::join_all(futs).await;
        for ((i, _, _), (block, rec)) in items.iter().zip(outs) {
            results[*i] = Some((block, Some(rec)));
        }
    }

    async fn exec_tool(
        &self,
        call: &ToolCallReq,
        tool: Arc<dyn Tool>,
        cancel: &CancellationToken,
    ) -> (Block, Record) {
        let started = Instant::now();
        let (otx, mut orx) = mpsc::unbounded_channel::<String>();
        let events = self.events.clone();
        let id = call.id.clone();
        let fwd = tokio::spawn(async move {
            while let Some(chunk) = orx.recv().await {
                let _ = events.send(AgentEvent::ToolOutput {
                    id: id.clone(),
                    chunk,
                });
            }
        });
        let mut ctx = self.ctx.clone();
        ctx.output = Some(otx);
        ctx.cancel = cancel.child_token();
        let mut services = crate::services::AgentServices::new(
            self.events.clone(),
            self.config.interactive,
            call.id.clone(),
        );
        services.prompter = self.prompter.clone();
        if call.name == "task" {
            services.parent = Some(Arc::new(crate::services::ParentHandle {
                provider: self.provider.clone(),
                tools: self.tools.clone(),
                permissions: self.permissions.clone(),
                permission_handler: self.permission_handler.clone(),
                prompter: self.prompter.clone(),
                config: self.config.clone(),
                ctx: self.ctx.clone(),
                resolver: self.model_resolver.clone(),
                tool_sources: self.tool_sources.clone(),
                session_path: self.session_path().map(|p| p.to_path_buf()),
                events: self.events.clone(),
                hooks: self.hooks.clone(),
                usage_sink: self.usage_sink.clone(),
            }));
        }
        ctx.services = Some(services.clone());
        // One command at a time among sessions on tickets. Taken only now, so a
        // question waiting for its answer holds nobody up.
        let _command = match &self.ctx.command_lock {
            Some(l) if tool.kind_for(&call.input) == ToolKind::Execute => {
                tokio::select! {
                    g = l.clone().lock_owned() => Some(g),
                    _ = cancel.cancelled() => None,
                }
            }
            _ => None,
        };
        let span = info_span!("tool", name = %call.name, id = %call.id);
        let mut out = tool.call(call.input.clone(), &ctx).instrument(span).await;
        drop(ctx);
        if let Some(o) = self
            .hook(
                "PostToolUse",
                Some(&call.name),
                json!({"tool_name": call.name, "tool_input": call.input,
                       "tool_response": {"content": out.content, "is_error": out.is_error}}),
            )
            .await
        {
            if let Some(r) = &o.block {
                out.content.push_str(&format!("\n\n[PostToolUse hook] {r}"));
            }
            if let Some(c) = o.context_text() {
                out.content.push_str(&format!("\n\n[hook] {c}"));
            }
        }
        let records = services.take_records();
        for r in &records {
            if let Record::Todos { todos } = r {
                *self.turn_todos.lock().unwrap() = Some(todos.clone());
            }
        }
        self.extra_records.lock().unwrap().extend(records);
        if let Some(d) = services.take_plan() {
            let mut p = self.proposed.lock().unwrap();
            p.retain(|(id, _)| *id != call.id);
            p.push((call.id.clone(), d));
        } else if matches!(
            tool.kind_for(&call.input),
            ToolKind::Write | ToolKind::Execute | ToolKind::Control
        ) || (call.name == "task"
            && !matches!(call.input["agent"].as_str(), Some("plan" | "explore")))
        {
            // The agent went on to do the work: nothing left to approve.
            self.proposed.lock().unwrap().clear();
        }
        let _ = fwd.await;
        let ms = started.elapsed().as_millis();
        info!(tool = %call.name, ms = ms as u64, is_error = out.is_error, chars = out.content.len(), "tool finished");
        self.emit_finished(call, &out, ms);
        let mut content = truncate_middle(&out.content, self.config.output_limit);
        let mut images = out.images.clone();
        if !images.is_empty() && !self.config.vision {
            content.push_str(&format!(
                "\n\n[{} image(s) not shown: {}]",
                images.len(),
                self.no_vision_message()
            ));
            images.clear();
        }
        (
            Block::ToolResult {
                id: call.id.clone(),
                output: content,
                is_error: out.is_error,
                images,
            },
            tool_record(call, out.is_error, ms, None),
        )
    }

    fn emit_started(&self, call: &ToolCallReq, tool: Option<&Arc<dyn Tool>>) {
        let summary = tool.map(|t| t.describe(&call.input)).unwrap_or_default();
        self.emit(AgentEvent::ToolCallStarted {
            id: call.id.clone(),
            name: call.name.clone(),
            summary,
            input: call.input.clone(),
        });
    }

    fn emit_finished(&self, call: &ToolCallReq, out: &ToolOutput, ms: u128) {
        self.emit(AgentEvent::ToolCallFinished {
            id: call.id.clone(),
            name: call.name.clone(),
            is_error: out.is_error,
            duration_ms: ms,
            summary: out.summary.clone(),
            output: out.content.clone(),
            preview: out.preview.clone(),
        });
    }
}

#[derive(Clone, Debug, Default)]
pub struct ContextBreakdown {
    pub system: u64,
    pub tools: u64,
    pub tool_count: usize,
    pub messages: u64,
    pub message_count: usize,
    pub largest_result: Option<(String, u64)>,
    pub last_reported_input: u64,
    /// Whole session: input tokens, of which read from / written to the prompt cache.
    pub session_input: u64,
    pub cache_read: u64,
    pub cache_write: u64,
}

impl ContextBreakdown {
    pub fn total(&self) -> u64 {
        self.system + self.tools + self.messages
    }
}

/// Does a provider error mean the request was longer than the model accepts?
fn is_context_error(msg: &str) -> bool {
    let m = msg.to_lowercase();
    (m.contains("context")
        && (m.contains("length")
            || m.contains("window")
            || m.contains("exceed")
            || m.contains("too long")
            || m.contains("size")))
        || m.contains("prompt is too long")
        || m.contains("too many tokens")
        || m.contains("maximum context")
        // DashScope, Gemini.
        || m.contains("range of input length")
        || (m.contains("input token count") && m.contains("exceed"))
}

/// Keep only the newest `keep` images; older ones become a short note
/// (the files stay on disk).
pub fn prune_images(messages: &mut [Message], keep: usize) {
    // Move the cut in steps of keep/2 images, so most requests leave old
    // messages unchanged and the provider's prompt cache keeps working.
    let total: usize = messages
        .iter()
        .flat_map(|m| m.content.iter())
        .map(|b| match b {
            Block::Image(_) => 1,
            Block::ToolResult { images, .. } => images.len(),
            _ => 0,
        })
        .sum();
    let keep = if total > keep && keep > 1 {
        let step = (keep / 2).max(1);
        let removed = (total - keep).div_ceil(step) * step;
        total.saturating_sub(removed).max(1)
    } else {
        keep
    };
    let mut seen = 0usize;
    for m in messages.iter_mut().rev() {
        for b in m.content.iter_mut().rev() {
            match b {
                Block::Image(i) => {
                    seen += 1;
                    if seen > keep {
                        *b = Block::Text {
                            text: format!("[image removed to save context: {}]", i.path.display()),
                        };
                    }
                }
                Block::ToolResult { images, output, .. } if !images.is_empty() => {
                    let room = keep.saturating_sub(seen);
                    seen += images.len();
                    if images.len() > room {
                        // Drop the oldest ones of this result first.
                        let drop = images.len() - room;
                        let removed: Vec<_> = images.drain(..drop).collect();
                        for i in removed {
                            output.push_str(&format!(
                                "\n[image removed to save context: {}]",
                                i.path.display()
                            ));
                        }
                    }
                }
                _ => {}
            }
        }
    }
}

fn err_block(id: &str, msg: &str) -> Block {
    Block::ToolResult {
        id: id.into(),
        output: msg.into(),
        is_error: true,
        images: vec![],
    }
}

fn tool_record(call: &ToolCallReq, is_error: bool, ms: u128, decision: Option<&str>) -> Record {
    Record::ToolEvent {
        id: call.id.clone(),
        name: call.name.clone(),
        is_error,
        duration_ms: ms,
        decision: decision.map(String::from),
    }
}

/// Keep the first ~60% and last ~40% of `s` when it is longer than `limit` characters.
pub fn truncate_middle(s: &str, limit: usize) -> String {
    let count = s.chars().count();
    if count <= limit || limit == 0 {
        return s.to_string();
    }
    let head = limit * 6 / 10;
    let tail = limit - head;
    let h: String = s.chars().take(head).collect();
    let t: String = s.chars().skip(count - tail).collect();
    format!(
        "{h}\n\n… [{} characters omitted] …\n\n{t}",
        count - head - tail
    )
}

/// Builds the assistant message from streamed events, keeping block order.
struct Assembler {
    provider: String,
    items: Vec<Item>,
    calls: BTreeMap<usize, PendingCall>,
    stop: Option<StopReason>,
}

enum Item {
    Text(String),
    Call(usize),
    Opaque(Value),
}

struct PendingCall {
    id: String,
    name: String,
    json: String,
    extra: Option<Value>,
}

impl Assembler {
    fn new(provider: &str) -> Self {
        Self {
            provider: provider.into(),
            items: Vec::new(),
            calls: BTreeMap::new(),
            stop: None,
        }
    }

    fn has_tools(&self) -> bool {
        !self.calls.is_empty()
    }

    fn push(&mut self, ev: Event) {
        match ev {
            Event::TextDelta { text } => match self.items.last_mut() {
                Some(Item::Text(t)) => t.push_str(&text),
                _ => self.items.push(Item::Text(text)),
            },
            Event::ToolCallStart {
                index,
                id,
                name,
                extra,
            } => {
                let id = if id.is_empty() {
                    format!("call_{}", &uuid::Uuid::new_v4().simple().to_string()[..12])
                } else {
                    id
                };
                if let Some(existing) = self.calls.get_mut(&index) {
                    // Some providers repeat the start; keep the first id/name.
                    if existing.name.is_empty() {
                        existing.name = name;
                    }
                } else {
                    self.calls.insert(
                        index,
                        PendingCall {
                            id,
                            name,
                            json: String::new(),
                            extra,
                        },
                    );
                    self.items.push(Item::Call(index));
                }
            }
            Event::ToolCallArgsDelta { index, json } => {
                if let Some(c) = self.calls.get_mut(&index) {
                    c.json.push_str(&json);
                }
            }
            Event::ToolCallEnd { .. } => {}
            Event::Opaque { data } => self.items.push(Item::Opaque(data)),
            Event::Usage { .. } => {}
            Event::Stop { reason } => self.stop = Some(reason),
        }
    }

    fn finish(self) -> (Vec<Block>, HashMap<String, String>) {
        let mut blocks = Vec::new();
        let mut invalid = HashMap::new();
        let mut calls = self.calls;
        for it in self.items {
            match it {
                Item::Text(t) => {
                    if !t.trim().is_empty() {
                        blocks.push(Block::Text { text: t });
                    }
                }
                Item::Opaque(data) => blocks.push(Block::Opaque {
                    provider: self.provider.clone(),
                    data,
                }),
                Item::Call(idx) => {
                    let c = calls.remove(&idx).expect("call registered");
                    let input = if c.json.trim().is_empty() {
                        Value::Object(Default::default())
                    } else {
                        match serde_json::from_str::<Value>(&c.json) {
                            Ok(v @ Value::Object(_)) => v,
                            Ok(other) => {
                                invalid.insert(
                                    c.id.clone(),
                                    format!("expected a JSON object, got {other}"),
                                );
                                Value::Object(Default::default())
                            }
                            Err(e) => {
                                invalid.insert(c.id.clone(), e.to_string());
                                Value::Object(Default::default())
                            }
                        }
                    };
                    blocks.push(Block::ToolCall {
                        id: c.id,
                        name: c.name,
                        input,
                        extra: c.extra,
                    });
                }
            }
        }
        (blocks, invalid)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::MockProvider;
    use crate::tool::{ExecOutput, ExecSpec, Executor, Preview};
    use async_trait::async_trait;
    use serde_json::json;
    use std::path::Path;

    struct NullExec;
    #[async_trait]
    impl Executor for NullExec {
        fn name(&self) -> &str {
            "null"
        }
        async fn run(&self, _: ExecSpec, _: CancellationToken) -> anyhow::Result<ExecOutput> {
            Ok(ExecOutput::default())
        }
        async fn read(&self, _: &Path) -> std::io::Result<Vec<u8>> {
            Ok(vec![])
        }
        async fn write(&self, _: &Path, _: &[u8]) -> std::io::Result<()> {
            Ok(())
        }
        async fn exists(&self, _: &Path) -> bool {
            false
        }
    }

    struct Echo(ToolKind, &'static str);
    #[async_trait]
    impl Tool for Echo {
        fn spec(&self) -> crate::ToolSpec {
            crate::ToolSpec {
                name: self.1.into(),
                description: "echo".into(),
                schema: json!({"type":"object"}),
            }
        }
        fn kind(&self) -> ToolKind {
            self.0
        }
        fn describe(&self, input: &Value) -> String {
            input["text"].as_str().unwrap_or("").into()
        }
        async fn preview(&self, _: &Value, _: &ToolCtx) -> Result<Option<Preview>, String> {
            Ok(None)
        }
        async fn call(&self, input: Value, _: &ToolCtx) -> ToolOutput {
            ToolOutput::ok(format!("echo: {}", input["text"].as_str().unwrap_or("")))
        }
    }

    fn agent(
        responses: Vec<Vec<Event>>,
        mode: Mode,
        interactive: bool,
    ) -> (
        Agent,
        mpsc::UnboundedReceiver<AgentEvent>,
        Arc<Mutex<Vec<ProviderRequest>>>,
    ) {
        let mock = MockProvider::new(responses);
        let reqs = mock.requests.clone();
        let mut tools = ToolRegistry::new();
        tools.register(Arc::new(Echo(ToolKind::Read, "look")));
        tools.register(Arc::new(Echo(ToolKind::Execute, "run")));
        let (tx, rx) = mpsc::unbounded_channel();
        let ctx = ToolCtx::new(std::env::temp_dir(), Arc::new(NullExec));
        let a = Agent::new(
            Arc::new(mock),
            tools,
            Arc::new(Mutex::new(PermissionState::new(mode, &[], &[]))),
            ctx,
            AgentConfig {
                model: "m".into(),
                interactive,
                ..Default::default()
            },
            tx,
        );
        (a, rx, reqs)
    }

    #[tokio::test]
    async fn text_only_turn() {
        let (mut a, _rx, _) = agent(vec![MockProvider::text("hi")], Mode::Default, true);
        let stop = a.run("hello".into(), CancellationToken::new()).await;
        assert_eq!(stop, StopReason::EndTurn);
        assert_eq!(a.messages.len(), 2);
        assert_eq!(a.messages[1].text(), "hi");
    }

    #[tokio::test]
    async fn parallel_reads_then_answer() {
        let (mut a, _rx, reqs) = agent(
            vec![
                MockProvider::tool_calls(&[
                    ("a", "look", json!({"text":"1"})),
                    ("b", "look", json!({"text":"2"})),
                ]),
                MockProvider::text("done"),
            ],
            Mode::Default,
            true,
        );
        let stop = a.run("go".into(), CancellationToken::new()).await;
        assert_eq!(stop, StopReason::EndTurn);
        // user, assistant(2 calls), user(2 results), assistant
        assert_eq!(a.messages.len(), 4);
        let results = &a.messages[2].content;
        assert_eq!(results.len(), 2);
        assert!(
            matches!(&results[0], Block::ToolResult { id, output, .. } if id == "a" && output == "echo: 1")
        );
        assert!(matches!(&results[1], Block::ToolResult { id, .. } if id == "b"));
        assert_eq!(reqs.lock().unwrap().len(), 2);
    }

    #[tokio::test]
    async fn headless_denies_calls_that_need_approval() {
        let (mut a, _rx, _) = agent(
            vec![
                MockProvider::tool_call("x", "run", json!({"text":"ls"})),
                MockProvider::text("ok"),
            ],
            Mode::Default,
            false,
        );
        a.run("go".into(), CancellationToken::new()).await;
        assert!(
            matches!(&a.messages[2].content[0], Block::ToolResult { is_error: true, output, .. } if output.contains("non-interactively"))
        );
    }

    /// Runs one `run` call in auto mode. Returns (ran, the reason the user was
    /// asked with, model requests).
    async fn auto_run(command: &str, check: Vec<Event>) -> (bool, Option<String>, usize) {
        let (mut a, mut rx, reqs) = agent(
            vec![
                MockProvider::tool_call("x", "run", json!({"text": command})),
                check,
                MockProvider::text("ok"),
                MockProvider::text("ok"),
            ],
            Mode::Auto,
            true,
        );
        let asked = Arc::new(Mutex::new(None));
        let seen = asked.clone();
        let h = tokio::spawn(async move {
            while let Some(ev) = rx.recv().await {
                if let AgentEvent::PermissionRequest(ask) = ev {
                    *seen.lock().unwrap() = ask.reason.clone();
                    ask.reply(PermissionReply::Deny { note: None });
                }
            }
        });
        a.run("go".into(), CancellationToken::new()).await;
        h.abort();
        let ran = matches!(
            &a.messages[2].content[0],
            Block::ToolResult {
                is_error: false,
                ..
            }
        );
        let reason = asked.lock().unwrap().clone();
        let n = reqs.lock().unwrap().len();
        (ran, reason, n)
    }

    #[tokio::test]
    async fn auto_mode_runs_what_the_check_allows() {
        let say = |s: &str| MockProvider::text(s);
        let (ran, asked, n) = auto_run("cargo test", say(r#"{"decision":"allow"}"#)).await;
        assert!(ran && asked.is_none() && n == 3);
        let no = r#"{"decision":"ask","reason":"It deploys."}"#;
        let (ran, asked, _) = auto_run("make it live", say(no)).await;
        assert!(!ran && asked.as_deref() == Some("It deploys."));
        // Unclear, cut off or failed: the user decides.
        let (ran, asked, _) = auto_run("cargo test", say("sure, go ahead")).await;
        assert!(!ran && asked.is_some());
        let mut cut = say(r#"{"decision":"allow"}"#);
        cut.pop();
        cut.push(Event::Stop {
            reason: StopReason::MaxTokens,
        });
        let (ran, asked, _) = auto_run("cargo test", cut).await;
        assert!(!ran && asked.is_some());
        // Some commands never get to the check.
        let (ran, asked, n) = auto_run("git push", say(r#"{"decision":"allow"}"#)).await;
        assert!(!ran && asked.unwrap().contains("pushes") && n == 2);
    }

    #[tokio::test]
    async fn auto_mode_denies_in_headless_runs() {
        let (mut a, _rx, _) = agent(
            vec![
                MockProvider::tool_call("x", "run", json!({"text": "sudo ls"})),
                MockProvider::text("ok"),
            ],
            Mode::Auto,
            false,
        );
        a.run("go".into(), CancellationToken::new()).await;
        assert!(
            matches!(&a.messages[2].content[0], Block::ToolResult { is_error: true, output, .. } if output.contains("administrator"))
        );
    }

    #[tokio::test]
    async fn permission_prompt_allow_session_adds_rule() {
        let (mut a, mut rx, _) = agent(
            vec![
                MockProvider::tool_call("x", "run", json!({"text":"cargo test -q"})),
                MockProvider::text("ok"),
            ],
            Mode::Default,
            true,
        );
        let perms = a.permissions.clone();
        let h = tokio::spawn(async move {
            while let Some(ev) = rx.recv().await {
                if let AgentEvent::PermissionRequest(ask) = ev {
                    ask.reply(PermissionReply::AllowSession);
                }
            }
        });
        a.run("go".into(), CancellationToken::new()).await;
        assert!(matches!(
            &a.messages[2].content[0],
            Block::ToolResult {
                is_error: false,
                ..
            }
        ));
        assert_eq!(
            perms.lock().unwrap().session_allow[0].to_string(),
            "run:cargo test*"
        );
        drop(a);
        h.abort();
    }

    struct AlwaysDeny;
    #[async_trait]
    impl crate::events::PermissionHandler for AlwaysDeny {
        async fn ask(&self, req: ApprovalRequest) -> PermissionReply {
            assert_eq!(req.subject, "ls -la");
            PermissionReply::Deny {
                note: Some("not now".into()),
            }
        }
    }

    #[tokio::test]
    async fn permission_handler_answers_instead_of_events() {
        let (mut a, mut rx, _) = agent(
            vec![
                MockProvider::tool_call("x", "run", json!({"text":"ls -la"})),
                MockProvider::text("ok"),
            ],
            Mode::Default,
            true,
        );
        a.permission_handler = Some(Arc::new(AlwaysDeny));
        a.run("go".into(), CancellationToken::new()).await;
        assert!(
            matches!(&a.messages[2].content[0], Block::ToolResult { is_error: true, output, .. } if output.contains("not now"))
        );
        while let Ok(ev) = rx.try_recv() {
            assert!(
                !matches!(ev, AgentEvent::PermissionRequest(_)),
                "no event when a handler is set"
            );
        }
    }

    #[tokio::test]
    async fn rule_allows_are_reported() {
        let (mut a, mut rx, _) = agent(
            vec![
                MockProvider::tool_call("x", "run", json!({"text":"cargo test"})),
                MockProvider::text("ok"),
            ],
            Mode::Default,
            false,
        );
        a.permissions
            .lock()
            .unwrap()
            .allow
            .push(crate::permission::Rule::parse("run:cargo test*"));
        a.run("go".into(), CancellationToken::new()).await;
        let mut seen = false;
        while let Ok(ev) = rx.try_recv() {
            if let AgentEvent::PermissionDecided { decision, .. } = ev {
                seen |= decision == "allowed by rule run:cargo test*";
            }
        }
        assert!(seen);
    }

    #[tokio::test]
    async fn invalid_json_and_unknown_tool_become_errors() {
        let bad = vec![
            Event::ToolCallStart {
                index: 0,
                id: "j".into(),
                name: "look".into(),
                extra: None,
            },
            Event::ToolCallArgsDelta {
                index: 0,
                json: "{\"text\": ".into(),
            },
            Event::ToolCallStart {
                index: 1,
                id: "u".into(),
                name: "nope".into(),
                extra: None,
            },
            Event::Stop {
                reason: StopReason::ToolUse,
            },
        ];
        let (mut a, _rx, _) = agent(vec![bad, MockProvider::text("ok")], Mode::Default, true);
        a.run("go".into(), CancellationToken::new()).await;
        let r = &a.messages[2].content;
        assert!(
            matches!(&r[0], Block::ToolResult { is_error: true, output, .. } if output.contains("not valid JSON"))
        );
        assert!(
            matches!(&r[1], Block::ToolResult { is_error: true, output, .. } if output.contains("no tool named nope"))
        );
    }

    #[tokio::test]
    async fn plan_mode_blocks_execute() {
        let (mut a, _rx, _) = agent(
            vec![
                MockProvider::tool_call("x", "run", json!({"text":"rm"})),
                MockProvider::text("ok"),
            ],
            Mode::Plan,
            true,
        );
        a.run("go".into(), CancellationToken::new()).await;
        assert!(
            matches!(&a.messages[2].content[0], Block::ToolResult { is_error: true, output, .. } if output.contains("plan mode"))
        );
    }

    #[tokio::test]
    async fn plan_mode_checklist_answer_becomes_the_task_list() {
        let answer = "Plan:\n- [ ] Add the flag\n  - [ ] cli.py: add --verbose\n- [ ] Verify\n  - [ ] run it";
        let (mut a, mut rx, _) = agent(vec![MockProvider::text(answer)], Mode::Plan, true);
        a.run("plan it".into(), CancellationToken::new()).await;
        let mut got = None;
        while let Ok(ev) = rx.try_recv() {
            if let AgentEvent::Todos(t) = ev {
                got = Some(t);
            }
        }
        let t = got.expect("a task list");
        assert_eq!(t.len(), 2);
        assert_eq!(t[0].subtasks[0].content, "cli.py: add --verbose");
        // It's also a plan to approve: one step after another, then a check.
        let p = a.plan.clone().expect("a plan");
        assert_eq!((p.revision, p.steps.len()), (1, 2));
        assert_eq!(p.steps[1].depends_on, ["1"]);
        assert_eq!(p.title, "plan it");
        assert!(a.build_request().system.contains("Plan only mode"));
        // Outside plan mode a checklist answer is left alone.
        let (mut b, mut rx, _) = agent(vec![MockProvider::text(answer)], Mode::Default, true);
        b.run("plan it".into(), CancellationToken::new()).await;
        while let Ok(ev) = rx.try_recv() {
            assert!(!matches!(ev, AgentEvent::Todos(_)));
        }
        assert!(!b.build_request().system.contains("Plan only mode"));
    }

    #[tokio::test]
    async fn only_a_normal_end_offers_a_plan() {
        let answer = "- [ ] One\n- [ ] Two";
        let mut cut = MockProvider::text(answer);
        if let Some(Event::Stop { reason }) = cut.last_mut() {
            *reason = StopReason::MaxTokens;
        }
        let (mut a, mut rx, _) = agent(vec![cut], Mode::Plan, true);
        a.run("plan it".into(), CancellationToken::new()).await;
        assert!(a.plan.is_none());
        while let Ok(ev) = rx.try_recv() {
            assert!(!matches!(ev, AgentEvent::Plan(_)));
        }
        // The same plan again isn't a new revision; a changed one is.
        let (mut a, _rx, _) = agent(
            vec![
                MockProvider::text(answer),
                MockProvider::text(answer),
                MockProvider::text("- [ ] One\n- [ ] Three"),
                MockProvider::text("- [ ] New\n- [ ] Plan"),
            ],
            Mode::Plan,
            true,
        );
        for _ in 0..2 {
            a.run("plan it".into(), CancellationToken::new()).await;
            assert_eq!(a.plan.as_ref().unwrap().revision, 1);
        }
        a.run("plan it".into(), CancellationToken::new()).await;
        let p = a.plan.clone().unwrap();
        assert_eq!(p.revision, 2);
        a.plan_approved(&p.id);
        a.run("next".into(), CancellationToken::new()).await;
        let n = a.plan.clone().unwrap();
        assert!(n.id != p.id && n.revision == 1);
    }

    #[tokio::test]
    async fn max_turns_stops_the_loop() {
        let responses = (0..5)
            .map(|i| MockProvider::tool_call(&format!("t{i}"), "look", json!({"text":"same"})))
            .collect();
        let (mut a, mut rx, _) = agent(responses, Mode::Default, true);
        a.config.max_turns = 3;
        let stop = a.run("go".into(), CancellationToken::new()).await;
        assert_eq!(stop, StopReason::MaxTurns);
        let mut warned = false;
        while let Ok(ev) = rx.try_recv() {
            if let AgentEvent::Warning(w) = ev
                && w.contains("identical input")
            {
                warned = true;
            }
        }
        assert!(warned);
    }

    #[tokio::test]
    async fn cancel_before_start() {
        let (mut a, _rx, _) = agent(vec![MockProvider::text("hi")], Mode::Default, true);
        let c = CancellationToken::new();
        c.cancel();
        assert_eq!(a.run("x".into(), c).await, StopReason::Cancelled);
    }

    #[test]
    fn truncation_keeps_head_and_tail() {
        let s: String = (0..1000)
            .map(|i| char::from(b'a' + (i % 26) as u8))
            .collect();
        let t = truncate_middle(&s, 100);
        assert!(t.starts_with(&s[..60]));
        assert!(t.ends_with(&s[960..]));
        assert!(t.contains("900 characters omitted"));
    }

    #[test]
    fn opaque_blocks_only_go_to_their_provider() {
        let (mut a, _rx, _) = agent(vec![], Mode::Default, true);
        a.messages.push(Message::assistant(vec![
            Block::Opaque {
                provider: "anthropic".into(),
                data: json!({}),
            },
            Block::Text { text: "x".into() },
        ]));
        let r = a.build_request();
        assert_eq!(r.messages[0].content.len(), 1);
    }
}
