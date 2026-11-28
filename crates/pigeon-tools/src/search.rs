//! glob and grep, built on ripgrep's crates. Both respect .gitignore.
//! Note: these read the filesystem directly rather than through the Executor.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use async_trait::async_trait;
use globset::{Glob as GlobPat, GlobBuilder, GlobMatcher};
use grep_regex::RegexMatcherBuilder;
use grep_searcher::{
    BinaryDetection, Searcher, SearcherBuilder, Sink, SinkContext, SinkContextKind, SinkMatch,
};
use ignore::WalkBuilder;
use pigeon_core::{Tool, ToolCtx, ToolKind, ToolOutput, ToolSpec};
use serde_json::{Value, json};

use crate::util::{opt_bool, opt_str, opt_u64, str_arg};

const MAX_GLOB: usize = 200;

fn walker(base: &Path) -> WalkBuilder {
    let mut w = WalkBuilder::new(base);
    w.hidden(true)
        .git_ignore(true)
        .git_global(true)
        .git_exclude(true)
        .parents(true)
        .follow_links(false);
    w.filter_entry(|e| e.file_name() != ".git");
    w
}

fn compile_glob(pattern: &str) -> Result<GlobMatcher, String> {
    // A bare pattern like `*.rs` matches at any depth.
    let p = if !pattern.contains('/') && !pattern.starts_with("**") {
        format!("**/{pattern}")
    } else {
        pattern.to_string()
    };
    GlobBuilder::new(&p)
        .literal_separator(true)
        .build()
        .map(|g| g.compile_matcher())
        .map_err(|e| format!("invalid glob pattern: {e}"))
}

pub struct Glob;

#[async_trait]
impl Tool for Glob {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "glob".into(),
            description: "Find files by name pattern, e.g. `**/*.rs` or `src/**/test_*.py`. \
                Respects .gitignore. Returns paths, most recently modified first (up to 200)."
                .into(),
            schema: json!({
                "type": "object",
                "properties": {
                    "pattern": {"type": "string", "description": "Glob pattern"},
                    "path": {"type": "string", "description": "Directory to search (default: working directory)"}
                },
                "required": ["pattern"],
                "additionalProperties": false
            }),
        }
    }
    fn kind(&self) -> ToolKind {
        ToolKind::Read
    }
    fn describe(&self, input: &Value) -> String {
        let p = input["pattern"].as_str().unwrap_or("");
        match opt_str(input, "path") {
            Some(d) => format!("{p} in {d}"),
            None => p.to_string(),
        }
    }
    fn paths(&self, input: &Value, ctx: &ToolCtx) -> Vec<PathBuf> {
        vec![ctx.resolve(opt_str(input, "path").unwrap_or("."))]
    }
    async fn call(&self, input: Value, ctx: &ToolCtx) -> ToolOutput {
        let pattern = match str_arg(&input, "pattern") {
            Ok(p) => p.to_string(),
            Err(e) => return ToolOutput::error(e),
        };
        let base = ctx.resolve(opt_str(&input, "path").unwrap_or("."));
        let ctx2 = ctx.clone();
        let res = tokio::task::spawn_blocking(move || -> Result<(Vec<String>, usize), String> {
            let m = compile_glob(&pattern)?;
            let mut hits: Vec<(SystemTime, PathBuf)> = Vec::new();
            for e in walker(&base).build().flatten() {
                if !e.file_type().is_some_and(|t| t.is_file()) {
                    continue;
                }
                let rel = e.path().strip_prefix(&base).unwrap_or(e.path());
                if m.is_match(rel) {
                    let t = e
                        .metadata()
                        .ok()
                        .and_then(|m| m.modified().ok())
                        .unwrap_or(SystemTime::UNIX_EPOCH);
                    hits.push((t, e.path().to_path_buf()));
                }
            }
            hits.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
            let total = hits.len();
            Ok((
                hits.into_iter()
                    .take(MAX_GLOB)
                    .map(|(_, p)| ctx2.display_path(&p))
                    .collect(),
                total,
            ))
        })
        .await;
        match res {
            Ok(Ok((files, total))) => {
                if files.is_empty() {
                    return ToolOutput::ok("No files matched.").with_summary("0 files");
                }
                let mut s = files.join("\n");
                if total > files.len() {
                    s.push_str(&format!(
                        "\n[{} more files not shown; narrow the pattern]",
                        total - files.len()
                    ));
                }
                ToolOutput::ok(s).with_summary(format!("{total} files"))
            }
            Ok(Err(e)) => ToolOutput::error(e),
            Err(e) => ToolOutput::error(format!("glob failed: {e}")),
        }
    }
}

pub struct Grep;

