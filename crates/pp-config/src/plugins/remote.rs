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

fn is_loopback_host(host: &str) -> bool {
    let host = host.trim_start_matches('[').trim_end_matches(']');
    host.eq_ignore_ascii_case("localhost")
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

fn is_non_public_ip_host(host: &str) -> bool {
    let host = host.trim_start_matches('[').trim_end_matches(']');
    if host.eq_ignore_ascii_case("localhost") {
        return true;
    }
    let Ok(ip) = host.parse::<std::net::IpAddr>() else {
        return false;
    };
    match ip {
        std::net::IpAddr::V4(v4) => {
            v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_unspecified()
                || v4.is_broadcast()
        }
        std::net::IpAddr::V6(v6) => {
            v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_unique_local()
                || v6.is_unicast_link_local()
        }
    }
}

fn validate_remote_url(raw: &str) -> Result<reqwest::Url> {
    let url = reqwest::Url::parse(raw.trim()).with_context(|| format!("invalid URL `{raw}`"))?;
    match url.scheme() {
        "https" => Ok(url),
        "http" => {
            let host = url.host_str().unwrap_or_default();
            ensure!(
                is_loopback_host(host),
                "remote HTTP plugin URL `{raw}` must use https:// (http is allowed only for localhost)"
            );
            Ok(url)
        }
        other => bail!("unsupported URL scheme `{other}` for `{raw}`"),
    }
}

fn validate_redirect_target(target: &reqwest::Url, initial_loopback: bool) -> Result<()> {
    validate_remote_url(target.as_str())?;
    if !initial_loopback {
        let host = target.host_str().unwrap_or_default();
        ensure!(
            !is_non_public_ip_host(host),
            "refusing redirect to non-public address `{host}`"
        );
    }
    Ok(())
}

fn fetch_text_bounded(
    raw_url: &str,
    timeout: Duration,
    token: &CancellationToken,
) -> Result<String> {
    let url = validate_remote_url(raw_url)?;
    let initial_loopback = is_loopback_host(url.host_str().unwrap_or_default());
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| anyhow::anyhow!("failed to initialize plugin HTTP runtime"))?;

    let redirect = reqwest::redirect::Policy::custom(move |attempt| {
        if attempt.previous().len() >= 5 {
            return attempt.error(std::io::Error::other("too many redirects"));
        }
        if let Err(err) = validate_redirect_target(attempt.url(), initial_loopback) {
            return attempt.error(std::io::Error::other(err.to_string()));
        }
        attempt.follow()
    });

    let client = reqwest::Client::builder()
        .timeout(timeout)
        .redirect(redirect)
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
            let limit_msg = format!("remote response exceeds {MAX_RESPONSE_BYTES} bytes");
            let bytes = crate::http::read_response_bytes_bounded(
                response,
                MAX_RESPONSE_BYTES,
                "reading remote response",
                &limit_msg,
            )
            .await?;
            String::from_utf8(bytes).context("remote response is not valid UTF-8")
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::net::TcpListener;

    #[test]
    fn chunked_response_without_content_length_rejects_over_limit() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = [0u8; 512];
            let _ = std::io::Read::read(&mut stream, &mut buf);
            let _ = stream.write_all(
                b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n",
            );
            let chunk = vec![b'a'; 1024 * 1024];
            let header = format!("{:x}\r\n", chunk.len());
            for _ in 0..9 {
                if stream.write_all(header.as_bytes()).is_err()
                    || stream.write_all(&chunk).is_err()
                    || stream.write_all(b"\r\n").is_err()
                {
                    return;
                }
            }
            let _ = stream.write_all(b"0\r\n\r\n");
        });

        let url = format!("http://127.0.0.1:{}/marketplace.json", addr.port());
        let err = fetch_marketplace_json(&url, &CancellationToken::new()).unwrap_err();
        assert!(err.to_string().contains("exceeds"), "{err:#}");
        let _ = handle.join();
    }
}
