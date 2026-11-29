use serde_json::Value;

pub fn str_arg<'a>(input: &'a Value, key: &str) -> Result<&'a str, String> {
    input
        .get(key)
        .and_then(|v| v.as_str())
        .ok_or_else(|| format!("missing required string argument '{key}'"))
}

pub fn opt_str<'a>(input: &'a Value, key: &str) -> Option<&'a str> {
    input
        .get(key)
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
}

pub fn opt_u64(input: &Value, key: &str) -> Option<u64> {
    input.get(key).and_then(|v| {
        v.as_u64()
            .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
    })
}

pub fn opt_bool(input: &Value, key: &str) -> Option<bool> {
    input
        .get(key)
        .and_then(|v| v.as_bool().or_else(|| v.as_str().map(|s| s == "true")))
}

/// Unified diff plus added/removed line counts.
pub fn diff(path: &str, old: &str, new: &str) -> (String, usize, usize) {
    let d = similar::TextDiff::from_lines(old, new);
    let mut added = 0;
    let mut removed = 0;
    for op in d.ops() {
        for c in d.iter_changes(op) {
            match c.tag() {
                similar::ChangeTag::Insert => added += 1,
                similar::ChangeTag::Delete => removed += 1,
                similar::ChangeTag::Equal => {}
            }
        }
    }
    let unified = d
        .unified_diff()
        .context_radius(3)
        .header(&format!("a/{path}"), &format!("b/{path}"))
        .to_string();
    (unified, added, removed)
}

pub fn looks_binary(bytes: &[u8]) -> bool {
    bytes.iter().take(8192).any(|&b| b == 0)
}

pub fn changed_since_read(shown: &str) -> String {
    format!(
        "{shown} changed since you last read it (another agent or the user edited it). Read it again with read_file, then redo your change."
    )
}

/// Why this session can't change `path` now, if it can't.
pub fn claimed(ctx: &pigeon_core::ToolCtx, path: &std::path::Path) -> Option<String> {
    ctx.claims.as_ref().and_then(|c| c.take(path).err())
}

/// A note for the model when another agent wrote the same file recently.
pub fn conflict_note(ctx: &pigeon_core::ToolCtx, path: &std::path::Path) -> String {
    // Sessions on tickets are kept apart by their claims, and a later step may
    // well change what an earlier one wrote.
    let who = match &ctx.claims {
        Some(_) => "ticket sessions",
        None => &ctx.agent_id,
    };
    match ctx.file_guard.record_write(path, who) {
        Some(other) => format!(
            " Note: agent {other} also edited this file in the last 10 minutes; check that your changes don't conflict with theirs."
        ),
        None => String::new(),
    }
}

/// Problems the language server found after a write (empty when there are none
/// new, or no server for this file type). Also tells the UIs.
pub async fn diagnostics_note(
    ctx: &pigeon_core::ToolCtx,
    path: &std::path::Path,
    text: &str,
) -> String {
    let Some(ci) = &ctx.code_intel else {
        return String::new();
    };
    match ci.after_write(ctx, path, text).await {
        Some((note, items)) => {
            if let Some(s) = &ctx.services {
                s.emit(pigeon_core::AgentEvent::Diagnostics(items));
            }
            note
        }
        None => String::new(),
    }
}
