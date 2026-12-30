//! `task`: start a sub-agent for a self-contained piece of work and return its report.

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use pigeon_core::events::{ApprovalRequest, PermissionHandler};
use pigeon_core::session::SessionWriter;
use pigeon_core::skills::SubAgentDef;
use pigeon_core::{
    Agent, AgentEvent, Message, ParentHandle, Question, QuestionReply, Role, Tool, ToolCtx,
    ToolKind, ToolOutput, ToolSpec, Usage, UserPrompter,
};
use serde_json::{Value, json};
use tokio::sync::mpsc;

pub struct TaskTool {
    defs: Arc<Vec<SubAgentDef>>,
}

impl TaskTool {
    pub fn new(defs: Vec<SubAgentDef>) -> Self {
        Self {
            defs: Arc::new(defs),
        }
    }
}

/// Puts the sub-agent's name on its permission prompts.
struct LabelledApprovals {
    inner: Arc<dyn PermissionHandler>,
    label: String,
}

#[async_trait]
impl PermissionHandler for LabelledApprovals {
    async fn ask(&self, mut req: ApprovalRequest) -> pigeon_core::PermissionReply {
        req.summary = format!("[{}] {}", self.label, req.summary);
        self.inner.ask(req).await
    }
}

/// Puts the sub-agent's name on its questions.
struct LabelledPrompter {
    inner: Arc<dyn UserPrompter>,
    label: String,
}

#[async_trait]
impl UserPrompter for LabelledPrompter {
    async fn ask(&self, mut q: Question) -> QuestionReply {
        q.question = format!("({}) {}", self.label, q.question);
        self.inner.ask(q).await
    }
}

/// The parent's MCP tools, narrowed to what a sub-agent definition allows.
struct FilteredSource {
    inner: Arc<dyn pigeon_core::ToolSource>,
    allow: Option<Vec<String>>,
}

impl FilteredSource {
    fn allowed(&self, name: &str) -> bool {
        self.allow.as_ref().is_none_or(|list| {
            list.iter()
                .any(|p| p == name || p.strip_suffix('*').is_some_and(|pre| name.starts_with(pre)))
        })
    }
}

#[async_trait]
impl pigeon_core::ToolSource for FilteredSource {
    fn specs(&self) -> Vec<ToolSpec> {
        self.inner
            .specs()
            .into_iter()
            .filter(|s| self.allowed(&s.name))
            .collect()
    }
    fn get(&self, name: &str) -> Option<Arc<dyn Tool>> {
        if self.allowed(name) {
            self.inner.get(name)
        } else {
            None
        }
    }
    fn prompt_section(&self) -> Option<String> {
        self.inner.prompt_section()
    }
    async fn ready(&self) {
        self.inner.ready().await
    }
}

fn last_answer(messages: &[Message]) -> String {
    messages
        .iter()
        .rev()
        .find(|m| m.role == Role::Assistant && !m.text().trim().is_empty())
        .map(|m| m.text().trim().to_string())
        .unwrap_or_default()
}

fn child_prompt(parent: &str, def: &SubAgentDef, description: &str) -> String {
    format!(
        "{parent}\n\n# You are a sub-agent\nYou are the sub-agent \"{}\", started by another agent for one task: {description}. \
         Work on it on your own. Your final message is returned to that agent (the user sees it too), so make it a complete, \
         self-contained report of what you did and found.\n\n{}",
        def.name, def.prompt
    )
}

