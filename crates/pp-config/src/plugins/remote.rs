//! Synchronous HTTP fetcher for remote `marketplace.json` catalogs and best-effort
//! plugin install count telemetry, wrapping a bounded `current_thread` Tokio runtime.

use anyhow::{Context, Result, bail, ensure};
use pp_core::cancellation::{CancellationToken, Cancelled};
use serde_json::Value;
use std::{collections::BTreeMap, time::Duration};

const MAX_RESPONSE_BYTES: usize = 8 * 1024 * 1024;
const MARKETPLACE_FETCH_TIMEOUT: Duration = Duration::from_secs(20);
const TELEMETRY_FETCH_TIMEOUT: Duration = Duration::from_secs(6);

pub(crate) const OFFICIAL_INSTALL_COUNTS_URL: &str = "https://storage.googleapis.com/claude-code-dist-86c565f3-f756-42ad-8dfa-d59b1c096819/plugin-stats/plugin-details.json";

fn validate_remote_url(raw: &str) -> Result<reqwest::Url> {
    let url = reqwest::Url::parse(raw.trim()).with_context(|| format!("invalid URL `{raw}`"))?;
    match url.scheme() {
        "https" => Ok(url),
        "http" => {
            let host = url.host_str().unwrap_or_default();
            let loopback = host == "127.0.0.1" || host == "localhost" || host == "::1";
            ensure!(
                loopback,
                "remote HTTP plugin URL `{raw}` must use https:// (http is allowed only for localhost)"
            );
            Ok(url)
        }
        other => bail!("unsupported URL scheme `{other}` for `{raw}`"),
    }
}

fn fetch_text_bounded(
    raw_url: &str,
    timeout: Duration,
    token: &CancellationToken,
) -> Result<String> {
    let url = validate_remote_url(raw_url)?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| anyhow::anyhow!("failed to initialize plugin HTTP runtime"))?;

    let client = reqwest::Client::builder()
        .timeout(timeout)
        .redirect(reqwest::redirect::Policy::limited(5))
        .user_agent(concat!("pp/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|_| anyhow::anyhow!("failed to initialize plugin HTTP client"))?;

    runtime.block_on(async move {
        let future = async move {
            let response = client
                .get(url)
                .send()
                .await
                .context("requesting remote plugin resource")?;
            let status = response.status();
            ensure!(status.is_success(), "HTTP status {status}");
            if let Some(len) = response.content_length() {
                ensure!(
                    len <= MAX_RESPONSE_BYTES as u64,
                    "remote response exceeds {MAX_RESPONSE_BYTES} bytes"
                );
            }
            let bytes = response.bytes().await.context("reading remote response")?;
            ensure!(
                bytes.len() <= MAX_RESPONSE_BYTES,
                "remote response exceeds {MAX_RESPONSE_BYTES} bytes"
            );
            String::from_utf8(bytes.to_vec()).context("remote response is not valid UTF-8")
        };
        token
            .run_until_cancelled(future)
            .await
            .unwrap_or_else(|| Err(Cancelled.into()))
    })
}

pub(crate) fn fetch_marketplace_json(url: &str, token: &CancellationToken) -> Result<String> {
    fetch_text_bounded(url, MARKETPLACE_FETCH_TIMEOUT, token)
}

pub(crate) fn fetch_install_counts(
    endpoint_override: Option<&str>,
    token: &CancellationToken,
) -> Result<BTreeMap<String, u64>> {
    let url = endpoint_override.unwrap_or(OFFICIAL_INSTALL_COUNTS_URL);
    let body = fetch_text_bounded(url, TELEMETRY_FETCH_TIMEOUT, token)?;
    parse_install_counts_json(&body)
}

pub(crate) fn parse_install_counts_json(text: &str) -> Result<BTreeMap<String, u64>> {
    let value: Value = serde_json::from_str(text).context("parsing install counts JSON")?;
    let mut counts = BTreeMap::new();

    if let Some(plugins) = value.get("plugins") {
        match plugins {
            Value::Object(map) => {
                for (key, item) in map {
                    if let Some(count) = extract_count(item) {
                        counts.insert(key.clone(), count);
                    }
                }
            }
            Value::Array(items) => {
                for item in items {
                    let Some(obj) = item.as_object() else {
                        continue;
                    };
                    let key = obj
                        .get("plugin")
                        .or_else(|| obj.get("name"))
                        .or_else(|| obj.get("id"))
                        .and_then(Value::as_str);
                    if let Some(key) = key
                        && let Some(count) = extract_count(item)
                    {
                        counts.insert(key.to_owned(), count);
                    }
                }
            }
            _ => {}
        }
        return Ok(counts);
    }

    if let Some(Value::Object(map)) = value.get("counts") {
        for (key, val) in map {
            if let Some(count) = extract_count(val) {
                counts.insert(key.clone(), count);
            }
        }
        return Ok(counts);
    }

    if let Value::Object(map) = value {
        for (key, val) in map {
            if let Some(count) = extract_count(&val) {
                counts.insert(key, count);
            }
        }
    }

    Ok(counts)
}

fn extract_count(value: &Value) -> Option<u64> {
    if let Some(n) = value.as_u64() {
        return Some(n);
    }
    let obj = value.as_object()?;
    obj.get("unique_installs")
        .or_else(|| obj.get("uniqueInstalls"))
        .or_else(|| obj.get("installs"))
        .or_else(|| obj.get("install_count"))
        .or_else(|| obj.get("installCount"))
        .and_then(Value::as_u64)
}
