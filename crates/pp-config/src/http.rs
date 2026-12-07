//! Bounded HTTP response body reading shared across `pp-config`, `pp-llm`, and `pp-mcp`.

use anyhow::{Result, ensure};

/// Stream an HTTP response body into memory while enforcing `max_bytes` on every chunk.
///
/// Rejects oversized chunked responses without buffering past `max_bytes`.
pub async fn read_response_bytes_bounded(
    mut response: reqwest::Response,
    max_bytes: usize,
    read_context: &str,
    limit_error: &str,
) -> Result<Vec<u8>> {
    if let Some(len) = response.content_length() {
        ensure!(len <= max_bytes as u64, "{limit_error}");
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| anyhow::anyhow!("{read_context}"))?
    {
        ensure!(
            bytes.len().saturating_add(chunk.len()) <= max_bytes,
            "{limit_error}"
        );
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}
