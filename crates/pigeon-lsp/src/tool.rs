//! `lsp`: read-only code intelligence (definition, references, hover, symbols,
//! implementations, call hierarchy, current problems).

use std::path::Path;
use std::sync::Arc;

use async_trait::async_trait;
use pigeon_core::{Tool, ToolCtx, ToolKind, ToolOutput, ToolSpec};
use serde_json::{Value, json};

use crate::client::{path_of, uri};
use crate::hub::LspHub;

const MAX_ITEMS: usize = 50;

pub struct LspTool {
    hub: Arc<LspHub>,
}

impl LspTool {
    pub fn new(hub: Arc<LspHub>) -> Self {
        Self { hub }
    }
}

const OPS: &[&str] = &[
    "definition",
    "references",
    "hover",
    "document_symbols",
    "workspace_symbols",
    "implementation",
    "incoming_calls",
    "outgoing_calls",
    "diagnostics",
];

/// `path:line:col  code` for a location (1-based).
fn location(hub_root: &Path, loc: &Value) -> Option<String> {
    let u = loc.get("uri").or_else(|| loc.get("targetUri"))?.as_str()?;
    let range = loc
        .get("range")
        .or_else(|| loc.get("targetSelectionRange"))
        .or_else(|| loc.get("targetRange"))?;
    let line = range["start"]["line"].as_u64()? as usize;
    let col = range["start"]["character"].as_u64().unwrap_or(0) as usize;
    let path = path_of(u);
    let code = std::fs::read_to_string(&path)
        .ok()
        .and_then(|t| {
            t.lines()
                .nth(line)
                .map(|l| l.trim().chars().take(140).collect::<String>())
        })
        .unwrap_or_default();
    let shown = path
        .strip_prefix(hub_root)
        .map(|r| r.display().to_string())
        .unwrap_or_else(|_| path.display().to_string());
    Some(format!("{shown}:{}:{}  {code}", line + 1, col + 1))
}

fn locations(root: &Path, v: &Value) -> Vec<String> {
    match v {
        Value::Array(a) => a.iter().filter_map(|l| location(root, l)).collect(),
        Value::Object(_) => location(root, v).into_iter().collect(),
        _ => vec![],
    }
}

fn symbol_kind(k: u64) -> &'static str {
    match k {
        2 => "module",
        5 => "class",
        6 => "method",
        8 => "field",
        9 => "constructor",
        10 => "enum",
        11 => "interface",
        12 => "function",
        13 => "variable",
        14 => "constant",
        22 => "enum member",
        23 => "struct",
        26 => "type parameter",
        _ => "symbol",
    }
}

fn document_symbols(v: &Value, depth: usize, out: &mut Vec<String>) {
    for s in v.as_array().into_iter().flatten() {
        let name = s["name"].as_str().unwrap_or("");
        let kind = symbol_kind(s["kind"].as_u64().unwrap_or(0));
        let line = s
            .get("selectionRange")
            .or_else(|| s.get("range"))
            .or_else(|| s["location"].get("range"))
            .and_then(|r| r["start"]["line"].as_u64())
            .unwrap_or(0)
            + 1;
        out.push(format!(
            "{}{kind} {name}  (line {line})",
            "  ".repeat(depth)
        ));
        if let Some(children) = s.get("children") {
            document_symbols(children, depth + 1, out);
        }
    }
}

