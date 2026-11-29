use std::path::PathBuf;

use async_trait::async_trait;
use pigeon_core::{Preview, Tool, ToolCtx, ToolKind, ToolOutput, ToolSpec};
use serde_json::{Value, json};

use crate::util::{diff, opt_bool, str_arg};

pub struct EditFile;

struct Planned {
    path: PathBuf,
    old: String,
    new: String,
    count: usize,
}

impl EditFile {
    async fn plan(&self, input: &Value, ctx: &ToolCtx) -> Result<Planned, String> {
        let p = str_arg(input, "path")?;
        let old_s = str_arg(input, "old_string")?;
        let new_s = str_arg(input, "new_string")?;
        let replace_all = opt_bool(input, "replace_all").unwrap_or(false);
        let path = ctx.resolve(p);
        let shown = ctx.display_path(&path);
        if old_s.is_empty() {
            return Err("old_string is empty. Use write_file to create a file.".into());
        }
        if old_s == new_s {
            return Err("old_string and new_string are identical; nothing would change.".into());
        }
        if !ctx.executor.exists(&path).await {
            return Err(format!(
                "{shown} does not exist. Use write_file to create it."
            ));
        }
        let Some(seen) = ctx.read_hash(&path) else {
            return Err(format!("Read {shown} with read_file before editing it."));
        };
        let bytes = ctx
            .executor
            .read(&path)
            .await
            .map_err(|e| format!("cannot read {shown}: {e}"))?;
        if pigeon_core::tool::content_hash(&bytes) != seen {
            return Err(crate::util::changed_since_read(&shown));
        }
        let content = String::from_utf8_lossy(&bytes).into_owned();

        // Files with CRLF line endings: match the model's LF text against them.
        let crlf = content.contains("\r\n");
        let (old_s, new_s) = if crlf && !old_s.contains("\r\n") {
            (old_s.replace('\n', "\r\n"), new_s.replace('\n', "\r\n"))
        } else {
            (old_s.to_string(), new_s.to_string())
        };

        let count = content.matches(&old_s).count();
        if count == 0 {
            let hint = if content.contains(old_s.trim()) {
                " The text exists with different surrounding whitespace or indentation; copy it exactly from read_file output (without the line-number prefix)."
            } else {
                " Read the file again and copy the exact text, including indentation."
            };
            return Err(format!("old_string was not found in {shown}.{hint}"));
        }
        if count > 1 && !replace_all {
            return Err(format!(
                "old_string appears {count} times in {shown}. Include more surrounding lines to make it unique, or set replace_all to true."
            ));
        }
        let new = if replace_all {
            content.replace(&old_s, &new_s)
        } else {
            content.replacen(&old_s, &new_s, 1)
        };
        Ok(Planned {
            path,
            old: content,
            new,
            count,
        })
    }
}

