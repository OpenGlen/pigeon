use std::path::PathBuf;

use async_trait::async_trait;
use pigeon_core::{Preview, Tool, ToolCtx, ToolKind, ToolOutput, ToolSpec};
use serde_json::{Value, json};

use crate::util::{diff, looks_binary, opt_u64, str_arg};

const DEFAULT_LIMIT: usize = 2000;
const MAX_LINE: usize = 2000;

pub struct ReadFile;

#[async_trait]
impl Tool for ReadFile {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "read_file".into(),
            description: "Read a text file. Returns lines prefixed with their line numbers (`   12\\t...`). \
                Reads up to 2000 lines from `offset` (1-based, default 1); use `offset` and `limit` for larger files. \
                Reading a directory lists its entries. Image files (PNG, JPEG, GIF, WebP, BMP) are shown to you as images. Always read a file before editing it."
                .into(),
            schema: json!({
                "type": "object",
                "properties": {
                    "path": {"type": "string", "description": "File path, absolute or relative to the working directory"},
                    "offset": {"type": "integer", "description": "First line to read (1-based)"},
                    "limit": {"type": "integer", "description": "Maximum number of lines"}
                },
                "required": ["path"],
                "additionalProperties": false
            }),
        }
    }
    fn kind(&self) -> ToolKind {
        ToolKind::Read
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
    async fn call(&self, input: Value, ctx: &ToolCtx) -> ToolOutput {
        let p = match str_arg(&input, "path") {
            Ok(p) => p,
            Err(e) => return ToolOutput::error(e),
        };
        let path = ctx.resolve(p);
        let shown = ctx.display_path(&path);
        if path.is_dir() {
            let mut entries: Vec<String> = match std::fs::read_dir(&path) {
                Ok(rd) => rd
                    .flatten()
                    .map(|e| {
                        let n = e.file_name().to_string_lossy().into_owned();
                        if e.path().is_dir() {
                            format!("{n}/")
                        } else {
                            n
                        }
                    })
                    .collect(),
                Err(e) => return ToolOutput::error(format!("cannot list {shown}: {e}")),
            };
            entries.sort();
            let n = entries.len();
            return ToolOutput::ok(format!(
                "{shown} is a directory with {n} entries:\n{}",
                entries.join("\n")
            ))
            .with_summary(format!("{n} entries"));
        }
        let bytes = match ctx.executor.read(&path).await {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return ToolOutput::error(format!("{shown} does not exist."));
            }
            Err(e) => return ToolOutput::error(format!("cannot read {shown}: {e}")),
        };
        if pigeon_core::image::is_image(&bytes) {
            // Images go to the model as images (vision models only; the agent
            // replaces them with a note for others).
            return match ctx.images.store_bytes(&bytes) {
                Ok(img) => {
                    let mut out = ToolOutput::ok(format!(
                        "{shown} is an image ({} bytes); it is attached{}.",
                        bytes.len(),
                        if img.width > 0 {
                            format!(", shown at {}×{}", img.width, img.height)
                        } else {
                            String::new()
                        }
                    ))
                    .with_summary(img.label());
                    out.images = vec![img];
                    out
                }
                Err(e) => ToolOutput::error(format!(
                    "{shown} looks like an image but can't be read: {e:#}"
                )),
            };
        }
        if looks_binary(&bytes) {
            return ToolOutput::error(format!(
                "{shown} is a binary file ({} bytes) and cannot be shown as text.",
                bytes.len()
            ));
        }
        let text = String::from_utf8_lossy(&bytes);
        ctx.mark_read(&path, &bytes);
        let total = text.lines().count();
        if total == 0 {
            return ToolOutput::ok(format!("{shown} is empty.")).with_summary("empty");
        }
        let offset = opt_u64(&input, "offset").unwrap_or(1).max(1) as usize;
        let limit = opt_u64(&input, "limit")
            .map(|l| l as usize)
            .unwrap_or(DEFAULT_LIMIT)
            .max(1);
        if offset > total {
            return ToolOutput::error(format!(
                "{shown} has {total} lines; offset {offset} is past the end."
            ));
        }
        let mut out = String::new();
        let mut shown_text = String::new();
        let mut count = 0;
        for (i, line) in text.lines().enumerate().skip(offset - 1).take(limit) {
            let line = if line.chars().count() > MAX_LINE {
                format!(
                    "{}… [line truncated]",
                    line.chars().take(MAX_LINE).collect::<String>()
                )
            } else {
                line.to_string()
            };
            out.push_str(&format!("{:>6}\t{}\n", i + 1, line));
            shown_text.push_str(&line);
            shown_text.push('\n');
            count += 1;
        }
        let last = offset + count - 1;
        if last < total {
            out.push_str(&format!(
                "\n[Showing lines {offset}-{last} of {total}. Use offset={} to read more.]\n",
                last + 1
            ));
        }
        let summary = if count == total {
            format!("{total} lines")
        } else {
            format!("lines {offset}-{last} of {total}")
        };
        ToolOutput::ok(out)
            .with_summary(summary)
            .with_preview(Preview::File {
                path: shown,
                start_line: offset,
                text: shown_text,
            })
    }
}

