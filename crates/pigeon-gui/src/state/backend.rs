//! Bridge between GPUI's executor and the tokio-based pigeond client.
//! Socket work runs on a small tokio runtime; results come back as plain futures.

use std::sync::Arc;

use anyhow::{Result, anyhow};
use futures::channel::mpsc;
use pigeon_client::Client;
use pigeon_protocol::{EventEnvelope, Subscribe};
use serde::de::DeserializeOwned;
use serde_json::Value;

pub struct Backend {
    rt: Arc<tokio::runtime::Runtime>,
    client: Arc<Client>,
}

pub fn runtime() -> Arc<tokio::runtime::Runtime> {
    Arc::new(
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("pigeon-io")
            .enable_all()
            .build()
            .expect("tokio runtime"),
    )
}

impl Backend {
    /// Connect to pigeond, starting it if needed.
    pub async fn connect(rt: Arc<tokio::runtime::Runtime>) -> Result<Arc<Backend>> {
        let ep = pigeon_protocol::default_endpoint();
        let client = rt
            .spawn(async move { Client::connect_or_start(&ep).await })
            .await
            .map_err(|e| anyhow!("{e}"))??;
        Ok(Arc::new(Backend {
            rt,
            client: Arc::new(client),
        }))
    }

    /// Call a method. The returned future can be awaited on any executor.
    pub fn call<R: DeserializeOwned + Send + 'static>(
        &self,
        method: &'static str,
        params: Value,
    ) -> impl std::future::Future<Output = Result<R>> + 'static {
        let c = self.client.clone();
        let h = self
            .rt
            .spawn(async move { c.call::<Value, R>(method, params).await });
        async move { h.await.map_err(|e| anyhow!("{e}"))? }
    }

    /// Subscribe to events; the stream ends when the connection closes.
    pub fn subscribe(
        &self,
        after: Option<u64>,
    ) -> impl std::future::Future<Output = Result<mpsc::UnboundedReceiver<EventEnvelope>>> + 'static
    {
        let c = self.client.clone();
        let (tx, rx) = mpsc::unbounded();
        let h = self.rt.spawn(async move {
            let mut events = c
                .subscribe(Subscribe {
                    after_seq: after,
                    agent_id: None,
                })
                .await?;
            tokio::spawn(async move {
                while let Some(e) = events.recv().await {
                    if tx.unbounded_send(e).is_err() {
                        break;
                    }
                }
            });
            anyhow::Ok(())
        });
        async move {
            h.await.map_err(|e| anyhow!("{e}"))??;
            Ok(rx)
        }
    }
}
