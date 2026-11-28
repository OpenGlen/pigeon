//! A small MCP server for Pigeon's tests: a read-only tool, a writing tool, a
//! failing tool, a slow tool, an image tool, one prompt and one resource.
//! Usage: `pigeon-mcp-test-server` (stdio).

use rmcp::handler::server::router::prompt::PromptRouter;
use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::*;
use rmcp::service::RequestContext;
use rmcp::{
    ErrorData, RoleServer, ServerHandler, ServiceExt, prompt, prompt_handler, prompt_router,
    schemars, tool, tool_handler, tool_router,
};

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
struct EchoArgs {
    /// Text to echo back
    text: String,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
struct WriteArgs {
    /// Key to store
    key: String,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
struct SleepArgs {
    /// Milliseconds to wait
    ms: u64,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
struct ReviewArgs {
    /// What to review
    subject: String,
}

#[derive(Clone)]
struct TestServer {
    tool_router: ToolRouter<Self>,
    prompt_router: PromptRouter<Self>,
}

#[tool_router]
impl TestServer {
    #[tool(description = "Echo the text back", annotations(read_only_hint = true))]
    fn echo(&self, Parameters(a): Parameters<EchoArgs>) -> String {
        format!("echo: {}", a.text)
    }

    #[tool(
        description = "Store a key (changes state)",
        annotations(read_only_hint = false, destructive_hint = false)
    )]
    fn store(&self, Parameters(a): Parameters<WriteArgs>) -> String {
        format!("stored {}", a.key)
    }

    #[tool(description = "Always fails")]
    fn fail(&self) -> Result<CallToolResult, ErrorData> {
        Ok(CallToolResult::error(vec![ContentBlock::text("it broke")]))
    }

    #[tool(description = "Wait, then answer", annotations(read_only_hint = true))]
    async fn sleep(&self, Parameters(a): Parameters<SleepArgs>) -> String {
        tokio::time::sleep(std::time::Duration::from_millis(a.ms)).await;
        "awake".into()
    }

    #[tool(description = "Return a 1x1 PNG", annotations(read_only_hint = true))]
    fn pixel(&self) -> Result<CallToolResult, ErrorData> {
        const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";
        Ok(CallToolResult::success(vec![
            ContentBlock::text("a pixel"),
            ContentBlock::image(PNG, "image/png"),
        ]))
    }
}

#[prompt_router]
impl TestServer {
    #[prompt(name = "review", description = "Review something")]
    async fn review(&self, Parameters(a): Parameters<ReviewArgs>) -> Vec<PromptMessage> {
        vec![PromptMessage::new_text(
            Role::User,
            format!("Please review {} carefully.", a.subject),
        )]
    }
}

#[tool_handler(router = self.tool_router)]
#[prompt_handler(router = self.prompt_router)]
impl ServerHandler for TestServer {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(
            ServerCapabilities::builder()
                .enable_tools()
                .enable_prompts()
                .enable_resources()
                .build(),
        )
        .with_instructions("Use echo to repeat text. Test server for Pigeon.")
    }

    async fn list_resources(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListResourcesResult, ErrorData> {
        Ok(ListResourcesResult::with_all_items(vec![
            Resource::new("test://notes/readme", "readme").with_mime_type("text/plain"),
        ]))
    }

    async fn read_resource(
        &self,
        request: ReadResourceRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<ReadResourceResponse, ErrorData> {
        match request.uri.as_str() {
            "test://notes/readme" => Ok(ReadResourceResult::new(vec![ResourceContents::text(
                "The readme says hi.",
                request.uri,
            )])
            .into()),
            uri => Err(ErrorData::resource_not_found(
                format!("no resource at {uri}"),
                None,
            )),
        }
    }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    eprintln!("test server starting");
    let server = TestServer {
        tool_router: TestServer::tool_router(),
        prompt_router: TestServer::prompt_router(),
    };
    server
        .serve(rmcp::transport::stdio())
        .await?
        .waiting()
        .await?;
    Ok(())
}
