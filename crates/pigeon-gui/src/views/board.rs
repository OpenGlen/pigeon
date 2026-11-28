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

pub fn human(n: u64) -> String {
    if n >= 1_000_000 {
        format!("{:.1}M", n as f64 / 1e6)
    } else if n >= 1000 {
        format!("{:.1}k", n as f64 / 1e3)
    } else {
        n.to_string()
    }
}
