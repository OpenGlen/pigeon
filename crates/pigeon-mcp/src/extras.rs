//! Resources (tools and `@server:uri` mentions) and prompts (`/mcp__server__prompt`).

use async_trait::async_trait;
use pigeon_core::{Tool, ToolCtx, ToolKind, ToolOutput, ToolSpec};
use rmcp::model::{GetPromptRequestParams, ReadResourceRequestParams, ResourceContents};
use serde_json::{Value, json};

use crate::config::tool_name;
use crate::hub::McpHub;

fn contents_text(contents: &[ResourceContents]) -> String {
    contents
        .iter()
        .map(|c| match c {
            ResourceContents::TextResourceContents { text, .. } => text.clone(),
            ResourceContents::BlobResourceContents { uri, mime_type, .. } => {
                format!(
                    "[binary resource {uri} ({})]",
                    mime_type.as_deref().unwrap_or("unknown type")
                )
            }
            other => serde_json::to_string(other).unwrap_or_default(),
        })
        .collect::<Vec<_>>()
        .join("\n")
}

impl McpHub {
    pub async fn read_resource(&self, server: &str, uri: &str) -> anyhow::Result<String> {
        let client = self
            .client(server)
            .ok_or_else(|| anyhow::anyhow!("the MCP server {server} isn't connected"))?;
        let r = client
            .read_resource(ReadResourceRequestParams::new(uri))
            .await?;
        Ok(contents_text(&r.contents))
    }

    /// `@server:uri` mentions of connected servers' resources, as (mention, server, uri).
    pub fn mentions(&self, text: &str) -> Vec<(String, String, String)> {
        let servers: Vec<String> = self.statuses().into_iter().map(|s| s.name).collect();
        text.split_whitespace()
            .filter_map(|w| {
                let w = w.trim_end_matches([',', '.', ')', ';']);
                let (server, uri) = w.strip_prefix('@')?.split_once(':')?;
                (servers.iter().any(|s| s == server) && !uri.is_empty())
                    .then(|| (w.to_string(), server.to_string(), uri.to_string()))
            })
            .collect()
    }

    /// Append the contents of mentioned resources to the message.
    pub async fn expand_mentions(&self, text: &str) -> String {
        let mut out = text.to_string();
        for (_, server, uri) in self.mentions(text) {
            match self.read_resource(&server, &uri).await {
                Ok(body) => out.push_str(&format!(
                    "\n\n<resource server=\"{server}\" uri=\"{uri}\">\n{body}\n</resource>"
                )),
                Err(e) => out.push_str(&format!("\n\n[could not read {server}:{uri}: {e:#}]")),
            }
        }
        out
    }

    /// `/mcp__server__prompt` commands with a description, for `/` menus.
    pub fn prompt_commands(&self) -> Vec<(String, String)> {
        self.prompts()
            .into_iter()
            .map(|(server, p)| {
                let args: Vec<String> = p
                    .arguments
                    .unwrap_or_default()
                    .iter()
                    .map(|a| a.name.clone())
                    .collect();
                let desc = p.description.unwrap_or_default();
                let desc = if args.is_empty() {
                    desc
                } else {
                    format!("{desc} (args: {})", args.join(" "))
                };
                (format!("/{}", tool_name(&server, &p.name)), desc)
            })
            .collect()
    }

    /// If `text` is `/mcp__server__prompt arg1 arg2 …`, the prompt's text with
    /// the arguments filled in (positional, in the prompt's declared order).
    pub async fn expand_prompt(&self, text: &str) -> Option<anyhow::Result<String>> {
        let rest = text.trim_start().strip_prefix('/')?;
        let (cmd, args) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
        let (server, prompt) = self
            .prompts()
            .into_iter()
            .find(|(s, p)| tool_name(s, &p.name) == cmd)?;
        Some(self.get_prompt(&server, &prompt, args).await)
    }

