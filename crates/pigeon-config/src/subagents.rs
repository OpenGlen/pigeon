//! Sub-agent definitions: `<name>.md` in Pigeon's and Claude Code's agents
//! folders, plus the built-in general, explore and plan.

use std::path::Path;

use pigeon_core::skills::{Source, SubAgentDef};

use crate::{Dirs, frontmatter};

pub const READ_ONLY: &[&str] = &[
    "read_file",
    "grep",
    "glob",
    "lsp",
    "web_fetch",
    "web_search",
    "todo_write",
];

/// Claude Code tool names to Pigeon's; `None` for tools Pigeon doesn't have.
pub fn map_tool(name: &str) -> Option<String> {
    let name = name.trim();
    // MCP tools keep their names (`mcp__server__tool`, or `mcp__server__*`).
    if name.starts_with("mcp__") {
        return Some(name.to_string());
    }
    Some(
        match name {
            "Read" | "read_file" => "read_file",
            "Write" | "write_file" => "write_file",
            "Edit" | "MultiEdit" | "edit_file" => "edit_file",
            "Bash" | "shell" => "shell",
            "Grep" | "grep" => "grep",
            "Glob" | "LS" | "glob" => "glob",
            "WebFetch" | "web_fetch" => "web_fetch",
            "WebSearch" | "web_search" => "web_search",
            "TodoWrite" | "todo_write" => "todo_write",
            "AskUserQuestion" | "ask_user" => "ask_user",
            "Skill" | "skill" => "skill",
            "LSP" | "lsp" => "lsp",
            _ => return None,
        }
        .to_string(),
    )
}

/// Claude Code model aliases to Anthropic models; `inherit` or empty means the parent's.
pub fn map_model(m: &str) -> Option<String> {
    let m = m.trim();
    match m {
        "" | "inherit" => None,
        "opus" => Some("anthropic:claude-opus-5-5".into()),
        "sonnet" => Some("anthropic:claude-sonnet-5-5".into()),
        "haiku" => Some("anthropic:claude-haiku-5-5".into()),
        other if other.contains(':') => Some(other.to_string()),
        // A bare model id: assume Anthropic (Claude Code files) when it looks like Claude.
        other if other.starts_with("claude-") => Some(format!("anthropic:{other}")),
        _ => None,
    }
}

pub fn builtins() -> Vec<SubAgentDef> {
    let ro = || Some(READ_ONLY.iter().map(|s| s.to_string()).collect());
    let mk =
        |name: &str, description: &str, tools: Option<Vec<String>>, prompt: &str| SubAgentDef {
            name: name.into(),
            description: description.into(),
            tools,
            model: None,
            prompt: prompt.into(),
            source: Source::BuiltIn,
            path: None,
        };
    let plan_tools = Some(
        READ_ONLY
            .iter()
            .chain([&pigeon_core::plan::SUBMIT_PLAN])
            .map(|s| s.to_string())
            .collect(),
    );
    vec![
        mk(
            "general",
            "Has the same tools as you. For a self-contained piece of work you want done in parallel or kept out of your context.",
            None,
            "Do the task completely, verify it, and report what you changed and found.",
        ),
        mk(
            "explore",
            "Read-only: searches and reads code and the web to answer a question. Fast way to find where something is or how it works without filling your context.",
            ro(),
            "You can only read and search. Answer the question with evidence: file paths with line numbers, short quotes where useful. Be concise.",
        ),
        mk(
            "plan",
            "Read-only: studies the code and returns an implementation plan as a checklist with sub-checklists; it becomes the session's plan list.",
            plan_tools,
            "You can only read and search. When the plan is ready, hand it over with submit_plan (what each step changes, depends on and is blocked by). Then always return it as a Markdown checklist too: one top-level `- [ ] ` line per step, in order, and under every step an indented sub-checklist (`  - [ ] `) of its concrete changes: the files, functions and tests involved. Make the last step verification, with its own sub-checklist of checks to run. After the checklist, add a short **Risks** section. Do not write code.",
        ),
    ]
}

