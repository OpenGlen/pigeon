//! A fake language server for Pigeon's tests. Files are lines of a tiny
//! language: `fn name` defines a function, `name(` calls it, and lines with
//! `ERROR` or `WARN` produce diagnostics.

use std::collections::BTreeMap;

use pigeon_lsp::framing::{read_message, write_message};
use serde_json::{Value, json};

fn word_at(text: &str, line: usize, ch: usize) -> String {
    let Some(l) = text.lines().nth(line) else {
        return String::new();
    };
    let chars: Vec<char> = l.chars().collect();
    let is_w = |c: char| c.is_alphanumeric() || c == '_';
    let mut s = ch.min(chars.len());
    while s > 0 && is_w(chars[s - 1]) {
        s -= 1;
    }
    let mut e = ch.min(chars.len());
    while e < chars.len() && is_w(chars[e]) {
        e += 1;
    }
    chars[s..e].iter().collect()
}

fn range(line: usize, col: usize, len: usize) -> Value {
    json!({"start": {"line": line, "character": col}, "end": {"line": line, "character": col + len}})
}

/// (uri, line) of `fn name`.
fn definition(docs: &BTreeMap<String, String>, name: &str) -> Option<(String, usize, usize)> {
    for (u, t) in docs {
        for (i, l) in t.lines().enumerate() {
            if l.trim_start()
                .strip_prefix("fn ")
                .map(|r| r.split(|c: char| !c.is_alphanumeric() && c != '_').next() == Some(name))
                .unwrap_or(false)
            {
                return Some((u.clone(), i, l.find(name).unwrap_or(0)));
            }
        }
    }
    None
}

/// The function a line belongs to.
fn enclosing(text: &str, line: usize) -> Option<(String, usize)> {
    text.lines()
        .enumerate()
        .take(line + 1)
        .filter_map(|(i, l)| {
            l.trim_start().strip_prefix("fn ").map(|r| {
                (
                    r.split(|c: char| !c.is_alphanumeric() && c != '_')
                        .next()
                        .unwrap_or("")
                        .to_string(),
                    i,
                )
            })
        })
        .last()
}

