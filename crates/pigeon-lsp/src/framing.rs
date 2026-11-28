//! `Content-Length` framed JSON messages, as used by LSP and DAP.

use serde_json::Value;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWrite, AsyncWriteExt};

/// Read one message; `Ok(None)` at end of stream.
pub async fn read_message<R: AsyncBufRead + Unpin>(r: &mut R) -> anyhow::Result<Option<Value>> {
    let mut len: Option<usize> = None;
    loop {
        let mut line = String::new();
        if r.read_line(&mut line).await? == 0 {
            return Ok(None);
        }
        let line = line.trim_end_matches(['\r', '\n']);
        if line.is_empty() {
            if len.is_some() {
                break;
            }
            continue; // stray blank line before headers
        }
        if let Some((k, v)) = line.split_once(':')
            && k.trim().eq_ignore_ascii_case("content-length")
        {
            len = Some(v.trim().parse()?);
        }
    }
    let mut body = vec![0u8; len.unwrap_or(0)];
    r.read_exact(&mut body).await?;
    Ok(Some(serde_json::from_slice(&body)?))
}

pub async fn write_message<W: AsyncWrite + Unpin>(w: &mut W, msg: &Value) -> anyhow::Result<()> {
    let body = serde_json::to_vec(msg)?;
    w.write_all(format!("Content-Length: {}\r\n\r\n", body.len()).as_bytes())
        .await?;
    w.write_all(&body).await?;
    w.flush().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn round_trip_and_partial_reads() {
        let (a, b) = tokio::io::duplex(16); // tiny buffer: forces partial reads
        let writer = tokio::spawn(async move {
            let mut a = a;
            for i in 0..3 {
                write_message(&mut a, &json!({"id": i, "text": "héllo ".repeat(20)}))
                    .await
                    .unwrap();
            }
        });
        let mut r = tokio::io::BufReader::new(b);
        for i in 0..3 {
            let m = read_message(&mut r).await.unwrap().unwrap();
            assert_eq!(m["id"], i);
            assert!(m["text"].as_str().unwrap().starts_with("héllo"));
        }
        writer.await.unwrap();
        assert!(read_message(&mut r).await.unwrap().is_none());
    }
}