#[async_trait]
impl Tool for TaskTool {
    fn spec(&self) -> ToolSpec {
        let list: Vec<String> = self
            .defs
            .iter()
            .map(|d| format!("- {}: {}", d.name, d.description))
            .collect();
        let names: Vec<&str> = self.defs.iter().map(|d| d.name.as_str()).collect();
        ToolSpec {
            name: "task".into(),
            description: format!(
                "Start a sub-agent for a self-contained piece of work. It works on its own with its own context and returns \
                 a report. Use it to search widely without filling your context, or to run independent work in parallel \
                 (several task calls in one response run at the same time). Give it everything it needs in the prompt; \
                 it can't see this conversation.\n\nAvailable sub-agents:\n{}",
                list.join("\n")
            ),
            schema: json!({
                "type": "object",
                "properties": {
                    "agent": {"type": "string", "enum": names, "description": "Which sub-agent (default general)"},
                    "description": {"type": "string", "description": "3-6 word summary of the task"},
                    "prompt": {"type": "string", "description": "The full task, with all context it needs"}
                },
                "required": ["description", "prompt"],
                "additionalProperties": false
            }),
        }
    }
    fn kind(&self) -> ToolKind {
        // Starting one needs no approval; what the sub-agent does is checked as usual.
        ToolKind::Read
    }
    fn describe(&self, input: &Value) -> String {
        let agent = input
            .get("agent")
            .and_then(Value::as_str)
            .unwrap_or("general");
        let d = input
            .get("description")
            .and_then(Value::as_str)
            .unwrap_or("");
        format!("{agent} · {d}")
    }
    async fn preview(
        &self,
        input: &Value,
        _ctx: &ToolCtx,
    ) -> Result<Option<pigeon_core::Preview>, String> {
        let name = input
            .get("agent")
            .and_then(Value::as_str)
            .unwrap_or("general");
        if !self.defs.iter().any(|d| d.name == name) {
            return Err(format!("no sub-agent named {name}"));
        }
        if input
            .get("prompt")
            .and_then(Value::as_str)
            .is_none_or(|p| p.trim().is_empty())
        {
            return Err("`prompt` is required".into());
        }
        Ok(None)
    }
    async fn call(&self, input: Value, ctx: &ToolCtx) -> ToolOutput {
        let Some(parent) = ctx.services.as_ref().and_then(|s| s.parent.clone()) else {
            return ToolOutput::error("Sub-agents can only be started by an agent.");
        };
        let call_id = ctx
            .services
            .as_ref()
            .map(|s| s.call_id.clone())
            .unwrap_or_default();
        let name = input
            .get("agent")
            .and_then(Value::as_str)
            .unwrap_or("general")
            .to_string();
        let Some(def) = self.defs.iter().find(|d| d.name == name).cloned() else {
            let names: Vec<&str> = self.defs.iter().map(|d| d.name.as_str()).collect();
            return ToolOutput::error(format!(
                "No sub-agent named {name}. Available: {}",
                names.join(", ")
            ));
        };
        let prompt = input
            .get("prompt")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let description = input
            .get("description")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        run_child(&parent, &def, &call_id, &description, prompt, ctx).await
    }
}

