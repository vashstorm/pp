//! One connection-local Responses chain per agent. Never persist response IDs.
use crate::retry::ModelFailure;
use crate::streaming::ResponseEvent;
use crate::transport::{Fingerprint, Layout, fingerprint};
use anyhow::{Result, anyhow, bail};
use async_openai::{
    config::{Config as _, OpenAIConfig},
    types::responses::{InputItem, ResponseStreamEvent},
};
use futures_util::{SinkExt, StreamExt};
use pp_core::events::RequestRetryReason;
use serde_json::Value;
use std::time::Duration;
use tokio::{net::TcpStream, time::timeout};
use tokio_tungstenite::{
    MaybeTlsStream, WebSocketStream, connect_async,
    tungstenite::{Error, Message, client::IntoClientRequest},
};

struct Anchor {
    properties: Fingerprint,
    items: Vec<Fingerprint>,
    cutoff: usize,
    id: String,
}

#[derive(Default)]
pub(super) struct Session {
    socket: Option<WebSocketStream<MaybeTlsStream<TcpStream>>>,
    anchor: Option<Anchor>,
    disabled: bool,
}

impl Session {
    pub fn reset(&mut self, reason: &'static str) {
        if self.socket.take().is_some() || self.anchor.is_some() {
            tracing::info!(event = "transport_reset", reset_reason = reason);
        }
        self.anchor = None;
    }

    pub fn enabled(&self) -> bool {
        !self.disabled
    }

    pub fn start(&self, layout: &Layout<'_>) -> Result<usize> {
        let Some(anchor) = self.anchor.as_ref() else {
            return Ok(0);
        };
        if self.socket.is_some()
            && !anchor.id.is_empty()
            && anchor.cutoff == *layout.omitted_through
            && layout.fingerprints.starts_with(&anchor.items)
            && anchor.properties == fingerprint(&layout.properties)?
        {
            return Ok(anchor.items.len());
        }
        tracing::info!(event = "transport_reset", reset_reason = "prefix_changed");
        Ok(0)
    }

    pub fn envelope(&self, body: &mut Value, start: usize) {
        let map = body.as_object_mut().expect("Responses request");
        map.remove("stream");
        map.remove("background");
        map.remove("previous_response_id");
        map.insert("type".into(), "response.create".into());
        map.insert("store".into(), false.into());
        if start != 0
            && let Some(anchor) = &self.anchor
        {
            map.insert("previous_response_id".into(), anchor.id.clone().into());
        }
    }

    pub fn attempt<'a>(
        &'a mut self,
        layout: &Layout<'_>,
        config: &'a OpenAIConfig,
        idle: Duration,
    ) -> Result<Attempt<'a>> {
        self.anchor = Some(Anchor {
            properties: fingerprint(&layout.properties)?,
            items: layout.fingerprints.to_vec(),
            cutoff: *layout.omitted_through,
            id: String::new(),
        });
        Ok(Attempt {
            session: self,
            config,
            idle,
        })
    }
}

pub(super) struct Attempt<'a> {
    session: &'a mut Session,
    config: &'a OpenAIConfig,
    idle: Duration,
}

fn failure(
    message: &'static str,
    status: Option<u16>,
    resync: bool,
    overflow: bool,
) -> anyhow::Error {
    ModelFailure {
        message: message.into(),
        retry_reason: Some(match status {
            Some(429) => RequestRetryReason::RateLimited,
            Some(code) => RequestRetryReason::HttpStatus(code),
            None => RequestRetryReason::Connection,
        }),
        retry_after: None,
        context_overflow: overflow,
        resync,
    }
    .into()
}

impl Attempt<'_> {
    pub async fn send(&mut self, body: &impl serde::Serialize) -> Result<()> {
        if self.session.socket.is_none() {
            let url = self.config.url("/responses");
            let endpoint = url
                .strip_prefix("https://")
                .map(|s| format!("wss://{s}"))
                .or_else(|| url.strip_prefix("http://").map(|s| format!("ws://{s}")))
                .ok_or_else(|| anyhow!("invalid Responses endpoint"))?;
            let mut req = endpoint
                .into_client_request()
                .map_err(|_| anyhow!("invalid WebSocket endpoint"))?;
            req.headers_mut().extend(self.config.headers());
            req.headers_mut().insert(
                "openai-beta",
                reqwest::header::HeaderValue::from_static("responses_websockets=2026-02-06"),
            );
            match timeout(self.idle, connect_async(req)).await {
                Ok(Ok((socket, _))) => self.session.socket = Some(socket),
                Ok(Err(Error::Http(response))) => {
                    let status = response.status().as_u16();
                    let unsupported = matches!(status, 200 | 400 | 404 | 405 | 426 | 501);
                    if unsupported {
                        self.session.disabled = true;
                    }
                    return Err(failure(
                        "Responses WebSocket handshake rejected",
                        Some(status),
                        unsupported,
                        false,
                    ));
                }
                _ => {
                    return Err(failure(
                        "Responses WebSocket connection failed",
                        None,
                        false,
                        false,
                    ));
                }
            }
        }
        let socket = self.session.socket.as_mut().expect("connected socket");
        let frame = Message::Text(serde_json::to_string(body)?.into());
        if !matches!(timeout(self.idle, socket.send(frame)).await, Ok(Ok(()))) {
            return Err(failure(
                "Responses WebSocket send failed",
                None,
                true,
                false,
            ));
        }
        Ok(())
    }

    pub async fn next(&mut self) -> Result<ResponseEvent> {
        let socket = self.session.socket.as_mut().expect("connected socket");
        let frame = timeout(self.idle, async {
            loop {
                match socket.next().await {
                    Some(Ok(Message::Text(text))) => return Ok(text),
                    Some(Ok(Message::Ping(_) | Message::Pong(_))) => continue,
                    _ => {
                        return Err(failure(
                            "Responses WebSocket stream interrupted",
                            None,
                            true,
                            false,
                        ));
                    }
                }
            }
        })
        .await
        .map_err(|_| failure("Responses WebSocket timed out", None, false, false))??;
        #[derive(serde::Deserialize)]
        struct Kind<'a> {
            #[serde(rename = "type")]
            kind: &'a str,
        }
        if serde_json::from_str::<Kind<'_>>(&frame).is_ok_and(|k| k.kind == "error") {
            let body: Value = serde_json::from_str(&frame)?;
            let code = body["error"]["code"]
                .as_str()
                .or_else(|| body["code"].as_str());
            let status = body["status"].as_u64().and_then(|s| u16::try_from(s).ok());
            let missing = matches!(
                code,
                Some("previous_response_not_found" | "websocket_connection_limit_reached")
            );
            let overflow = crate::retry::text_indicates_context_overflow(&frame);
            return Err(failure(
                "Responses WebSocket request rejected",
                status,
                missing,
                overflow,
            ));
        }
        let event: ResponseEvent = serde_json::from_str(&frame)
            .map_err(|_| anyhow!("invalid Responses WebSocket event"))?;
        if let ResponseStreamEvent::ResponseCompleted(done) = &event.0 {
            let Some(anchor) = self.session.anchor.as_mut() else {
                bail!("missing Responses baseline")
            };
            anchor.id.clone_from(&done.response.id);
            // Fingerprint the server output before any local hook or tool repair.
            for item in &done.response.output {
                anchor
                    .items
                    .push(fingerprint(&InputItem::from(item.clone()))?);
            }
        }
        Ok(event)
    }
}