struct Collect<'a> {
    path: &'a str,
    lines: Vec<String>,
    matches: usize,
    limit: usize,
}

impl Sink for Collect<'_> {
    type Error = std::io::Error;
    fn matched(&mut self, _s: &Searcher, m: &SinkMatch<'_>) -> Result<bool, Self::Error> {
        self.matches += 1;
        let n = m.line_number().unwrap_or(0);
        let text = String::from_utf8_lossy(m.bytes());
        for (i, l) in text.lines().enumerate() {
            self.lines
                .push(format!("{}:{}:{}", self.path, n as usize + i, clip(l)));
        }
        Ok(self.matches < self.limit)
    }
    fn context(&mut self, _s: &Searcher, c: &SinkContext<'_>) -> Result<bool, Self::Error> {
        if matches!(c.kind(), SinkContextKind::Other) {
            return Ok(true);
        }
        let n = c.line_number().unwrap_or(0);
        let text = String::from_utf8_lossy(c.bytes());
        self.lines.push(format!(
            "{}-{}-{}",
            self.path,
            n,
            clip(text.trim_end_matches(['\n', '\r']))
        ));
        Ok(true)
    }
    fn context_break(&mut self, _s: &Searcher) -> Result<bool, Self::Error> {
        self.lines.push("--".into());
        Ok(true)
    }
}

fn clip(l: &str) -> String {
    if l.chars().count() > 300 {
        format!("{}…", l.chars().take(300).collect::<String>())
    } else {
        l.to_string()
    }
}

