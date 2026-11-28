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

fn new_server() -> TestServer {
    TestServer {
        tool_router: TestServer::tool_router(),
        prompt_router: TestServer::prompt_router(),
    }
}

/// `--http <port> [--token <t>]`: serve streamable HTTP on 127.0.0.1, requiring
/// `Authorization: Bearer <t>` when a token is given. Prints the port it listens on.
async fn serve_http(port: u16, token: Option<String>) -> anyhow::Result<()> {
    use rmcp::transport::streamable_http_server::{
        StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
    };
    use std::sync::Arc;
    let service = Arc::new(StreamableHttpService::new(
        || Ok(new_server()),
        Arc::new(LocalSessionManager::default()),
        StreamableHttpServerConfig::default(),
    ));
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port)).await?;
    println!("listening {}", listener.local_addr()?.port());
    loop {
        let (sock, _) = listener.accept().await?;
        let service = service.clone();
        let token = token.clone();
        tokio::spawn(async move {
            let svc =
                hyper::service::service_fn(move |req: hyper::Request<hyper::body::Incoming>| {
                    let service = service.clone();
                    let token = token.clone();
                    async move {
                        use http_body_util::BodyExt;
                        if let Some(t) = &token {
                            let want = format!("Bearer {t}");
                            let ok = req
                                .headers()
                                .get("authorization")
                                .and_then(|v| v.to_str().ok())
                                == Some(want.as_str());
                            if !ok {
                                let resp = hyper::Response::builder()
                                    .status(401)
                                    .header("www-authenticate", "Bearer")
                                    .body(
                                        http_body_util::Full::new(hyper::body::Bytes::new())
                                            .map_err(|e| match e {})
                                            .boxed(),
                                    )
                                    .unwrap();
                                return Ok::<_, std::convert::Infallible>(resp);
                            }
                        }
                        Ok(service.handle(req).await.map(|b| b.boxed()))
                    }
                });
            let _ = hyper::server::conn::http1::Builder::new()
                .serve_connection(hyper_util::rt::TokioIo::new(sock), svc)
                .await;
        });
    }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    eprintln!("test server starting");
    let args: Vec<String> = std::env::args().collect();
    if let Some(i) = args.iter().position(|a| a == "--http") {
        let port = args.get(i + 1).and_then(|p| p.parse().ok()).unwrap_or(0);
        let token = args
            .iter()
            .position(|a| a == "--token")
            .and_then(|j| args.get(j + 1).cloned());
        return serve_http(port, token).await;
    }
    new_server()
        .serve(rmcp::transport::stdio())
        .await?
        .waiting()
        .await?;
    Ok(())
}