#[async_trait]
impl Tool for EditFile {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "edit_file".into(),
            description: "Replace exact text in a file. `old_string` must match the file exactly (including indentation; \
                do not include the line-number prefix from read_file) and must be unique unless `replace_all` is true. \
                The file must have been read first."
                .into(),
            schema: json!({
                "type": "object",
                "properties": {
                    "path": {"type": "string"},
                    "old_string": {"type": "string", "description": "Exact text to replace"},
                    "new_string": {"type": "string", "description": "Replacement text"},
                    "replace_all": {"type": "boolean", "description": "Replace every occurrence (default false)"}
                },
                "required": ["path", "old_string", "new_string"],
                "additionalProperties": false
            }),
        }
    }
    fn kind(&self) -> ToolKind {
        ToolKind::Write
    }
    fn describe(&self, input: &Value) -> String {
        input["path"].as_str().unwrap_or("").to_string()
    }
    fn paths(&self, input: &Value, ctx: &ToolCtx) -> Vec<PathBuf> {
        input["path"]
            .as_str()
            .map(|p| vec![ctx.resolve(p)])
            .unwrap_or_default()
    }
    async fn preview(&self, input: &Value, ctx: &ToolCtx) -> Result<Option<Preview>, String> {
        let p = self.plan(input, ctx).await?;
        let shown = ctx.display_path(&p.path);
        let (unified, added, removed) = diff(&shown, &p.old, &p.new);
        Ok(Some(Preview::Diff {
            path: shown,
            unified,
            added,
            removed,
        }))
    }
    async fn call(&self, input: Value, ctx: &ToolCtx) -> ToolOutput {
        let lock = str_arg(&input, "path")
            .map(|p| ctx.file_guard.lock_for(&ctx.resolve(p)))
            .ok();
        let _held = match &lock {
            Some(l) => Some(l.lock().await),
            None => None,
        };
        let p = match self.plan(&input, ctx).await {
            Ok(p) => p,
            Err(e) => return ToolOutput::error(e),
        };
        let shown = ctx.display_path(&p.path);
        if let Some(why) = crate::util::claimed(ctx, &p.path) {
            return ToolOutput::error(why);
        }
        if let Err(e) = ctx.executor.write(&p.path, p.new.as_bytes()).await {
            return ToolOutput::error(format!("cannot write {shown}: {e}"));
        }
        ctx.mark_read(&p.path, p.new.as_bytes());
        let note = crate::util::conflict_note(ctx, &p.path)
            + &crate::util::diagnostics_note(ctx, &p.path, &p.new).await;
        let (unified, added, removed) = diff(&shown, &p.old, &p.new);
        let times = if p.count > 1 {
            format!(" ({} replacements)", p.count)
        } else {
            String::new()
        };
        ToolOutput::ok(format!(
            "Edited {shown}{times}: +{added} −{removed} lines.{note}"
        ))
        .with_summary(format!("+{added} −{removed}"))
        .with_preview(Preview::Diff {
            path: shown,
            unified,
            added,
            removed,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{HostExecutor, fs::ReadFile};
    use std::sync::Arc;

    async fn setup(content: &str) -> (tempfile::TempDir, ToolCtx) {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("f.rs"), content).unwrap();
        let c = ToolCtx::new(d.path().to_path_buf(), Arc::new(HostExecutor::new()));
        ReadFile.call(json!({"path":"f.rs"}), &c).await;
        (d, c)
    }

    #[tokio::test]
    async fn unique_edit_and_diff() {
        let (d, c) = setup("fn a() {}\nfn b() {}\n").await;
        let out = EditFile
            .call(
                json!({"path":"f.rs","old_string":"fn b() {}","new_string":"fn b() { 1 }"}),
                &c,
            )
            .await;
        assert!(!out.is_error, "{}", out.content);
        assert_eq!(out.summary.as_deref(), Some("+1 −1"));
        assert_eq!(
            std::fs::read_to_string(d.path().join("f.rs")).unwrap(),
            "fn a() {}\nfn b() { 1 }\n"
        );
    }

    #[tokio::test]
    async fn refuses_when_file_changed_since_read() {
        let (d, c) = setup("a\nb\n").await;
        std::fs::write(d.path().join("f.rs"), "a\nb\nchanged by someone else\n").unwrap();
        let out = EditFile
            .call(json!({"path":"f.rs","old_string":"a","new_string":"z"}), &c)
            .await;
        assert!(
            out.is_error && out.content.contains("changed since"),
            "{}",
            out.content
        );
        // After reading again the edit works.
        ReadFile.call(json!({"path":"f.rs"}), &c).await;
        let out = EditFile
            .call(
                json!({"path":"f.rs","old_string":"a\n","new_string":"z\n"}),
                &c,
            )
            .await;
        assert!(!out.is_error, "{}", out.content);
    }

    #[tokio::test]
    async fn two_agents_same_file() {
        let (d, c1) = setup("x\n").await;
        // A second agent sharing the guard and the folder.
        let mut c2 = ToolCtx::new(d.path().to_path_buf(), Arc::new(HostExecutor::new()));
        c2.file_guard = c1.file_guard.clone();
        c2.agent_id = "two".into();
        let mut c1 = c1;
        c1.agent_id = "one".into();
        ReadFile.call(json!({"path":"f.rs"}), &c2).await;
        let out = EditFile
            .call(
                json!({"path":"f.rs","old_string":"x","new_string":"y"}),
                &c1,
            )
            .await;
        assert!(!out.is_error, "{}", out.content);
        // c2 read before c1's edit, so its edit is refused instead of overwriting.
        let out = EditFile
            .call(
                json!({"path":"f.rs","old_string":"x","new_string":"q"}),
                &c2,
            )
            .await;
        assert!(out.is_error && out.content.contains("changed since"));
        ReadFile.call(json!({"path":"f.rs"}), &c2).await;
        let out = EditFile
            .call(
                json!({"path":"f.rs","old_string":"y","new_string":"q"}),
                &c2,
            )
            .await;
        assert!(
            !out.is_error && out.content.contains("agent one also edited"),
            "{}",
            out.content
        );
    }

    #[tokio::test]
    async fn ambiguous_and_missing() {
        let (_d, c) = setup("x\nx\n").await;
        let out = EditFile
            .call(json!({"path":"f.rs","old_string":"x","new_string":"y"}), &c)
            .await;
        assert!(out.is_error && out.content.contains("2 times"));
        let out = EditFile
            .call(
                json!({"path":"f.rs","old_string":"x","new_string":"y","replace_all":true}),
                &c,
            )
            .await;
        assert!(!out.is_error);
        let out = EditFile
            .call(
                json!({"path":"f.rs","old_string":"zzz","new_string":"y"}),
                &c,
            )
            .await;
        assert!(out.is_error && out.content.contains("not found"));
    }

    #[tokio::test]
    async fn must_read_first_and_crlf() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("w.txt"), "a\r\nb\r\n").unwrap();
        let c = ToolCtx::new(d.path().to_path_buf(), Arc::new(HostExecutor::new()));
        let out = EditFile
            .call(
                json!({"path":"w.txt","old_string":"a\nb","new_string":"c\nd"}),
                &c,
            )
            .await;
        assert!(out.is_error && out.content.contains("before editing"));
        ReadFile.call(json!({"path":"w.txt"}), &c).await;
        let out = EditFile
            .call(
                json!({"path":"w.txt","old_string":"a\nb","new_string":"c\nd"}),
                &c,
            )
            .await;
        assert!(!out.is_error, "{}", out.content);
        assert_eq!(
            std::fs::read_to_string(d.path().join("w.txt")).unwrap(),
            "c\r\nd\r\n"
        );
    }
}
