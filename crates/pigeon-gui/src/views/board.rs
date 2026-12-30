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

pub fn mode_label(id: &str) -> String {
    id.parse::<pigeon_core::Mode>()
        .map(|m| m.title().to_string())
        .unwrap_or_else(|_| id.to_string())
}