pub struct WriteFile;

impl WriteFile {
    async fn plan(
        &self,
        input: &Value,
        ctx: &ToolCtx,
    ) -> Result<(PathBuf, String, Option<String>), String> {
        let p = str_arg(input, "path")?;
        let content = str_arg(input, "content")?;
        let path = ctx.resolve(p);
        if path.is_dir() {
            return Err(format!("{} is a directory.", ctx.display_path(&path)));
        }
        let old = if ctx.executor.exists(&path).await {
            let Some(seen) = ctx.read_hash(&path) else {
                return Err(format!(
                    "{} already exists. Read it with read_file before overwriting it, or use edit_file for a partial change.",
                    ctx.display_path(&path)
                ));
            };
            let b = ctx.executor.read(&path).await.map_err(|e| e.to_string())?;
            if pigeon_core::tool::content_hash(&b) != seen {
                return Err(crate::util::changed_since_read(&ctx.display_path(&path)));
            }
            Some(String::from_utf8_lossy(&b).into_owned())
        } else {
            None
        };
        Ok((path, content.to_string(), old))
    }
}

#[async_trait]
impl Tool for WriteFile {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "write_file".into(),
            description: "Create a file, or replace a whole file. Parent directories are created. \
                An existing file must be read first. Prefer edit_file for changing part of a file."
                .into(),
            schema: json!({
                "type": "object",
                "properties": {
                    "path": {"type": "string"},
                    "content": {"type": "string", "description": "The complete new file content"}
                },
                "required": ["path", "content"],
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
        let (path, content, old) = self.plan(input, ctx).await?;
        let shown = ctx.display_path(&path);
        let (unified, added, removed) = diff(&shown, old.as_deref().unwrap_or(""), &content);
        Ok(Some(Preview::Diff {
            path: shown,
            unified,
            added,
            removed,
        }))
    }
    async fn call(&self, input: Value, ctx: &ToolCtx) -> ToolOutput {
        // Hold the file's lock across check and write (other agents may share the folder).
        let lock = str_arg(&input, "path")
            .map(|p| ctx.file_guard.lock_for(&ctx.resolve(p)))
            .ok();
        let _held = match &lock {
            Some(l) => Some(l.lock().await),
            None => None,
        };
        let (path, content, old) = match self.plan(&input, ctx).await {
            Ok(x) => x,
            Err(e) => return ToolOutput::error(e),
        };
        let shown = ctx.display_path(&path);
        if let Some(why) = crate::util::claimed(ctx, &path) {
            return ToolOutput::error(why);
        }
        if let Err(e) = ctx.executor.write(&path, content.as_bytes()).await {
            return ToolOutput::error(format!("cannot write {shown}: {e}"));
        }
        ctx.mark_read(&path, content.as_bytes());
        let note = crate::util::conflict_note(ctx, &path)
            + &crate::util::diagnostics_note(ctx, &path, &content).await;
        let (unified, added, removed) = diff(&shown, old.as_deref().unwrap_or(""), &content);
        let (msg, summary) = match old {
            None => (
                format!("Created {shown} ({} lines).", content.lines().count()),
                format!("+{added} · new"),
            ),
            Some(_) => (
                format!("Wrote {shown} (+{added} −{removed})."),
                format!("+{added} −{removed}"),
            ),
        };
        ToolOutput::ok(msg + &note)
            .with_summary(summary)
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
    use crate::HostExecutor;
    use std::sync::Arc;

    fn ctx(dir: &std::path::Path) -> ToolCtx {
        ToolCtx::new(dir.to_path_buf(), Arc::new(HostExecutor::new()))
    }

    #[tokio::test]
    async fn read_with_offset_and_limit() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("a.txt"), "one\ntwo\nthree\nfour\n").unwrap();
        let c = ctx(d.path());
        let out = ReadFile
            .call(json!({"path":"a.txt","offset":2,"limit":2}), &c)
            .await;
        assert!(!out.is_error);
        assert!(out.content.contains("     2\ttwo"));
        assert!(out.content.contains("     3\tthree"));
        assert!(!out.content.contains("four\n"));
        assert!(out.content.contains("offset=4"));
    }

