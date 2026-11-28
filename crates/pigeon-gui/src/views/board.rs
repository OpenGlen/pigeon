//! Labels shared by the session views (status, project names, numbers).

use pigeon_protocol::AgentStatus;

use crate::ui::Status;

pub fn status_of(s: AgentStatus) -> Status {
    match s {
        AgentStatus::Running => Status::Running,
        AgentStatus::Waiting => Status::Waiting,
        AgentStatus::Done => Status::Done,
        AgentStatus::Stopped | AgentStatus::Failed => Status::Stopped,
    }
}

pub fn status_label(s: AgentStatus) -> &'static str {
    match s {
        AgentStatus::Running => "Running",
        AgentStatus::Waiting => "Waiting for you",
        AgentStatus::Done => "Done",
        AgentStatus::Stopped => "Stopped",
        AgentStatus::Failed => "Failed",
    }
}

pub fn project_name(path: &str) -> String {
    std::path::Path::new(path)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string())
}

pub fn verb(tool: &str) -> &'static str {
    match tool {
        "edit_file" | "write_file" => "Edit file",
        "shell" => "Run command",
        "web_fetch" => "Fetch page",
        "web_search" => "Search the web",
        _ => "Use tool",
    }
}

/// A tool's name as people read it: `read_file` → "Read",
/// `mcp__github__create_issue` → "github · create issue".
pub fn tool_label(name: &str) -> String {
    let fixed = match name {
        "read_file" => "Read",
        "write_file" => "Write",
        "edit_file" => "Edit",
        "glob" => "Find files",
        "grep" => "Search",
        "shell" => "Run",
        "web_fetch" => "Fetch",
        "web_search" => "Web search",
        "todo_write" => "Update plan",
        "task" => "Sub Agent",
        "ask_user" => "Ask you",
        "memory" => "Memory",
        "lsp" => "Code lookup",
        "debug" => "Debug",
        "computer" => "Computer",
        "look" => "Look at image",
        "pdf" => "Read PDF",
        "process_list" => "Processes",
        "process_output" => "Process output",
        "process_stop" => "Stop process",
        "skill" => "Skill",
        "tool_search" => "Find tools",
        "list_mcp_resources" => "List resources",
        "read_mcp_resource" => "Read resource",
        _ => "",
    };
    if !fixed.is_empty() {
        return fixed.to_string();
    }
    if let Some(rest) = name.strip_prefix("mcp__")
        && let Some((server, tool)) = rest.split_once("__")
    {
        return format!("{server} · {}", tool.replace('_', " "));
    }
    let words = name.replace('_', " ");
    let mut c = words.chars();
    match c.next() {
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
        None => String::new(),
    }
}