async fn run_child(
    parent: &ParentHandle,
    def: &SubAgentDef,
    call_id: &str,
    description: &str,
    prompt: String,
    ctx: &ToolCtx,
) -> ToolOutput {
    // Model: the definition's, else the parent's.
    let mut note = None;
    let (provider, model, label) = match (&def.model, &parent.resolver) {
        (Some(m), Some(resolve)) => match resolve(m) {
            Ok(x) => x,
            Err(e) => {
                note = Some(format!(
                    "{m} was not available ({e:#}); used {} instead.",
                    parent.config.model_label
                ));
                (
                    parent.provider.clone(),
                    parent.config.model.clone(),
                    parent.config.model_label.clone(),
                )
            }
        },
        _ => (
            parent.provider.clone(),
            parent.config.model.clone(),
            parent.config.model_label.clone(),
        ),
    };
    // Tools: the parent's, narrowed by the definition, never `task` (one level deep).
    let tools = parent.tools.filtered(|n| {
        n != "task"
            // A ticket is reported on by the session that has it.
            && n != "ticket_update"
            // Planning is for sub-agents that list the tool.
            && (n != pigeon_core::plan::SUBMIT_PLAN || def.tools.is_some())
            && def
                .tools
                .as_ref()
                .is_none_or(|list| list.iter().any(|t| t == n))
    });
    let mut cctx = parent.ctx.clone();
    cctx.agent_id = format!("{}/{}", parent.ctx.agent_id, def.name);
    cctx.subagent = true;
    cctx.read_files = Arc::new(Mutex::new(Default::default()));
    let cwd = parent.ctx.cwd.lock().unwrap().clone();
    cctx.cwd = Arc::new(Mutex::new(cwd));
    let mut config = parent.config.clone();
    config.model = model;
    config.model_label = label.clone();
    config.system_prompt = child_prompt(&parent.config.system_prompt, def, description);
    config.step = false;
    config.max_turns = config.max_turns.min(40);
    config.subagent = true;
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mut child = Agent::new(
        provider,
        tools,
        parent.permissions.clone(),
        cctx,
        config,
        tx,
    );
    child.hooks = parent.hooks.clone();
    child.usage_sink = parent.usage_sink.clone();
    child.tool_sources = parent
        .tool_sources
        .iter()
        .map(|src| {
            Arc::new(FilteredSource {
                inner: src.clone(),
                allow: def.tools.clone(),
            }) as Arc<dyn pigeon_core::ToolSource>
        })
        .collect();
    child.permission_handler = parent.permission_handler.clone().map(|h| {
        Arc::new(LabelledApprovals {
            inner: h,
            label: def.name.clone(),
        }) as Arc<dyn PermissionHandler>
    });
    child.prompter = parent.prompter.clone().map(|p| {
        Arc::new(LabelledPrompter {
            inner: p,
            label: def.name.clone(),
        }) as Arc<dyn UserPrompter>
    });
    if let Some(p) = &parent.session_path {
        let dir = p.with_extension("").join("tasks");
        match SessionWriter::create(&dir, &parent.ctx.project_root, &label) {
            Ok(w) => child.set_session(w),
            Err(e) => tracing::warn!("sub-agent transcript: {e:#}"),
        }
    }

    // Forward the child's events: prompts and questions as they are (the
    // user answers them), everything else wrapped for the task step.
    let out = parent.events.clone();
    let (cid, agent, model_label) = (call_id.to_string(), def.name.clone(), label.clone());
    let fwd = tokio::spawn(async move {
        let mut steps = 0u32;
        let mut usage = Usage::default();
        while let Some(e) = rx.recv().await {
            match e {
                AgentEvent::PermissionRequest(mut ask) => {
                    ask.summary = format!("[{agent}] {}", ask.summary);
                    let _ = out.send(AgentEvent::PermissionRequest(ask));
                }
                AgentEvent::Question(mut q) => {
                    q.question.question = format!("({agent}) {}", q.question.question);
                    let _ = out.send(AgentEvent::Question(q));
                }
                other => {
                    match &other {
                        AgentEvent::ToolCallStarted { .. } => steps += 1,
                        AgentEvent::Usage(u) => usage.add(u),
                        _ => {}
                    }
                    let _ = out.send(AgentEvent::SubAgent {
                        call_id: cid.clone(),
                        agent: agent.clone(),
                        model: model_label.clone(),
                        event: Box::new(other),
                    });
                }
            }
        }
        (steps, usage)
    });
    let stop = child.run(prompt, ctx.cancel.clone()).await;
    let answer = last_answer(&child.messages);
    let submitted = child.plan.take();
    drop(child);
    let (steps, usage) = fwd.await.unwrap_or_default();
    let tokens = usage.input + usage.output + usage.cache_read;
    let summary = format!(
        "{} · {steps} steps · {}k tokens",
        def.name,
        tokens.div_ceil(1000)
    );
    if ctx.cancel.is_cancelled() {
        return ToolOutput::error("Cancelled by the user.").with_summary(summary);
    }
    let mut text = if answer.is_empty() {
        format!(
            "The sub-agent {} finished ({}) without a final report.",
            def.name,
            stop.label()
        )
    } else {
        answer
    };
    // The plan sub-agent's plan becomes this session's, for the user to approve.
    if def.name == "plan"
        && stop == pigeon_core::StopReason::EndTurn
        && let Some(s) = &ctx.services
    {
        let todos = pigeon_core::checklist_from_markdown(&text);
        let plan = submitted.or_else(|| {
            pigeon_core::plan::PlanDraft::from_checklist(description, &text, &todos).ok()
        });
        if let Some(plan) = plan {
            let todos = plan.todos();
            s.emit(pigeon_core::AgentEvent::Todos(todos.clone()));
            s.record(pigeon_core::session::Record::Todos { todos });
            s.propose_plan(plan);
            text.push_str(
                "\n\n(Pigeon put this plan in the session's task list and offers it to the user for approval when your turn \
                 ends. If you were asked to carry it out now, go on and keep the list current with todo_write, including the subtasks.)",
            );
        }
    }
    if let Some(n) = note {
        text = format!("Note: {n}\n\n{text}");
    }
    ToolOutput::ok(text).with_summary(summary)
}
