//! Built-in tools and the host executor.

pub mod ask;
pub mod edit;
pub mod executor;
pub mod fs;
pub mod memory;
pub mod plan;
pub mod processes;
pub mod search;
pub mod shell;
pub mod skill;
pub mod task;
pub mod todo;
pub mod util;
pub mod web;

use std::sync::Arc;

use pigeon_core::ToolRegistry;

pub use executor::HostExecutor;

/// The built-in tools.
pub fn default_tools(http: reqwest::Client) -> ToolRegistry {
    let mut r = ToolRegistry::new();
    r.register(Arc::new(fs::ReadFile));
    r.register(Arc::new(fs::WriteFile));
    r.register(Arc::new(edit::EditFile));
    r.register(Arc::new(search::Glob));
    r.register(Arc::new(search::Grep));
    r.register(Arc::new(shell::Shell));
    r.register(Arc::new(processes::ProcessOutput));
    r.register(Arc::new(processes::ProcessStop));
    r.register(Arc::new(processes::ProcessList));
    r.register(Arc::new(web::WebFetch::new(http.clone())));
    r.register(Arc::new(web::WebSearch::new(http)));
    r.register(Arc::new(todo::TodoWrite));
    r.register(Arc::new(ask::AskUser));
    r.register(Arc::new(plan::SubmitPlan));
    r
}

/// Register the `skill` tool and let read-only tools use the skill folders
/// without asking. Does nothing when there are no enabled skills.
pub fn add_skills(
    tools: &mut ToolRegistry,
    ctx: &mut pigeon_core::ToolCtx,
    skills: Vec<pigeon_core::skills::SkillEntry>,
) {
    if !skills.iter().any(|s| s.enabled) {
        return;
    }
    let mut roots: Vec<std::path::PathBuf> = (*ctx.read_roots).clone();
    roots.extend(skills.iter().filter(|s| s.enabled).map(|s| s.dir.clone()));
    ctx.read_roots = Arc::new(roots);
    tools.register(Arc::new(skill::SkillTool::new(Arc::new(skills))));
}

/// Register the `task` tool with these sub-agent definitions.
pub fn add_subagents(tools: &mut ToolRegistry, defs: Vec<pigeon_core::skills::SubAgentDef>) {
    if !defs.is_empty() {
        tools.register(Arc::new(task::TaskTool::new(defs)));
    }
}

/// HTTP client for web tools.
pub fn http_client() -> reqwest::Client {
    reqwest::Client::builder()
        .user_agent(concat!("pigeon/", env!("CARGO_PKG_VERSION")))
        .timeout(std::time::Duration::from_secs(30))
        .redirect(reqwest::redirect::Policy::limited(5))
        .build()
        .expect("http client")
}
