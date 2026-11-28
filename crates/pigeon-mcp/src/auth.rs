//! OAuth sign-in for remote MCP servers. Tokens live in the OS keychain
//! (never in config files). The browser comes back to a one-shot listener on
//! 127.0.0.1.

use async_trait::async_trait;
use rmcp::transport::auth::{
    AuthError, AuthorizationManager, AuthorizationRequest, AuthorizationSession, CredentialStore,
    StoredCredentials,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::http::NeedsAuth;

const SERVICE: &str = "pigeon-mcp";

fn entry(server: &str) -> Option<keyring::Entry> {
    if std::env::var_os("PIGEON_NO_KEYCHAIN").is_some() {
        return None;
    }
    keyring::Entry::new(SERVICE, &format!("oauth:{server}")).ok()
}

/// Tokens for one server in the OS keychain.
pub struct KeychainStore {
    server: String,
}

#[async_trait]
impl CredentialStore for KeychainStore {
    async fn load(&self) -> Result<Option<StoredCredentials>, AuthError> {
        let Some(e) = entry(&self.server) else {
            return Ok(None);
        };
        match e.get_password() {
            Ok(json) => Ok(serde_json::from_str(&json).ok()),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(err) => Err(AuthError::CredentialStoreError(err.to_string())),
        }
    }
    async fn save(&self, credentials: StoredCredentials) -> Result<(), AuthError> {
        let e = entry(&self.server)
            .ok_or_else(|| AuthError::CredentialStoreError("no keychain available".into()))?;
        let json = serde_json::to_string(&credentials)
            .map_err(|err| AuthError::CredentialStoreError(err.to_string()))?;
        e.set_password(&json)
            .map_err(|err| AuthError::CredentialStoreError(err.to_string()))
    }
    async fn clear(&self) -> Result<(), AuthError> {
        if let Some(e) = entry(&self.server) {
            let _ = e.delete_credential();
        }
        Ok(())
    }
}

pub fn has_token(server: &str) -> bool {
    entry(server).is_some_and(|e| e.get_password().is_ok())
}

/// Forget a server's tokens. Returns whether there were any.
pub fn logout(server: &str) -> bool {
    entry(server).is_some_and(|e| e.delete_credential().is_ok())
}

/// A manager with the stored tokens, for connecting.
pub(crate) async fn manager(server: &str, url: &str) -> anyhow::Result<AuthorizationManager> {
    let mut m = AuthorizationManager::new(url).await?;
    m.set_credential_store(KeychainStore {
        server: server.to_string(),
    });
    if !m.initialize_from_store().await? {
        return Err(NeedsAuth(format!("run `pigeon mcp login {server}`")).into());
    }
    Ok(m)
}

/// A sign-in in progress: open `url` in a browser; `finish` completes when the
/// browser comes back (or fails after `timeout`).
pub struct Login {
    pub url: String,
    pub finish: tokio::task::JoinHandle<anyhow::Result<()>>,
}

/// Start signing in to `server` at `url`.
pub async fn login(server: &str, url: &str, timeout: std::time::Duration) -> anyhow::Result<Login> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let redirect = format!("http://127.0.0.1:{port}/callback");
    let mut m = AuthorizationManager::new(url).await?;
    m.set_credential_store(KeychainStore {
        server: server.to_string(),
    });
    let meta = m.resolve_metadata().await?;
    m.set_metadata(meta.metadata);
    let session = AuthorizationSession::new(
        m,
        AuthorizationRequest::new(redirect.clone()).with_client_name("Pigeon"),
    )
    .await
    .map_err(|(_, e)| e)?;
    let auth_url = session.get_authorization_url().to_string();
    let finish = tokio::spawn(async move {
        let callback = tokio::time::timeout(timeout, wait_for_callback(listener))
            .await
            .map_err(|_| anyhow::anyhow!("sign-in timed out"))??;
        session
            .handle_callback_url(&format!("http://127.0.0.1:{port}{callback}"))
            .await?;
        Ok(())
    });
    Ok(Login {
        url: auth_url,
        finish,
    })
}

/// Accept connections until one asks for `/callback?...`; answer it with a short page.
pub async fn wait_for_callback(listener: tokio::net::TcpListener) -> anyhow::Result<String> {
    loop {
        let (mut sock, _) = listener.accept().await?;
        let mut buf = vec![0u8; 8192];
        let n = sock.read(&mut buf).await?;
        let req = String::from_utf8_lossy(&buf[..n]);
        let path = req
            .lines()
            .next()
            .and_then(|l| l.split_whitespace().nth(1))
            .unwrap_or("")
            .to_string();
        if !path.starts_with("/callback") {
            let _ = sock
                .write_all(
                    b"HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\nconnection: close\r\n\r\n",
                )
                .await;
            continue;
        }
        let body = "<!doctype html><meta charset=utf-8><title>Pigeon</title><body style=\"font-family:sans-serif;padding:40px\"><h2>Signed in.</h2><p>You can close this tab and go back to Pigeon.</p>";
        let resp = format!(
            "HTTP/1.1 200 OK\r\ncontent-type: text/html; charset=utf-8\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
            body.len()
        );
        let _ = sock.write_all(resp.as_bytes()).await;
        return Ok(path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn callback_listener_returns_the_path() {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        let wait = tokio::spawn(wait_for_callback(l));
        let get = |path: &'static str| async move {
            let mut s = tokio::net::TcpStream::connect(("127.0.0.1", port))
                .await
                .unwrap();
            s.write_all(format!("GET {path} HTTP/1.1\r\nhost: x\r\n\r\n").as_bytes())
                .await
                .unwrap();
            let mut out = String::new();
            s.read_to_string(&mut out).await.unwrap();
            out
        };
        assert!(get("/favicon.ico").await.starts_with("HTTP/1.1 404"));
        assert!(
            get("/callback?code=abc&state=xyz")
                .await
                .contains("Signed in.")
        );
        assert_eq!(wait.await.unwrap().unwrap(), "/callback?code=abc&state=xyz");
    }
}