    async fn get_prompt(
        &self,
        server: &str,
        prompt: &rmcp::model::Prompt,
        args: &str,
    ) -> anyhow::Result<String> {
        let client = self
            .client(server)
            .ok_or_else(|| anyhow::anyhow!("the MCP server {server} isn't connected"))?;
        let declared = prompt.arguments.clone().unwrap_or_default();
        let words: Vec<&str> = args.split_whitespace().collect();
        let mut map = serde_json::Map::new();
        for (i, a) in declared.iter().enumerate() {
            // The last argument takes the rest of the line.
            let value = if i + 1 == declared.len() {
                words.get(i..).map(|w| w.join(" "))
            } else {
                words.get(i).map(|w| w.to_string())
            };
            match value.filter(|v| !v.is_empty()) {
                Some(v) => {
                    map.insert(a.name.clone(), Value::String(v));
                }
                None if a.required == Some(true) => anyhow::bail!("the prompt needs `{}`", a.name),
                None => {}
            }
        }
        let mut req = GetPromptRequestParams::new(prompt.name.clone());
        if !map.is_empty() {
            req = req.with_arguments(map);
        }
        let r = client.get_prompt(req).await?;
        let parts: Vec<String> = r
            .messages
            .iter()
            .map(|m| {
                let text = m
                    .content
                    .as_text()
                    .map(|t| t.text.clone())
                    .unwrap_or_else(|| serde_json::to_string(&m.content).unwrap_or_default());
                match m.role {
                    rmcp::model::Role::Assistant => format!("(assistant) {text}"),
                    _ => text,
                }
            })
            .collect();
        Ok(parts.join("\n\n"))
    }
}

pub struct ListResourcesTool {
    hub: McpHub,
}

pub struct ReadResourceTool {
    hub: McpHub,
}

impl ListResourcesTool {
    pub fn new(hub: McpHub) -> Self {
        Self { hub }
    }
}

impl ReadResourceTool {
    pub fn new(hub: McpHub) -> Self {
        Self { hub }
    }
}

#[async_trait]
impl Tool for ListResourcesTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "list_mcp_resources".into(),
            description: "List resources (files, records, documents) that connected MCP servers offer. Read one with read_mcp_resource.".into(),
            schema: json!({
                "type": "object",
                "properties": {"server": {"type": "string", "description": "Only this server"}},
                "additionalProperties": false
            }),
        }
    }
    fn kind(&self) -> ToolKind {
        ToolKind::Read
    }
    fn describe(&self, input: &Value) -> String {
        input
            .get("server")
            .and_then(Value::as_str)
            .unwrap_or("all servers")
            .to_string()
    }
    async fn call(&self, input: Value, _ctx: &ToolCtx) -> ToolOutput {
        let only = input.get("server").and_then(Value::as_str);
        let list: Vec<String> = self
            .hub
            .resources()
            .into_iter()
            .filter(|(s, _)| only.is_none_or(|o| o == s))
            .map(|(s, r)| {
                let desc = r
                    .description
                    .clone()
                    .map(|d| format!(": {d}"))
                    .unwrap_or_default();
                format!("- {s} {} ({}){desc}", r.uri, r.name)
            })
            .collect();
        if list.is_empty() {
            return ToolOutput::ok("No resources.").with_summary("0 resources");
        }
        let n = list.len();
        ToolOutput::ok(list.join("\n")).with_summary(format!("{n} resources"))
    }
}

#[async_trait]
impl Tool for ReadResourceTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "read_mcp_resource".into(),
            description: "Read a resource from an MCP server by its URI (see list_mcp_resources)."
                .into(),
            schema: json!({
                "type": "object",
                "properties": {
                    "server": {"type": "string"},
                    "uri": {"type": "string"}
                },
                "required": ["server", "uri"],
                "additionalProperties": false
            }),
        }
    }
    fn kind(&self) -> ToolKind {
        ToolKind::Read
    }
    fn describe(&self, input: &Value) -> String {
        format!(
            "{} {}",
            input.get("server").and_then(Value::as_str).unwrap_or(""),
            input.get("uri").and_then(Value::as_str).unwrap_or("")
        )
    }
    async fn call(&self, input: Value, _ctx: &ToolCtx) -> ToolOutput {
        let server = input.get("server").and_then(Value::as_str).unwrap_or("");
        let uri = input.get("uri").and_then(Value::as_str).unwrap_or("");
        match self.hub.read_resource(server, uri).await {
            Ok(t) => ToolOutput::ok(t).with_summary(server.to_string()),
            Err(e) => ToolOutput::error(format!("{e:#}")),
        }
    }
}
