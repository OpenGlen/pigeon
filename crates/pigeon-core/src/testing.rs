//! Deterministic providers for tests and debugging:
//! - `MockProvider` plays scripted responses.
//! - `RecordingProvider` wraps a real provider and saves every response's events.
//! - `ReplayProvider` plays a recording back offline.

use std::collections::VecDeque;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use anyhow::{Result, anyhow};
use async_trait::async_trait;
use futures::StreamExt;
use serde_json::Value;

use crate::provider::{Event, EventStream, Provider, ProviderRequest, StopReason};

/// Plays one scripted response per `stream` call and records each request.
pub struct MockProvider {
    responses: Mutex<VecDeque<Vec<Event>>>,
    pub requests: Arc<Mutex<Vec<ProviderRequest>>>,
}

impl MockProvider {
    pub fn new(responses: Vec<Vec<Event>>) -> Self {
        Self {
            responses: Mutex::new(responses.into()),
            requests: Arc::new(Mutex::new(Vec::new())),
        }
    }

    /// A response that is just text.
    /// A scripted "prompt too long" error.
    pub fn context_error() -> Vec<Event> {
        Vec::new()
    }

    pub fn text(t: &str) -> Vec<Event> {
        vec![
            Event::TextDelta { text: t.into() },
            Event::Stop {
                reason: StopReason::EndTurn,
            },
        ]
    }

    /// A response calling one tool.
    pub fn tool_call(id: &str, name: &str, input: Value) -> Vec<Event> {
        vec![
            Event::ToolCallStart {
                index: 0,
                id: id.into(),
                name: name.into(),
                extra: None,
            },
            Event::ToolCallArgsDelta {
                index: 0,
                json: input.to_string(),
            },
            Event::ToolCallEnd { index: 0 },
            Event::Stop {
                reason: StopReason::ToolUse,
            },
        ]
    }

    /// A response calling several tools.
    pub fn tool_calls(calls: &[(&str, &str, Value)]) -> Vec<Event> {
        let mut ev = Vec::new();
        for (i, (id, name, input)) in calls.iter().enumerate() {
            ev.push(Event::ToolCallStart {
                index: i,
                id: (*id).into(),
                name: (*name).into(),
                extra: None,
            });
            ev.push(Event::ToolCallArgsDelta {
                index: i,
                json: input.to_string(),
            });
            ev.push(Event::ToolCallEnd { index: i });
        }
        ev.push(Event::Stop {
            reason: StopReason::ToolUse,
        });
        ev
    }
}

#[async_trait]
impl Provider for MockProvider {
    fn name(&self) -> &str {
        "mock"
    }
    async fn stream(&self, req: ProviderRequest) -> Result<EventStream> {
        self.requests.lock().unwrap().push(req);
        let next = self
            .responses
            .lock()
            .unwrap()
            .pop_front()
            .ok_or_else(|| anyhow!("mock provider has no more scripted responses"))?;
        if next.is_empty() {
            // `MockProvider::context_error()`.
            return Err(anyhow!(
                "HTTP 400: prompt is too long: the context length was exceeded"
            ));
        }
        Ok(Box::pin(futures::stream::iter(next.into_iter().map(Ok))))
    }
}

/// Saves the events of every response as one JSON line: `[event, event, ...]`.
pub struct RecordingProvider {
    inner: Arc<dyn Provider>,
    path: PathBuf,
}

impl RecordingProvider {
    pub fn new(inner: Arc<dyn Provider>, path: impl Into<PathBuf>) -> Self {
        Self {
            inner,
            path: path.into(),
        }
    }
}

#[async_trait]
impl Provider for RecordingProvider {
    fn name(&self) -> &str {
        self.inner.name()
    }
    async fn stream(&self, req: ProviderRequest) -> Result<EventStream> {
        let mut s = self.inner.stream(req).await?;
        let path = self.path.clone();
        let (tx, rx) = futures::channel::mpsc::unbounded();
        tokio::spawn(async move {
            let mut got = Vec::new();
            while let Some(item) = s.next().await {
                if let Ok(ev) = &item {
                    got.push(ev.clone());
                }
                if tx.unbounded_send(item).is_err() {
                    break;
                }
            }
            if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(&path) {
                let _ = writeln!(f, "{}", serde_json::to_string(&got).unwrap_or_default());
            }
        });
        Ok(Box::pin(rx))
    }
}

/// Plays back a file written by `RecordingProvider`.
pub struct ReplayProvider {
    inner: MockProvider,
    name: String,
}

impl ReplayProvider {
    pub fn load(path: &Path, name: &str) -> Result<Self> {
        let text = std::fs::read_to_string(path)?;
        let mut responses = Vec::new();
        for line in text.lines().filter(|l| !l.trim().is_empty()) {
            responses.push(serde_json::from_str::<Vec<Event>>(line)?);
        }
        Ok(Self {
            inner: MockProvider::new(responses),
            name: name.into(),
        })
    }
}

#[async_trait]
impl Provider for ReplayProvider {
    fn name(&self) -> &str {
        &self.name
    }
    async fn stream(&self, req: ProviderRequest) -> Result<EventStream> {
        self.inner.stream(req).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::message::Message;
    use futures::StreamExt;

    fn req() -> ProviderRequest {
        ProviderRequest {
            model: "m".into(),
            system: String::new(),
            messages: vec![Message::user_text("x")],
            tools: vec![],
            max_tokens: 10,
            effort: None,
        }
    }

    #[tokio::test]
    async fn record_then_replay() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rec.jsonl");
        let inner: Arc<dyn Provider> = Arc::new(MockProvider::new(vec![
            MockProvider::text("one"),
            MockProvider::text("two"),
        ]));
        let rec = RecordingProvider::new(inner, &path);
        for _ in 0..2 {
            let evs: Vec<_> = rec.stream(req()).await.unwrap().collect().await;
            assert_eq!(evs.len(), 2);
        }
        // the recorder writes after the stream ends; give its task a moment
        for _ in 0..50 {
            if std::fs::read_to_string(&path)
                .map(|s| s.lines().count() == 2)
                .unwrap_or(false)
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        let rp = ReplayProvider::load(&path, "mock").unwrap();
        let first: Vec<Event> = rp
            .stream(req())
            .await
            .unwrap()
            .map(|e| e.unwrap())
            .collect()
            .await;
        assert_eq!(first[0], Event::TextDelta { text: "one".into() });
        let second: Vec<Event> = rp
            .stream(req())
            .await
            .unwrap()
            .map(|e| e.unwrap())
            .collect()
            .await;
        assert_eq!(second[0], Event::TextDelta { text: "two".into() });
        assert!(rp.stream(req()).await.is_err());
    }
}
