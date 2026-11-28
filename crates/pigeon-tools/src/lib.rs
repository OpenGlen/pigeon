//! Built-in tools and the host executor.

pub mod ask;
pub mod edit;
pub mod executor;
pub mod fs;
pub mod search;
pub mod shell;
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
    r.register(Arc::new(web::WebFetch::new(http.clone())));
    r.register(Arc::new(web::WebSearch::new(http)));
    r.register(Arc::new(todo::TodoWrite));
    r.register(Arc::new(ask::AskUser));
    r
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