fn hover_text(v: &Value) -> String {
    match v.get("contents") {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Object(o)) => o
            .get("value")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        Some(Value::Array(a)) => a
            .iter()
            .map(|x| {
                x.as_str().map(String::from).unwrap_or_else(|| {
                    x.get("value")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string()
                })
            })
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

fn cap(mut lines: Vec<String>) -> String {
    if lines.is_empty() {
        return "Nothing found.".into();
    }
    let n = lines.len();
    lines.truncate(MAX_ITEMS);
    let mut s = lines.join("\n");
    if n > MAX_ITEMS {
        s.push_str(&format!("\n… and {} more", n - MAX_ITEMS));
    }
    s
}

#[async_trait]
impl Tool for LspTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "lsp".into(),
            description: "Ask the language server about code: definition, references, hover (types and docs), document_symbols, workspace_symbols (needs query), implementation, incoming_calls, outgoing_calls, diagnostics (current errors and warnings for a file). Give the 1-based line (as shown by read_file) and either the name of the symbol on that line (`symbol`) or its 1-based `character`. More precise than grep for code navigation."
                .into(),
            schema: json!({
                "type": "object",
                "properties": {
                    "operation": {"type": "string", "enum": OPS},
                    "file": {"type": "string", "description": "Path of a file in the project"},
                    "line": {"type": "integer", "description": "1-based line of the symbol"},
                    "character": {"type": "integer", "description": "1-based column within the line"},
                    "symbol": {"type": "string", "description": "Name of the symbol on that line (instead of character)"},
                    "query": {"type": "string", "description": "For workspace_symbols"}
                },
                "required": ["operation", "file"],
                "additionalProperties": false
            }),
        }
    }
    fn kind(&self) -> ToolKind {
        ToolKind::Read
    }
    fn describe(&self, input: &Value) -> String {
        let op = input.get("operation").and_then(Value::as_str).unwrap_or("");
        let f = input.get("file").and_then(Value::as_str).unwrap_or("");
        match input.get("line").and_then(Value::as_u64) {
            Some(l) => format!("{op} {f}:{l}"),
            None => format!("{op} {f}"),
        }
    }
    fn paths(&self, input: &Value, ctx: &ToolCtx) -> Vec<std::path::PathBuf> {
        input
            .get("file")
            .and_then(Value::as_str)
            .map(|f| vec![ctx.resolve(f)])
            .unwrap_or_default()
    }
    async fn call(&self, input: Value, ctx: &ToolCtx) -> ToolOutput {
        let op = input.get("operation").and_then(Value::as_str).unwrap_or("");
        let Some(file) = input.get("file").and_then(Value::as_str) else {
            return ToolOutput::error("`file` is required");
        };
        let path = ctx.resolve(file);
        if !path.is_file() {
            return ToolOutput::error(format!("{} isn't a file", path.display()));
        }
        let client = match self.hub.client_with_install(&path, ctx).await {
            Ok(c) => c,
            Err(e) => {
                return ToolOutput::error(format!(
                    "Can't use the language server: {e}. Use grep and read_file instead."
                ));
            }
        };
        if let Err(e) = client.ensure_open(&path) {
            return ToolOutput::error(format!("can't read {}: {e}", path.display()));
        }
        let root = ctx.project_root.clone();
        let line = input
            .get("line")
            .and_then(Value::as_u64)
            .unwrap_or(1)
            .saturating_sub(1);
        // Column: given directly, or where `symbol` appears on the line, or the first word.
        let line_text = std::fs::read_to_string(&path)
            .ok()
            .and_then(|t| t.lines().nth(line as usize).map(String::from))
            .unwrap_or_default();
        let character = match (
            input.get("character").and_then(Value::as_u64),
            input.get("symbol").and_then(Value::as_str),
        ) {
            (_, Some(sym)) if line_text.contains(sym) => {
                let byte = line_text.find(sym).unwrap_or(0);
                line_text[..byte].encode_utf16().count() as u64
            }
            (Some(c), _) => c.saturating_sub(1),
            _ => line_text
                .find(|c: char| c.is_alphanumeric() || c == '_')
                .map(|b| line_text[..b].encode_utf16().count() as u64)
                .unwrap_or(0),
        };
        let doc = json!({"uri": uri(&path)});
        let pos = json!({"textDocument": doc, "position": {"line": line, "character": character}});
        let needs_pos = matches!(
            op,
            "definition"
                | "references"
                | "hover"
                | "implementation"
                | "incoming_calls"
                | "outgoing_calls"
        );
        if needs_pos && input.get("line").is_none() {
            return ToolOutput::error(format!("{op} needs `line` and `character`"));
        }
        let result: anyhow::Result<String> = async {
            Ok(match op {
                "definition" => cap(locations(
                    &root,
                    &client.request("textDocument/definition", pos).await?,
                )),
                "implementation" => cap(locations(
                    &root,
                    &client.request("textDocument/implementation", pos).await?,
                )),
                "references" => {
                    let mut p = pos.clone();
                    p["context"] = json!({"includeDeclaration": true});
                    cap(locations(
                        &root,
                        &client.request("textDocument/references", p).await?,
                    ))
                }
                "hover" => {
                    let h = hover_text(&client.request("textDocument/hover", pos).await?);
                    if h.trim().is_empty() {
                        "No information at that position.".into()
                    } else {
                        h
                    }
                }
                "document_symbols" => {
                    let mut out = Vec::new();
                    document_symbols(
                        &client
                            .request("textDocument/documentSymbol", json!({"textDocument": doc}))
                            .await?,
                        0,
                        &mut out,
                    );
                    cap(out)
                }
                "workspace_symbols" => {
                    let q = input.get("query").and_then(Value::as_str).unwrap_or("");
                    let v = client
                        .request("workspace/symbol", json!({"query": q}))
                        .await?;
                    cap(v
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|s| {
                            let loc = location(&root, &s["location"])?;
                            Some(format!(
                                "{} {}  {loc}",
                                symbol_kind(s["kind"].as_u64().unwrap_or(0)),
                                s["name"].as_str().unwrap_or("")
                            ))
                        })
                        .collect())
                }
                "incoming_calls" | "outgoing_calls" => {
                    let items = client
                        .request("textDocument/prepareCallHierarchy", pos)
                        .await?;
                    let Some(item) = items.as_array().and_then(|a| a.first()).cloned() else {
                        return Ok("No function at that position.".to_string());
                    };
                    let method = if op == "incoming_calls" {
                        "callHierarchy/incomingCalls"
                    } else {
                        "callHierarchy/outgoingCalls"
                    };
                    let key = if op == "incoming_calls" { "from" } else { "to" };
                    let calls = client.request(method, json!({"item": item})).await?;
                    cap(calls
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|c| {
                            let it = &c[key];
                            let loc = location(
                                &root,
                                &json!({"uri": it["uri"], "range": it["selectionRange"]}),
                            )?;
                            Some(format!("{}  {loc}", it["name"].as_str().unwrap_or("")))
                        })
                        .collect())
                }
                "diagnostics" => {
                    let all = client.all_diagnostics();
                    let list = all.get(&uri(&path)).cloned().unwrap_or_default();
                    cap(list
                        .iter()
                        .map(|d| {
                            format!(
                                "{}:{}: {}: {}",
                                file,
                                d["range"]["start"]["line"].as_u64().unwrap_or(0) + 1,
                                match d["severity"].as_u64() {
                                    Some(1) => "error",
                                    Some(2) => "warning",
                                    Some(3) => "info",
                                    _ => "hint",
                                },
                                d["message"]
                                    .as_str()
                                    .unwrap_or("")
                                    .lines()
                                    .next()
                                    .unwrap_or("")
                            )
                        })
                        .collect())
                }
                other => anyhow::bail!("unknown operation {other}; use one of {}", OPS.join(", ")),
            })
        }
        .await;
        let result = match result {
            Ok(t)
                if (t == "Nothing found." || t.starts_with("No "))
                    && client.started.elapsed() < std::time::Duration::from_secs(60)
                    && !input
                        .get("_retried")
                        .is_some_and(|v| v == &Value::Bool(true)) =>
            {
                // A server that just started may still be indexing; try once more.
                tokio::time::sleep(std::time::Duration::from_secs(3)).await;
                let mut again = input.clone();
                again["_retried"] = Value::Bool(true);
                return Box::pin(self.call(again, ctx)).await;
            }
            other => other,
        };
        match result {
            Ok(t) => ToolOutput::ok(t).with_summary(client.name.clone()),
            Err(e) => ToolOutput::error(format!("{e:#}")),
        }
    }
}
