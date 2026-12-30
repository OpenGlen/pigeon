//! `submit_plan`: the finished plan, with what depends on what. It only hands
//! the plan over; the user approves it before anything is created.

use async_trait::async_trait;
use pigeon_core::plan::PlanDraft;
use pigeon_core::{Mode, Tool, ToolCtx, ToolKind, ToolOutput, ToolSpec};
use serde_json::{Value, json};

pub struct SubmitPlan;

#[async_trait]
impl Tool for SubmitPlan {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: pigeon_core::plan::SUBMIT_PLAN.into(),
            description: "Hand over the finished plan for the user to approve. Once approved it becomes tickets: one for the \
                whole plan, one per step and one per sub-step. Steps that don't depend on each other are worked on at the \
                same time, so `depends_on` and `files` must be right: list a step in `depends_on` when its result is needed, \
                and name every file a step changes. Calling it again replaces the plan."
                .into(),
            schema: json!({
                "type": "object",
                "properties": {
                    "title": {"type": "string", "description": "The goal, in a few words"},
                    "plan": {"type": "string", "description": "The complete plan as Markdown: goal, approach, decisions, risks"},
                    "steps": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "key": {"type": "string", "description": "Short unique name, e.g. `tokens`"},
                                "title": {"type": "string", "description": "What to do, as a short imperative"},
                                "details": {"type": "string", "description": "Everything someone needs to do this step without seeing this conversation"},
                                "files": {"type": "array", "items": {"type": "string"}, "description": "Files or folders it changes, relative to the project. A step without files can't run next to others"},
                                "depends_on": {"type": "array", "items": {"type": "string"}, "description": "Keys of the steps that must be done first"},
                                "blockers": {"type": "array", "items": {"type": "string"}, "description": "What only the user can provide before it can start: a decision, a key, a file"},
                                "acceptance": {"type": "string", "description": "How to tell it's done"},
                                "substeps": {
                                    "type": "array",
                                    "items": {
                                        "type": "object",
                                        "properties": {
                                            "title": {"type": "string"},
                                            "details": {"type": "string"}
                                        },
                                        "required": ["title"],
                                        "additionalProperties": false
                                    }
                                }
                            },
                            "required": ["key", "title", "details", "files", "depends_on", "substeps"],
                            "additionalProperties": false
                        }
                    }
                },
                "required": ["title", "plan", "steps"],
                "additionalProperties": false
            }),
        }
    }
    fn kind(&self) -> ToolKind {
        ToolKind::Read
    }
    fn describe(&self, input: &Value) -> String {
        input["title"].as_str().unwrap_or("").to_string()
    }
    async fn call(&self, input: Value, ctx: &ToolCtx) -> ToolOutput {
        let planning = ctx
            .permissions
            .as_ref()
            .is_some_and(|p| p.lock().unwrap().mode == Mode::Plan);
        if !planning && !ctx.agent_id.contains('/') {
            return ToolOutput::error("submit_plan is only for Plan only mode.");
        }
        let draft = match PlanDraft::from_input(&input) {
            Ok(d) => d,
            Err(e) => {
                return ToolOutput::error(format!(
                    "The plan wasn't accepted: {e}. Fix it and call submit_plan again."
                ));
            }
        };
        let waves = draft.waves().unwrap_or_default();
        let order: Vec<String> = waves
            .iter()
            .enumerate()
            .map(|(i, w)| {
                let names: Vec<&str> = w.iter().map(|&s| draft.steps[s].key.as_str()).collect();
                format!("{}. {}", i + 1, names.join(", "))
            })
            .collect();
        let n = draft.steps.len();
        if let Some(s) = &ctx.services {
            s.propose_plan(draft);
        }
        ToolOutput::ok(format!(
            "Plan handed over; the user will be asked to approve it. Steps on one line can run at the same time:\n{}\n\
             End your turn now with a short summary and any open questions.",
            order.join("\n")
        ))
        .with_summary(format!("{n} steps"))
    }
}