    #[tokio::test]
    async fn read_image() {
        let d = tempfile::tempdir().unwrap();
        // A 1×1 PNG.
        let png: &[u8] = &[
            0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 0x0d, 0x49, 0x48, 0x44, 0x52,
            0, 0, 0, 1, 0, 0, 0, 1, 8, 6, 0, 0, 0, 0x1f, 0x15, 0xc4, 0x89, 0, 0, 0, 0x0d, 0x49,
            0x44, 0x41, 0x54, 0x78, 0xda, 0x63, 0x64, 0xf8, 0xcf, 0x50, 0x0f, 0, 0x03, 0x86, 0x01,
            0x80, 0x5a, 0x34, 0x7d, 0x6b, 0, 0, 0, 0, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60,
            0x82,
        ];
        std::fs::write(d.path().join("p.png"), png).unwrap();
        let mut c = ctx(d.path());
        c.images = Arc::new(pigeon_core::ImageStore::new(d.path().join("store")));
        let out = ReadFile.call(json!({"path":"p.png"}), &c).await;
        assert!(!out.is_error, "{}", out.content);
        assert_eq!(out.images.len(), 1);
        assert_eq!((out.images[0].width, out.images[0].height), (1, 1));
        assert!(out.images[0].path.starts_with(d.path().join("store")));
    }

    #[tokio::test]
    async fn read_missing_and_binary() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("b.bin"), [0u8, 1, 2]).unwrap();
        let c = ctx(d.path());
        assert!(
            ReadFile
                .call(json!({"path":"nope"}), &c)
                .await
                .content
                .contains("does not exist")
        );
        assert!(
            ReadFile
                .call(json!({"path":"b.bin"}), &c)
                .await
                .content
                .contains("binary")
        );
    }

    #[tokio::test]
    async fn write_requires_read_for_existing_files() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("x.txt"), "old\n").unwrap();
        let c = ctx(d.path());
        let out = WriteFile
            .call(json!({"path":"x.txt","content":"new\n"}), &c)
            .await;
        assert!(out.is_error && out.content.contains("Read it"));
        ReadFile.call(json!({"path":"x.txt"}), &c).await;
        let out = WriteFile
            .call(json!({"path":"x.txt","content":"new\n"}), &c)
            .await;
        assert!(!out.is_error, "{}", out.content);
        assert_eq!(
            std::fs::read_to_string(d.path().join("x.txt")).unwrap(),
            "new\n"
        );
        let out = WriteFile
            .call(json!({"path":"sub/dir/new.txt","content":"hi\n"}), &c)
            .await;
        assert!(!out.is_error);
        assert!(d.path().join("sub/dir/new.txt").exists());
    }
}