#[async_trait]
impl Tool for Grep {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "grep".into(),
            description: "Search file contents with a regular expression (Rust regex syntax, like ripgrep). Respects .gitignore. \
                `mode`: `files` (default) lists matching files, `content` shows matching lines as `path:line:text`, \
                `count` shows matches per file. Narrow with `path` and `glob` (e.g. `*.rs`)."
                .into(),
            schema: json!({
                "type": "object",
                "properties": {
                    "pattern": {"type": "string", "description": "Regular expression"},
                    "path": {"type": "string", "description": "File or directory to search (default: working directory)"},
                    "glob": {"type": "string", "description": "Only search files matching this glob"},
                    "mode": {"type": "string", "enum": ["files", "content", "count"]},
                    "context": {"type": "integer", "description": "Lines of context around matches (content mode)"},
                    "case_insensitive": {"type": "boolean"},
                    "max_results": {"type": "integer", "description": "Maximum matching lines or files (default 200)"}
                },
                "required": ["pattern"],
                "additionalProperties": false
            }),
        }
    }
    fn kind(&self) -> ToolKind {
        ToolKind::Read
    }
    fn describe(&self, input: &Value) -> String {
        let p = input["pattern"].as_str().unwrap_or("");
        let mut s = format!("\"{p}\"");
        if let Some(g) = opt_str(input, "glob") {
            s.push_str(&format!(" {g}"));
        }
        if let Some(d) = opt_str(input, "path") {
            s.push_str(&format!(" in {d}"));
        }
        s
    }
    fn paths(&self, input: &Value, ctx: &ToolCtx) -> Vec<PathBuf> {
        vec![ctx.resolve(opt_str(input, "path").unwrap_or("."))]
    }
    async fn call(&self, input: Value, ctx: &ToolCtx) -> ToolOutput {
        let pattern = match str_arg(&input, "pattern") {
            Ok(p) => p.to_string(),
            Err(e) => return ToolOutput::error(e),
        };
        let base = ctx.resolve(opt_str(&input, "path").unwrap_or("."));
        let glob = opt_str(&input, "glob").map(String::from);
        let mode = opt_str(&input, "mode").unwrap_or("files").to_string();
        let context = opt_u64(&input, "context").unwrap_or(0).min(20) as usize;
        let ci = opt_bool(&input, "case_insensitive").unwrap_or(false);
        let limit = opt_u64(&input, "max_results").unwrap_or(200).clamp(1, 2000) as usize;
        let ctx2 = ctx.clone();
        let res = tokio::task::spawn_blocking(move || -> Result<(String, usize, usize), String> {
            let matcher = RegexMatcherBuilder::new()
                .case_insensitive(ci)
                .line_terminator(Some(b'\n'))
                .build(&pattern)
                .map_err(|e| format!("invalid regex: {e}"))?;
            let gm = match &glob {
                Some(g) => Some(
                    GlobPat::new(g)
                        .map_err(|e| format!("invalid glob: {e}"))?
                        .compile_matcher(),
                ),
                None => None,
            };
            let mut searcher = SearcherBuilder::new()
                .line_number(true)
                .binary_detection(BinaryDetection::quit(0))
                .before_context(if mode == "content" { context } else { 0 })
                .after_context(if mode == "content" { context } else { 0 })
                .build();
            let mut out: Vec<String> = Vec::new();
            let mut files = 0usize;
            let mut total = 0usize;
            let mut truncated = false;
            for e in walker(&base).build().flatten() {
                if !e.file_type().is_some_and(|t| t.is_file()) {
                    continue;
                }
                if let Some(gm) = &gm {
                    let name_ok = e.path().file_name().is_some_and(|n| gm.is_match(n));
                    let rel_ok = gm.is_match(e.path().strip_prefix(&base).unwrap_or(e.path()));
                    if !name_ok && !rel_ok {
                        continue;
                    }
                }
                let shown = ctx2.display_path(e.path());
                let remaining = if mode == "content" {
                    limit.saturating_sub(total)
                } else {
                    usize::MAX
                };
                if remaining == 0 {
                    truncated = true;
                    break;
                }
                let mut sink = Collect {
                    path: &shown,
                    lines: Vec::new(),
                    matches: 0,
                    limit: remaining,
                };
                if searcher.search_path(&matcher, e.path(), &mut sink).is_err() || sink.matches == 0
                {
                    continue;
                }
                files += 1;
                total += sink.matches;
                match mode.as_str() {
                    "content" => {
                        if !out.is_empty() && context > 0 {
                            out.push("--".into());
                        }
                        out.extend(sink.lines);
                    }
                    "count" => out.push(format!("{shown}:{}", sink.matches)),
                    _ => {
                        out.push(shown);
                        if out.len() >= limit {
                            truncated = true;
                            break;
                        }
                    }
                }
            }
            let mut s = out.join("\n");
            if truncated {
                s.push_str(&format!(
                    "\n[results stopped at {limit}; narrow the search]"
                ));
            }
            Ok((s, files, total))
        })
        .await;
        match res {
            Ok(Ok((s, files, total))) => {
                if files == 0 {
                    ToolOutput::ok("No matches.").with_summary("0 matches")
                } else {
                    ToolOutput::ok(s).with_summary(format!("{total} matches in {files} files"))
                }
            }
            Ok(Err(e)) => ToolOutput::error(e),
            Err(e) => ToolOutput::error(format!("grep failed: {e}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::HostExecutor;
    use std::sync::Arc;

    fn tree() -> (tempfile::TempDir, ToolCtx) {
        let d = tempfile::tempdir().unwrap();
        let p = d.path();
        std::fs::create_dir_all(p.join("src/inner")).unwrap();
        std::fs::create_dir_all(p.join("target")).unwrap();
        std::fs::write(p.join(".gitignore"), "target/\n").unwrap();
        std::fs::write(
            p.join("src/main.rs"),
            "fn main() {\n    println!(\"hello\");\n}\n",
        )
        .unwrap();
        std::fs::write(p.join("src/inner/lib.rs"), "pub fn hello() {}\n").unwrap();
        std::fs::write(p.join("target/gen.rs"), "fn hello() {}\n").unwrap();
        std::fs::write(p.join("README.md"), "Hello world\n").unwrap();
        // ignore crate only applies .gitignore inside a git repo unless require_git(false)
        std::fs::create_dir(p.join(".git")).unwrap();
        let c = ToolCtx::new(p.to_path_buf(), Arc::new(HostExecutor::new()));
        (d, c)
    }

    #[tokio::test]
    async fn glob_respects_gitignore() {
        let (_d, c) = tree();
        let out = Glob.call(json!({"pattern":"**/*.rs"}), &c).await;
        assert!(out.content.contains("src/main.rs"));
        assert!(out.content.contains("src/inner/lib.rs"));
        assert!(!out.content.contains("target"), "{}", out.content);
        let out = Glob.call(json!({"pattern":"*.md"}), &c).await;
        assert_eq!(out.content.trim(), "README.md");
    }

    #[tokio::test]
    async fn grep_modes() {
        let (_d, c) = tree();
        let out = Grep
            .call(json!({"pattern":"hello","glob":"*.rs"}), &c)
            .await;
        assert!(out.content.contains("src/main.rs") && out.content.contains("src/inner/lib.rs"));
        assert!(!out.content.contains("target"));
        let out = Grep
            .call(json!({"pattern":"println","mode":"content"}), &c)
            .await;
        assert!(out.content.contains("src/main.rs:2:"), "{}", out.content);
        let out = Grep
            .call(
                json!({"pattern":"HELLO","case_insensitive":true,"mode":"count"}),
                &c,
            )
            .await;
        assert!(out.content.contains("README.md:1"));
        let out = Grep.call(json!({"pattern":"("}), &c).await;
        assert!(out.is_error);
    }
}
