//! Shared HTTP plumbing: retries, error messages, SSE parsing, debug capture.

use std::fs::OpenOptions;
use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use eventsource_stream::Eventsource;
use futures::{Stream, StreamExt};
use reqwest::{RequestBuilder, Response, StatusCode};
use serde_json::Value;
use tracing::{debug, warn};

/// Saves request bodies and raw responses for `--debug-http`.
/// Headers are never written, so API keys don't end up on disk.
pub struct Capture {
    dir: PathBuf,
    counter: AtomicU32,
}

impl Capture {
    pub fn new(dir: PathBuf) -> std::io::Result<Self> {
        std::fs::create_dir_all(&dir)?;
        Ok(Self {
            dir,
            counter: AtomicU32::new(0),
        })
    }

    pub fn dir(&self) -> &std::path::Path {
        &self.dir
    }

    /// Start a capture for one request; returns its sequence number.
    pub fn request(&self, url: &str, body: &Value) -> u32 {
        let n = self.counter.fetch_add(1, Ordering::SeqCst) + 1;
        let doc = serde_json::json!({"url": redact_url(url), "body": body});
        let _ = std::fs::write(
            self.dir.join(format!("turn-{n:03}.request.json")),
            serde_json::to_string_pretty(&doc).unwrap_or_default(),
        );
        n
    }

    pub fn append(&self, n: u32, line: &str) {
        if let Ok(mut f) = OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.dir.join(format!("turn-{n:03}.sse")))
        {
            let _ = writeln!(f, "{line}");
        }
    }
}

fn redact_url(url: &str) -> String {
    // Some APIs accept keys as query parameters; never write them.
    match url.split_once('?') {
        Some((base, q)) => {
            let kept: Vec<&str> = q.split('&').filter(|kv| !kv.starts_with("key=")).collect();
            if kept.is_empty() {
                base.to_string()
            } else {
                format!("{base}?{}", kept.join("&"))
            }
        }
        None => url.to_string(),
    }
}

/// Send with retries on 408/409/429/5xx and connection errors (3 retries,
/// exponential backoff with jitter, honoring `retry-after`).
pub async fn send_with_retry(build: impl Fn() -> RequestBuilder, what: &str) -> Result<Response> {
    let mut attempt = 0u32;
    loop {
        let res = build().send().await;
        match res {
            Ok(r) if r.status().is_success() => return Ok(r),
            Ok(r) => {
                let status = r.status();
                let retryable = matches!(status.as_u16(), 408 | 409 | 429 | 500..=599);
                let retry_after = r
                    .headers()
                    .get("retry-after")
                    .and_then(|v| v.to_str().ok())
                    .and_then(|s| s.parse::<f64>().ok());
                let should = r
                    .headers()
                    .get("x-should-retry")
                    .and_then(|v| v.to_str().ok())
                    .map(|v| v != "false")
                    .unwrap_or(true);
                let body = r.text().await.unwrap_or_default();
                if retryable && should && attempt < 3 {
                    let wait = retry_after
                        .map(Duration::from_secs_f64)
                        .unwrap_or_else(|| backoff(attempt));
                    warn!(%status, attempt, wait_ms = wait.as_millis() as u64, "{what}: retrying");
                    tokio::time::sleep(wait.min(Duration::from_secs(60))).await;
                    attempt += 1;
                    continue;
                }
                bail!(
                    "{what} returned HTTP {status}: {}",
                    error_message(status, &body)
                );
            }
            Err(e) => {
                if (e.is_connect() || e.is_timeout()) && attempt < 3 {
                    warn!(attempt, "{what}: connection error, retrying: {e}");
                    tokio::time::sleep(backoff(attempt)).await;
                    attempt += 1;
                    continue;
                }
                return Err(anyhow!("could not reach {what}: {e}"));
            }
        }
    }
}

fn backoff(attempt: u32) -> Duration {
    let base = 500u64 * 2u64.pow(attempt);
    let jitter = (std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .subsec_millis() as u64)
        % 250;
    Duration::from_millis(base + jitter)
}

/// Pull a readable message out of an error body.
pub fn error_message(status: StatusCode, body: &str) -> String {
    if let Ok(v) = serde_json::from_str::<Value>(body) {
        let candidates = [
            v.pointer("/error/message"),
            v.pointer("/message"),
            v.pointer("/error"),
            v.pointer("/0/error/message"),
        ];
        for c in candidates.into_iter().flatten() {
            if let Some(s) = c.as_str() {
                return s.to_string();
            }
        }
    }
    let t = body.trim();
    if t.is_empty() {
        status.canonical_reason().unwrap_or("error").to_string()
    } else {
        t.chars().take(500).collect()
    }
}

/// A parsed server-sent event.
#[derive(Debug, Clone)]
pub struct Sse {
    pub event: String,
    pub data: String,
}

/// Turn a response body into SSE events, teeing raw lines into the capture.
pub fn sse_stream(
    resp: Response,
    capture: Option<(std::sync::Arc<Capture>, u32)>,
) -> impl Stream<Item = Result<Sse>> + Send {
    let cap = Mutex::new(capture);
    resp.bytes_stream()
        .eventsource()
        .map(move |item| match item {
            Ok(ev) => {
                if let Some((c, n)) = cap.lock().unwrap().as_ref() {
                    if !ev.event.is_empty() && ev.event != "message" {
                        c.append(*n, &format!("event: {}", ev.event));
                    }
                    c.append(*n, &format!("data: {}", ev.data));
                }
                debug!(event = %ev.event, len = ev.data.len(), "sse");
                Ok(Sse {
                    event: ev.event,
                    data: ev.data,
                })
            }
            Err(e) => Err(anyhow!("stream error: {e}")),
        })
}
