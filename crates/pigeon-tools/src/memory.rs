//! `memory`: save, read, list and delete the agent's memories (project or
//! global). Writes only inside Pigeon's memory folders, so it doesn't ask.

use std::sync::Arc;

use async_trait::async_trait;
use pigeon_core::memory::{MemoryStore, TYPES};
use pigeon_core::{Tool, ToolCtx, ToolKind, ToolOutput, ToolSpec};
use serde_json::{Value, json};

pub struct MemoryTool {
    project: MemoryStore,
    global: MemoryStore,
}

impl MemoryTool {
    pub fn new(project: MemoryStore, global: MemoryStore) -> Self {
        Self { project, global }
    }
    fn store(&self, scope: &str) -> &MemoryStore {
        if scope == "global" {
            &self.global
        } else {
            &self.project
        }
    }
}

fn s<'a>(v: &'a Value, k: &str) -> &'a str {
    v.get(k).and_then(Value::as_str).unwrap_or("")
}

#[async_trait]
impl Tool for MemoryTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "memory".into(),
            description: "Your persistent memory across sessions (see # Memory in your instructions). \
                save: one fact per memory, with a short kebab-case name, a one-line description (shown in the index), a type and the content \
                (for feedback and project, add **Why:** and **How to apply:** lines). Saving an existing name replaces it. \
                read / delete by name; list shows what's saved. scope: project (default; this project only) or global (all projects)."
                .into(),
            schema: json!({
                "type": "object",
                "properties": {
                    "action": {"type": "string", "enum": ["save", "read", "delete", "list"]},
                    "scope": {"type": "string", "enum": ["project", "global"]},
                    "name": {"type": "string", "description": "kebab-case, e.g. prefers-short-answers"},
                    "description": {"type": "string", "description": "save: one line for the index"},
                    "type": {"type": "string", "enum": TYPES},
                    "content": {"type": "string", "description": "save: the memory itself (Markdown)"}
                },
                "required": ["action"],
                "additionalProperties": false
            }),
        }
    }
    fn kind(&self) -> ToolKind {
        ToolKind::Read
    }
    fn describe(&self, input: &Value) -> String {
        format!("{} {}", s(input, "action"), s(input, "name"))
            .trim()
            .to_string()
    }
    async fn call(&self, input: Value, _ctx: &ToolCtx) -> ToolOutput {
        let st = self.store(s(&input, "scope"));
        let name = s(&input, "name");
        match s(&input, "action") {
            "save" => match st.save(
                name,
                s(&input, "description"),
                s(&input, "type"),
                s(&input, "content"),
            ) {
                Ok(p) => ToolOutput::ok(format!(
                    "Saved {} memory '{name}' ({}).",
                    st.scope,
                    p.display()
                ))
                .with_summary(format!("saved {name}")),
                Err(e) => ToolOutput::error(format!("{e:#}")),
            },
            "read" => match st.get(name) {
                Some(m) => ToolOutput::ok(format!(
                    "{} ({}, {})\n\n{}",
                    m.name, m.kind, m.description, m.body
                )),
                None => {
                    ToolOutput::error(format!("There's no {} memory named '{name}'.", st.scope))
                }
            },
            "delete" => match st.delete(name) {
                Ok(()) => ToolOutput::ok(format!("Deleted {} memory '{name}'.", st.scope)),
                Err(e) => ToolOutput::error(format!("{e:#}")),
            },
            "list" => {
                let mut out = String::new();
                for st in [&self.project, &self.global] {
                    let all = st.list();
                    out.push_str(&format!("{} memory ({} saved):\n", st.scope, all.len()));
                    for m in all {
                        out.push_str(&format!("- {} [{}]: {}\n", m.name, m.kind, m.description));
                    }
                }
                ToolOutput::ok(out.trim_end().to_string())
            }
            other => ToolOutput::error(format!(
                "unknown action '{other}'; use save, read, delete or list"
            )),
        }
    }
}

/// Register the `memory` tool and let read-only tools open the memory
/// folders. Returns the system-prompt section (indexes and how to use them).
pub fn add_memory(
    tools: &mut pigeon_core::ToolRegistry,
    ctx: &mut ToolCtx,
    project: MemoryStore,
    global: MemoryStore,
) -> String {
    let section = pigeon_core::memory::prompt_section(&[project.clone(), global.clone()]);
    let mut roots: Vec<std::path::PathBuf> = (*ctx.read_roots).clone();
    roots.push(project.dir.clone());
    roots.push(global.dir.clone());
    ctx.read_roots = Arc::new(roots);
    tools.register(Arc::new(MemoryTool::new(project, global)));
    section
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn save_read_list_delete() {
        let t = tempfile::tempdir().unwrap();
        let tool = MemoryTool::new(
            MemoryStore::new(t.path().join("p"), "project"),
            MemoryStore::new(t.path().join("g"), "global"),
        );
        let ctx = ToolCtx::new(t.path().to_path_buf(), Arc::new(crate::HostExecutor::new()));
        let o = tool
            .call(json!({"action": "save", "name": "likes-teal", "description": "Favourite colour is teal", "type": "user", "content": "Teal."}), &ctx)
            .await;
        assert!(!o.is_error, "{}", o.content);
        let o = tool.call(json!({"action": "save", "scope": "global", "name": "short", "description": "Short answers", "type": "feedback", "content": "Keep it short."}), &ctx).await;
        assert!(!o.is_error);
        let l = tool.call(json!({"action": "list"}), &ctx).await.content;
        assert!(
            l.contains("project memory (1 saved)")
                && l.contains("likes-teal [user]")
                && l.contains("global memory (1 saved)"),
            "{l}"
        );
        assert!(
            tool.call(json!({"action": "read", "name": "likes-teal"}), &ctx)
                .await
                .content
                .contains("Teal.")
        );
        assert!(
            tool.call(json!({"action": "delete", "name": "likes-teal"}), &ctx)
                .await
                .content
                .contains("Deleted")
        );
        assert!(
            tool.call(json!({"action": "read", "name": "likes-teal"}), &ctx)
                .await
                .is_error
        );
        assert!(tool.call(json!({"action": "save", "name": "x", "description": "", "type": "user", "content": "c"}), &ctx).await.is_error);
    }
}
