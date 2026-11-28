//! Remote servers over streamable HTTP: static headers, bearer tokens, OAuth.

use std::collections::HashMap;

use rmcp::service::{RoleClient, RunningService};
use rmcp::transport::StreamableHttpClientTransport;
use rmcp::transport::auth::AuthClient;
use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
use rmcp::{ClientHandler, ServiceExt};

use crate::config::{ServerConfig, Transport, expand};

/// The server wants a sign-in (`pigeon mcp login <name>`).
#[derive(Debug)]
pub struct NeedsAuth(pub String);

impl std::fmt::Display for NeedsAuth {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "sign-in needed: {}", self.0)
    }
}

impl std::error::Error for NeedsAuth {}

/// Headers (expanded), with `Authorization: Bearer …` split out for rmcp.
fn headers(
    raw: &std::collections::BTreeMap<String, String>,
) -> anyhow::Result<(HashMap<http::HeaderName, http::HeaderValue>, Option<String>)> {
    let mut map = HashMap::new();
    let mut bearer = None;
    for (k, v) in raw {
        let v = expand(v);
        if k.eq_ignore_ascii_case("authorization")
            && let Some(t) = v
                .strip_prefix("Bearer ")
                .or_else(|| v.strip_prefix("bearer "))
        {
            bearer = Some(t.trim().to_string());
            continue;
        }
        map.insert(
            http::HeaderName::from_bytes(k.as_bytes())?,
            http::HeaderValue::from_str(&v)?,
        );
    }
    Ok((map, bearer))
}

pub(crate) async fn connect<H: ClientHandler>(
    cfg: &ServerConfig,
    handler: H,
) -> anyhow::Result<RunningService<RoleClient, H>> {
    let Transport::Http {
        url,
        headers: raw,
        oauth,
    } = &cfg.transport
    else {
        anyhow::bail!("not an HTTP server");
    };
    let url = expand(url);
    let (map, bearer) = headers(raw)?;
    let mut config = StreamableHttpClientTransportConfig::with_uri(url.clone());
    if !map.is_empty() {
        config = config.custom_headers(map);
    }
    if let Some(b) = bearer {
        config = config.auth_header(b);
    }
    let result = if *oauth || crate::auth::has_token(&cfg.name) {
        let manager = crate::auth::manager(&cfg.name, &url).await?;
        let client = AuthClient::new(reqwest::Client::default(), manager);
        handler
            .serve(StreamableHttpClientTransport::with_client(client, config))
            .await
    } else {
        handler
            .serve(StreamableHttpClientTransport::from_config(config))
            .await
    };
    result.map_err(|e| {
        if e.is_authorization_required() || e.auth_challenge().is_some() {
            anyhow::Error::new(NeedsAuth("the server asked for authorization".into()))
        } else {
            anyhow::Error::new(e)
        }
    })
}