/// Parse one definition file.
pub fn read_def(path: &Path, source: Source) -> Option<SubAgentDef> {
    let text = std::fs::read_to_string(path).ok()?;
    let h = frontmatter::parse(&text).unwrap_or_default();
    let name = h
        .get("name")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| path.file_stem().map(|s| s.to_string_lossy().into_owned()))?;
    let description = h
        .get("description")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    let tools = h.get("tools").map(|v| {
        let mut out: Vec<String> = Vec::new();
        for t in v.as_list() {
            match map_tool(&t) {
                Some(p) if !out.contains(&p) => out.push(p),
                Some(_) => {}
                None => {
                    tracing::warn!("sub-agent {name}: tool {t} isn't available in Pigeon; skipped")
                }
            }
        }
        out
    });
    // Listed tools that all turned out unknown: fall back to read-only.
    let tools = match tools {
        Some(t) if t.is_empty() => Some(READ_ONLY.iter().map(|s| s.to_string()).collect()),
        other => other,
    };
    let model = h.get("model").and_then(|v| v.as_str()).and_then(map_model);
    Some(SubAgentDef {
        name,
        description,
        tools,
        model,
        prompt: pigeon_core::skills::strip_frontmatter(&text)
            .trim()
            .to_string(),
        source,
        path: Some(path.to_path_buf()),
    })
}

/// Definitions in the given folders (first name wins), then built-ins not overridden.
pub fn discover_in(
    folders: &[(std::path::PathBuf, Source)],
    models: &std::collections::BTreeMap<String, String>,
) -> Vec<SubAgentDef> {
    let mut out: Vec<SubAgentDef> = Vec::new();
    for (folder, source) in folders {
        let Ok(rd) = std::fs::read_dir(folder) else {
            continue;
        };
        let mut files: Vec<_> = rd
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().and_then(|x| x.to_str()) == Some("md"))
            .collect();
        files.sort();
        for f in files {
            if let Some(d) = read_def(&f, *source)
                && !out.iter().any(|x| x.name == d.name)
            {
                out.push(d);
            }
        }
    }
    for b in builtins() {
        if !out.iter().any(|x| x.name == b.name) {
            out.push(b);
        }
    }
    for d in &mut out {
        if let Some(m) = models.get(&d.name) {
            d.model = Some(m.clone());
        }
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

pub fn discover(
    dirs: &Dirs,
    cwd: &Path,
    models: &std::collections::BTreeMap<String, String>,
) -> Vec<SubAgentDef> {
    discover_in(&crate::skills::folders(dirs, cwd, "agents"), models)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claude_and_pigeon_definitions() {
        let t = tempfile::tempdir().unwrap();
        let claude = t.path().join("claude");
        let pigeon = t.path().join("pigeon");
        std::fs::create_dir_all(&claude).unwrap();
        std::fs::create_dir_all(&pigeon).unwrap();
        std::fs::write(
            claude.join("reviewer.md"),
            "---\nname: reviewer\ndescription: Reviews diffs\ntools: Read, Grep, Bash, mcp__github__get_pr\nmodel: haiku\n---\nBe strict.",
        )
        .unwrap();
        std::fs::write(
            claude.join("weird.md"),
            "---\nname: weird\ntools: Foo, Bar\n---\nx",
        )
        .unwrap();
        std::fs::write(
            pigeon.join("explore.md"),
            "---\ndescription: My explore\nmodel: ollama:qwen3\n---\nLook around.",
        )
        .unwrap();
        let mut models = std::collections::BTreeMap::new();
        models.insert("plan".to_string(), "dashscope:qwen-plus".to_string());
        let defs = discover_in(
            &[
                (pigeon, Source::PigeonGlobal),
                (claude, Source::ClaudeGlobal),
            ],
            &models,
        );
        let names: Vec<_> = defs.iter().map(|d| d.name.as_str()).collect();
        assert_eq!(
            names,
            vec!["explore", "general", "plan", "reviewer", "weird"]
        );
        let r = defs.iter().find(|d| d.name == "reviewer").unwrap();
        assert_eq!(
            r.tools.as_deref(),
            Some(
                &[
                    "read_file".to_string(),
                    "grep".into(),
                    "shell".into(),
                    "mcp__github__get_pr".into()
                ][..]
            )
        );
        assert_eq!(r.model.as_deref(), Some("anthropic:claude-haiku-5-5"));
        assert_eq!(r.prompt, "Be strict.");
        let e = defs.iter().find(|d| d.name == "explore").unwrap();
        assert_eq!(
            (e.source, e.model.as_deref(), e.description.as_str()),
            (Source::PigeonGlobal, Some("ollama:qwen3"), "My explore")
        );
        assert_eq!(
            defs.iter()
                .find(|d| d.name == "weird")
                .unwrap()
                .tools
                .as_ref()
                .unwrap()
                .len(),
            READ_ONLY.len()
        );
        assert_eq!(
            defs.iter()
                .find(|d| d.name == "plan")
                .unwrap()
                .model
                .as_deref(),
            Some("dashscope:qwen-plus")
        );
        assert_eq!(
            defs.iter().find(|d| d.name == "general").unwrap().tools,
            None
        );
        assert_eq!(map_model("inherit"), None);
    }
}