fn item(u: &str, name: &str, line: usize) -> Value {
    json!({"name": name, "kind": 12, "uri": u, "range": range(line, 0, 1), "selectionRange": range(line, 3, name.len())})
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let mut input = tokio::io::BufReader::new(tokio::io::stdin());
    let mut out = tokio::io::stdout();
    let mut docs: BTreeMap<String, String> = BTreeMap::new();
    while let Some(m) = read_message(&mut input).await? {
        let method = m.get("method").and_then(Value::as_str).unwrap_or("");
        let id = m.get("id").cloned();
        let p = m.get("params").cloned().unwrap_or(Value::Null);
        let doc_uri = p["textDocument"]["uri"].as_str().unwrap_or("").to_string();
        let line = p["position"]["line"].as_u64().unwrap_or(0) as usize;
        let ch = p["position"]["character"].as_u64().unwrap_or(0) as usize;
        let word = docs
            .get(&doc_uri)
            .map(|t| word_at(t, line, ch))
            .unwrap_or_default();
        let result: Option<Value> = match method {
            "initialize" => Some(json!({"capabilities": {
                "textDocumentSync": 1, "definitionProvider": true, "referencesProvider": true, "hoverProvider": true,
                "documentSymbolProvider": true, "workspaceSymbolProvider": true, "implementationProvider": true, "callHierarchyProvider": true
            }})),
            "initialized" => {
                // Ask the client something, as real servers do.
                write_message(&mut out, &json!({"jsonrpc": "2.0", "id": "cfg-1", "method": "workspace/configuration", "params": {"items": [{"section": "test"}]}})).await?;
                None
            }
            "textDocument/didOpen" | "textDocument/didChange" => {
                let text = p["textDocument"]["text"].as_str().map(String::from).or_else(|| p["contentChanges"][0]["text"].as_str().map(String::from)).unwrap_or_default();
                let diags: Vec<Value> = text
                    .lines()
                    .enumerate()
                    .filter_map(|(i, l)| {
                        let sev = if l.contains("ERROR") { 1 } else if l.contains("WARN") { 2 } else { return None };
                        Some(json!({"range": range(i, 0, l.len()), "severity": sev, "source": "fake", "message": format!("found {} here", if sev == 1 { "ERROR" } else { "WARN" })}))
                    })
                    .collect();
                docs.insert(doc_uri.clone(), text);
                write_message(&mut out, &json!({"jsonrpc": "2.0", "method": "textDocument/publishDiagnostics", "params": {"uri": doc_uri, "diagnostics": diags}})).await?;
                None
            }
            "textDocument/definition" | "textDocument/implementation" => Some(match definition(&docs, &word) {
                Some((u, l, c)) => json!([{"uri": u, "range": range(l, c, word.len())}]),
                None => Value::Null,
            }),
            "textDocument/references" => Some(Value::Array(
                docs.iter()
                    .flat_map(|(u, t)| {
                        let w = word.clone();
                        t.lines().enumerate().filter_map(move |(i, l)| l.find(&w).map(|c| json!({"uri": u, "range": range(i, c, w.len())}))).collect::<Vec<_>>()
                    })
                    .collect(),
            )),
            "textDocument/hover" => Some(json!({"contents": {"kind": "markdown", "value": format!("**{word}**: a test symbol")}})),
            "textDocument/documentSymbol" => Some(Value::Array(
                docs.get(&doc_uri)
                    .map(|t| t.lines().enumerate().filter_map(|(i, l)| l.trim_start().strip_prefix("fn ").map(|n| {
                        let name: String = n.chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
                        json!({"name": name, "kind": 12, "range": range(i, 0, l.len()), "selectionRange": range(i, 3, name.len())})
                    })).collect())
                    .unwrap_or_default(),
            )),
            "workspace/symbol" => {
                let q = p["query"].as_str().unwrap_or("").to_string();
                Some(Value::Array(
                    docs.iter()
                        .flat_map(|(u, t)| {
                            let q = q.clone();
                            t.lines().enumerate().filter_map(move |(i, l)| {
                                let n: String = l.trim_start().strip_prefix("fn ")?.chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
                                n.contains(&q).then(|| json!({"name": n, "kind": 12, "location": {"uri": u, "range": range(i, 3, n.len())}}))
                            }).collect::<Vec<_>>()
                        })
                        .collect(),
                ))
            }
            "textDocument/prepareCallHierarchy" => Some(match definition(&docs, &word) {
                Some((u, l, _)) => json!([item(&u, &word, l)]),
                None => Value::Null,
            }),
            "callHierarchy/incomingCalls" => {
                let name = p["item"]["name"].as_str().unwrap_or("").to_string();
                let mut calls = Vec::new();
                for (u, t) in &docs {
                    for (i, l) in t.lines().enumerate() {
                        if l.contains(&format!("{name}(")) && !l.trim_start().starts_with("fn ")
                            && let Some((caller, cl)) = enclosing(t, i)
                        {
                            calls.push(json!({"from": item(u, &caller, cl), "fromRanges": [range(i, 0, 1)]}));
                        }
                    }
                }
                Some(Value::Array(calls))
            }
            "callHierarchy/outgoingCalls" => {
                let name = p["item"]["name"].as_str().unwrap_or("").to_string();
                let mut calls = Vec::new();
                if let Some((u, l, _)) = definition(&docs, &name) {
                    let t = docs[&u].clone();
                    for body in t.lines().skip(l + 1).take_while(|x| !x.trim_start().starts_with("fn ")) {
                        for w in body.split(|c: char| !c.is_alphanumeric() && c != '_' && c != '(') {
                            if let Some(callee) = w.strip_suffix('(').or_else(|| w.split('(').next().filter(|_| w.contains('(')))
                                && let Some((cu, cl, _)) = definition(&docs, callee)
                            {
                                calls.push(json!({"to": item(&cu, callee, cl), "fromRanges": []}));
                            }
                        }
                    }
                }
                Some(Value::Array(calls))
            }
            "shutdown" => Some(Value::Null),
            "exit" => return Ok(()),
            _ => id.as_ref().map(|_| Value::Null),
        };
        if let (Some(id), Some(r)) = (id, result)
            && m.get("result").is_none()
            && m.get("error").is_none()
        {
            write_message(&mut out, &json!({"jsonrpc": "2.0", "id": id, "result": r})).await?;
        }
    }
    Ok(())
}
