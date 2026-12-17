//! Per-turn wire projection. Only the runtime chooses safe exchange boundaries.
use anyhow::Result;
use async_openai::types::{chat::ChatCompletionRequestMessage, responses::InputItem};
use pp_config::auth::{Provider, http};
use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};

pub type Fingerprint = [u8; 32];

pub fn fingerprint(value: &impl Serialize) -> Result<Fingerprint> {
    let mut digest = Sha256::new();
    serde_json::to_writer(&mut digest, value)?;
    Ok(digest.finalize().into())
}

pub struct ImageGroup {
    pub index: usize,
    pub exchange: usize,
    pub count: usize,
    pub bytes: usize,
    // Chat tool attachments are removed as a whole, other messages keep their text.
    pub replacement: Option<Value>,
}

pub struct Layout<'a> {
    pub properties: Value,
    pub images: Vec<ImageGroup>,
    pub removable: usize,
    pub omitted_through: &'a mut usize,
    pub fingerprints: &'a [Fingerprint],
}

pub(crate) enum Items<'a> {
    Chat(&'a [ChatCompletionRequestMessage]),
    Responses(&'a [InputItem]),
}

pub(crate) struct AgentInput<'a, 'b> {
    pub layout: &'a mut Layout<'b>,
    pub items: Items<'a>,
}

#[derive(Default)]
struct Counter(usize);

impl std::io::Write for Counter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0 += buf.len();
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

pub(super) fn size(value: &impl Serialize) -> Result<usize> {
    let mut counter = Counter::default();
    serde_json::to_writer(&mut counter, value)?;
    Ok(counter.0)
}

impl AgentInput<'_, '_> {
    pub fn body(&self, start: usize, provider: Option<Provider>, cutoff: usize) -> Result<Value> {
        let (field, len) = match self.items {
            Items::Chat(items) => ("messages", items.len()),
            Items::Responses(items) => ("input", items.len()),
        };
        let mut body = self.layout.properties.clone();
        let mut result = Vec::with_capacity(len - start);
        let mut images = self
            .layout
            .images
            .iter()
            .filter(|g| g.index >= start)
            .peekable();
        for i in start..len {
            if let Some(group) = images.next_if(|g| g.index == i)
                && group.exchange <= cutoff
            {
                result.extend(group.replacement.clone());
                continue;
            }
            result.push(match self.items {
                Items::Chat(items) => serde_json::to_value(&items[i])?,
                Items::Responses(items) => serde_json::to_value(&items[i])?,
            });
        }
        body[field] = Value::Array(result);
        if let Some(provider) = provider {
            http::adapt_wire_body(&mut body, provider)?;
        }
        Ok(body)
    }

    // Start with all eligible images omitted. Count their serialized cost directly
    // from borrowed native items, so discarded base64 never enters a second JSON tree.
    pub fn select_cutoff(&self, minimal: &Value, limit: usize) -> Result<usize> {
        let minimum = size(minimal)?;
        if minimum > limit {
            return Err(crate::retry::payload_limit(limit));
        }
        let old = *self.layout.omitted_through;
        let mut sizes = Vec::new();
        let mut total = minimum as i128;
        for group in &self.layout.images {
            if group.exchange <= old || group.exchange > self.layout.removable {
                continue;
            }
            let original = match self.items {
                Items::Chat(items) => size(&items[group.index])?,
                Items::Responses(items) => size(&items[group.index])?,
            };
            // Provider adaptations remove the same metadata from both versions.
            let extra = match &group.replacement {
                Some(stub) => original as i128 - size(stub)? as i128,
                None => (original + 1) as i128, // complete Chat attachment plus array separator
            };
            total += extra;
            sizes.push((group.exchange, extra));
        }
        if total <= limit as i128 {
            return Ok(old);
        }
        let target = limit - limit.div_ceil(5);
        let mut cutoff = old;
        for (exchange, extra) in sizes {
            if total <= target as i128 && exchange != cutoff {
                break;
            }
            total -= extra;
            cutoff = exchange;
        }
        Ok(cutoff)
    }

    pub fn report(&self, body: &Value, start: usize, websocket: bool, bytes: usize) {
        let field = match self.items {
            Items::Chat(_) => "messages",
            Items::Responses(_) => "input",
        };
        let cutoff = *self.layout.omitted_through;
        let mut omitted_images = 0;
        let mut image_bytes = 0;
        for group in &self.layout.images {
            if group.exchange <= cutoff {
                omitted_images += group.count;
            } else if group.index >= start {
                image_bytes += group.bytes;
            }
        }
        tracing::info!(
            event = "model_transport",
            transport = if websocket { "websocket" } else { "http" },
            incremental = start != 0,
            request_bytes = bytes,
            image_bytes,
            omitted_images,
            delta_items = body[field].as_array().map_or(0, Vec::len)
        );
    }
}
