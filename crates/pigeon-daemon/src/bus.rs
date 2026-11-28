//! Numbered events with a replay buffer, so a client that reconnects can ask
//! for everything after the last sequence number it saw.

use std::collections::VecDeque;
use std::sync::Mutex;

use pigeon_protocol::EventEnvelope;
use serde_json::Value;
use tokio::sync::broadcast;

const KEEP: usize = 10_000;

pub struct Bus {
    inner: Mutex<BusInner>,
    tx: broadcast::Sender<EventEnvelope>,
}

struct BusInner {
    seq: u64,
    backlog: VecDeque<EventEnvelope>,
}

impl Default for Bus {
    fn default() -> Self {
        let (tx, _) = broadcast::channel(4096);
        Self {
            inner: Mutex::new(BusInner {
                seq: 0,
                backlog: VecDeque::new(),
            }),
            tx,
        }
    }
}

impl Bus {
    pub fn publish(&self, kind: &str, agent_id: Option<&str>, data: Value) -> u64 {
        let mut g = self.inner.lock().unwrap();
        g.seq += 1;
        let env = EventEnvelope {
            seq: g.seq,
            ts: chrono::Local::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, false),
            agent_id: agent_id.map(String::from),
            kind: kind.to_string(),
            data,
        };
        g.backlog.push_back(env.clone());
        while g.backlog.len() > KEEP {
            g.backlog.pop_front();
        }
        // Sent while holding the lock so subscribers see events in order.
        let _ = self.tx.send(env);
        g.seq
    }

    pub fn last_seq(&self) -> u64 {
        self.inner.lock().unwrap().seq
    }

    /// Stored events after `after` plus a live receiver, with no gap between them.
    pub fn subscribe(
        &self,
        after: Option<u64>,
    ) -> (Vec<EventEnvelope>, broadcast::Receiver<EventEnvelope>) {
        let g = self.inner.lock().unwrap();
        let rx = self.tx.subscribe();
        let backlog = match after {
            Some(a) => g.backlog.iter().filter(|e| e.seq > a).cloned().collect(),
            None => Vec::new(),
        };
        (backlog, rx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn replay_then_live() {
        let b = Bus::default();
        b.publish("a", None, json!(1));
        b.publish("b", None, json!(2));
        let (back, mut rx) = b.subscribe(Some(1));
        assert_eq!(back.len(), 1);
        assert_eq!(back[0].kind, "b");
        b.publish("c", Some("x"), json!(3));
        let live = rx.recv().await.unwrap();
        assert_eq!((live.seq, live.kind.as_str()), (3, "c"));
    }
}
