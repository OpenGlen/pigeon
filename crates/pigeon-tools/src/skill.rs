//! `skill`: load a skill's instructions.

use std::sync::Arc;

use async_trait::async_trait;
use pigeon_core::skills::SkillEntry;
use pigeon_core::{Tool, ToolCtx, ToolKind, ToolOutput, ToolSpec};
use serde_json::{Value, json};

pub struct SkillTool {
    skills: Arc<Vec<SkillEntry>>,
}

impl SkillTool {
    pub fn new(skills: Arc<Vec<SkillEntry>>) -> Self {
        Self { skills }
    }
}

/// Files in a skill folder (relative paths, at most 50), so the model knows what it can read.
fn files(dir: &std::path::Path) -> Vec<String> {
    let mut out = Vec::new();
    for e in ignore::WalkBuilder::new(dir)
        .hidden(true)
        .max_depth(Some(3))
        .build()
        .flatten()
    {
        if e.file_type().is_some_and(|t| t.is_file())
            && let Ok(rel) = e.path().strip_prefix(dir)
        {
            out.push(rel.to_string_lossy().replace('\\', "/"));
        }
        if out.len() >= 50 {
            break;
        }
    }
    out.sort();
    out
}

#[async_trait]
impl Tool for SkillTool {
    fn spec(&self) -> ToolSpec {
        let names: Vec<&str> = self
            .skills
            .iter()
            .filter(|s| s.enabled)
            .map(|s| s.name.as_str())
            .collect();
        ToolSpec {
            name: "skill".into(),
            description: "Load the instructions of a skill listed under # Skills in the system prompt. \
                Do this before starting a task that matches the skill, then follow the instructions. \
                Files the skill refers to are in its folder and can be read with read_file."
                .into(),
            schema: json!({
                "type": "object",
                "properties": {
                    "name": {"type": "string", "enum": names, "description": "Skill name"}
                },
                "required": ["name"],
                "additionalProperties": false
            }),
        }
    }
    fn kind(&self) -> ToolKind {
        ToolKind::Read
    }
    fn describe(&self, input: &Value) -> String {
        input
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string()
    }
    async fn call(&self, input: Value, _ctx: &ToolCtx) -> ToolOutput {
        let name = input.get("name").and_then(Value::as_str).unwrap_or("");
        let Some(s) = self.skills.iter().find(|s| s.name == name) else {
            let known: Vec<&str> = self
                .skills
                .iter()
                .filter(|s| s.enabled)
                .map(|s| s.name.as_str())
                .collect();
            return ToolOutput::error(format!(
                "No skill named {name}. Available: {}",
                known.join(", ")
            ));
        };
        if !s.enabled {
            return ToolOutput::error(format!("The skill {name} is switched off by the user."));
        }
        let body = match s.body() {
            Ok(b) => b,
            Err(e) => {
                return ToolOutput::error(format!("Could not read {}: {e}", s.path.display()));
            }
        };
        let list = files(&s.dir);
        ToolOutput::ok(format!(
            "<skill name=\"{}\" folder=\"{}\">\n{}\n</skill>\n\nFiles in the skill folder: {}",
            s.name,
            s.dir.display(),
            body,
            if list.is_empty() {
                "(none)".into()
            } else {
                list.join(", ")
            }
        ))
        .with_summary(format!("{} lines", body.lines().count()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn loads_body_and_lists_files() {
        let t = tempfile::tempdir().unwrap();
        let d = t.path().join("pdf");
        std::fs::create_dir_all(d.join("scripts")).unwrap();
        std::fs::write(
            d.join("SKILL.md"),
            "---\nname: pdf\n---\nRun scripts/extract.py",
        )
        .unwrap();
        std::fs::write(d.join("scripts/extract.py"), "print(1)").unwrap();
        let entry = SkillEntry {
            name: "pdf".into(),
            description: "PDFs".into(),
            path: d.join("SKILL.md"),
            dir: d.clone(),
            source: pigeon_core::skills::Source::ClaudeGlobal,
            enabled: true,
        };
        let off = SkillEntry {
            name: "off".into(),
            enabled: false,
            ..entry.clone()
        };
        let tool = SkillTool::new(Arc::new(vec![entry, off]));
        let ctx = ToolCtx::new(t.path().to_path_buf(), Arc::new(crate::HostExecutor::new()));
        let out = tool.call(json!({"name": "pdf"}), &ctx).await;
        assert!(!out.is_error);
        assert!(
            out.content.contains("Run scripts/extract.py")
                && out.content.contains("SKILL.md, scripts/extract.py")
        );
        assert!(tool.call(json!({"name": "off"}), &ctx).await.is_error);
        assert!(tool.call(json!({"name": "nope"}), &ctx).await.is_error);
        assert_eq!(
            tool.spec().schema["properties"]["name"]["enum"],
            json!(["pdf"])
        );
    }
}
