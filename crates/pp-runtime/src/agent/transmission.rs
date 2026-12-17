//! Session-local transport state. Cutoffs count complete exchanges, not moving message indices.
use super::{
    Session,
    context::{completion_boundaries, response_boundaries},
    tool_images,
};
use anyhow::Result;
use async_openai::types::{chat as c, responses as r};
use pp_config::models::ProviderTransport;
use pp_llm::transport::{Fingerprint, ImageGroup, Layout, fingerprint};
use std::collections::BTreeMap;

const OMITTED: &str = "[Image omitted; re-read if needed]";

#[derive(Default)]
pub(super) struct Transmission {
    cutoffs: BTreeMap<String, usize>,
    fingerprints: Vec<Fingerprint>,
}

impl Transmission {
    pub fn invalidate_input(&mut self) {
        self.fingerprints.clear();
    }

    pub fn reduced(&self, model: &str) -> bool {
        self.cutoffs.get(model).is_some_and(|n| *n > 0)
    }

    pub fn recover(&mut self, model: &str, session: &mut Session) -> Result<bool> {
        let Some(layout) = self.prepare(session, model, ProviderTransport::default(), true)? else {
            return Ok(false);
        };
        let Some(end) = layout
            .images
            .iter()
            .rev()
            .find(|g| g.exchange <= layout.removable)
        else {
            return Ok(false);
        };
        if end.exchange <= *layout.omitted_through {
            return Ok(false);
        }
        *layout.omitted_through = end.exchange;
        Ok(true)
    }

    pub fn prepare<'a>(
        &'a mut self,
        session: &mut Session,
        model: &str,
        settings: ProviderTransport,
        force: bool,
    ) -> Result<Option<Layout<'a>>> {
        let websocket = settings.websocket && matches!(session, Session::Response(_));
        if !force && !websocket && settings.max_request_bytes.is_none() && !self.reduced(model) {
            return Ok(None);
        }
        let mut images = Vec::new();
        let (properties, boundaries) = match session {
            Session::Completion(request) => {
                let boundaries = completion_boundaries(&request.messages).unwrap_or_default();
                let messages = std::mem::take(&mut request.messages);
                let properties = serde_json::to_value(&**request);
                request.messages = messages;
                for (index, message) in request.messages.iter_mut().enumerate() {
                    let attachment = tool_images::chat_id(message).is_some();
                    let Some(parts) = chat_parts(message) else {
                        continue;
                    };
                    let mut saved = Vec::new();
                    let mut bytes = 0;
                    for (i, part) in parts.iter_mut().enumerate() {
                        if let c::ChatCompletionRequestUserMessageContentPart::ImageUrl(image) =
                            part
                        {
                            bytes += image.image_url.url.len();
                            let stub = c::ChatCompletionRequestUserMessageContentPart::Text(
                                c::ChatCompletionRequestMessageContentPartText {
                                    text: OMITTED.into(),
                                    prompt_cache_breakpoint: None,
                                },
                            );
                            saved.push((i, std::mem::replace(part, stub)));
                        }
                    }
                    let count = saved.len();
                    if count == 0 {
                        continue;
                    }
                    let replacement = (!attachment)
                        .then(|| serde_json::to_value(&*message))
                        .transpose();
                    let parts = chat_parts(message).expect("same message");
                    for (i, part) in saved {
                        parts[i] = part;
                    }
                    images.push(ImageGroup {
                        index,
                        exchange: exchange(&boundaries, index),
                        count,
                        bytes,
                        replacement: replacement?,
                    });
                }
                (properties?, boundaries)
            }
            Session::Response(request) => {
                let input = std::mem::replace(&mut request.input, r::InputParam::Items(Vec::new()));
                let properties = serde_json::to_value(&**request);
                request.input = input;
                let r::InputParam::Items(items) = &mut request.input else {
                    return Ok(None);
                };
                let boundaries = response_boundaries(items).unwrap_or_default();
                if websocket {
                    self.fingerprints.truncate(items.len());
                    for item in &items[self.fingerprints.len()..] {
                        self.fingerprints.push(fingerprint(item)?);
                    }
                }
                for (index, item) in items.iter_mut().enumerate() {
                    let Some(parts) = response_parts(item) else {
                        continue;
                    };
                    let mut saved = Vec::new();
                    let mut bytes = 0;
                    for (i, part) in parts.iter_mut().enumerate() {
                        if let r::InputContent::InputImage(image) = part {
                            bytes += image.image_url.as_deref().map_or(0, str::len);
                            let stub = r::InputContent::InputText(r::InputTextContent {
                                text: OMITTED.into(),
                                prompt_cache_breakpoint: None,
                            });
                            saved.push((i, std::mem::replace(part, stub)));
                        }
                    }
                    let count = saved.len();
                    if count == 0 {
                        continue;
                    }
                    let replacement = serde_json::to_value(&*item);
                    let parts = response_parts(item).expect("same item");
                    for (i, part) in saved {
                        parts[i] = part;
                    }
                    images.push(ImageGroup {
                        index,
                        exchange: exchange(&boundaries, index),
                        count,
                        bytes,
                        replacement: Some(replacement?),
                    });
                }
                (properties?, boundaries)
            }
        };
        let removable = boundaries
            .len()
            .saturating_sub(super::prune::IMAGE_KEEP_EXCHANGES);
        let omitted_through = self.cutoffs.entry(model.into()).or_default();
        *omitted_through = (*omitted_through).min(removable);
        Ok(Some(Layout {
            properties,
            images,
            removable,
            omitted_through,
            fingerprints: &self.fingerprints,
        }))
    }
}

fn exchange(boundaries: &[usize], index: usize) -> usize {
    boundaries.partition_point(|&end| end <= index) + 1
}

fn chat_parts(
    message: &mut c::ChatCompletionRequestMessage,
) -> Option<&mut [c::ChatCompletionRequestUserMessageContentPart]> {
    if let c::ChatCompletionRequestMessage::User(user) = message
        && let c::ChatCompletionRequestUserMessageContent::Array(parts) = &mut user.content
    {
        Some(parts)
    } else {
        None
    }
}

fn response_parts(item: &mut r::InputItem) -> Option<&mut [r::InputContent]> {
    match item {
        r::InputItem::EasyMessage(msg) => match &mut msg.content {
            r::EasyInputContent::ContentList(parts) => Some(parts),
            _ => None,
        },
        r::InputItem::Item(r::Item::Message(r::MessageItem::Input(msg))) => Some(&mut msg.content),
        r::InputItem::Item(r::Item::FunctionCallOutput(output)) => match &mut output.output {
            r::FunctionCallOutput::Content(parts) => Some(parts),
            _ => None,
        },
        _ => None,
    }
}
