//! Remote servers over streamable HTTP (headers now; OAuth in auth.rs).

use crate::config::ServerConfig;

pub(crate) async fn connect<H: rmcp::ClientHandler>(
    cfg: &ServerConfig,
    _handler: H,
) -> anyhow::Result<rmcp::service::RunningService<rmcp::RoleClient, H>> {
    anyhow::bail!("remote MCP server {} isn't supported yet", cfg.name)
}
