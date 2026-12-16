use super::{Provider, Store, read_yaml, save_yaml};
use crate::models::{ModelThinking, Protocol, ValidatedModel, ValidatedProvider};
use anyhow::{Result, ensure};
use pp_core::model::ThinkLevel;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, path::Path};

#[derive(Default, Serialize, Deserialize)]
pub struct Catalog {
    pub providers: BTreeMap<String, Entry>,
}

#[derive(Serialize, Deserialize)]
pub struct Entry {
    pub auth: Provider,
    pub generation: String,
    pub protocol: Protocol,
    pub models: BTreeMap<String, Model>,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Model {
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protocol: Option<Protocol>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub efforts: Option<Vec<ThinkLevel>>,
}

impl Catalog {
    pub fn load(path: &Path) -> Result<Self> {
        let mut catalog: Self = read_yaml(path, "subscription models")?.unwrap_or_default();
        for (id, entry) in &mut catalog.providers {
            ensure!(
                id == entry.auth.id() && !entry.generation.is_empty(),
                "invalid subscription model source"
            );
            // Older Go caches recorded the native protocol at both levels.
            if entry.auth == Provider::OpencodeGo {
                entry.protocol = entry.auth.protocol();
            }
            ensure!(
                entry.protocol == entry.auth.protocol(),
                "invalid subscription model protocol"
            );
            ensure!(!entry.models.is_empty(), "subscription model list is empty");
            for (id, model) in &mut entry.models {
                if entry.auth == Provider::OpencodeGo {
                    model.protocol = Some(entry.protocol);
                }
                ensure!(
                    matches!(
                        entry.auth,
                        Provider::GithubCopilot | Provider::CommandCode | Provider::OpencodeZen
                    ) || model
                        .protocol
                        .is_none_or(|protocol| protocol == entry.protocol),
                    "invalid subscription model protocol"
                );
                ensure!(
                    !id.trim().is_empty()
                        && !id.chars().any(char::is_control)
                        && !model.model.trim().is_empty()
                        && !model.model.chars().any(char::is_control)
                        && model.context_window.is_none_or(|size| size > 0)
                        && model
                            .efforts
                            .as_ref()
                            .is_none_or(|levels| !levels.is_empty()),
                    "invalid subscription model configuration"
                );
            }
        }
        Ok(catalog)
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        save_yaml(path, self)
    }

    pub(crate) fn validated(self, store: &Store) -> Vec<ValidatedProvider> {
        self.providers
            .into_iter()
            .flat_map(|(id, entry)| {
                let Some(credential) = store.credentials.get(&entry.auth) else {
                    return Vec::new();
                };
                if entry.generation != credential.generation {
                    return Vec::new();
                }
                // Reuse the same-provider group so model selection and request routing share one protocol resolution.
                let mut providers: Vec<ValidatedProvider> = Vec::new();
                for (model_id, model) in entry.models {
                    let protocol = model.protocol.unwrap_or(entry.protocol);
                    let index = match providers.iter().position(|item| item.protocol == protocol) {
                        Some(index) => index,
                        None => {
                            providers.push(ValidatedProvider {
                                id: id.clone(),
                                protocol,
                                api_key: String::new(),
                                auth: Some(entry.auth),
                                base_url: None,
                                models: Vec::new(),
                            });
                            providers.len() - 1
                        }
                    };
                    providers[index].models.push(ValidatedModel {
                        id: model_id,
                        model: model.model,
                        cost: None,
                        context_window: model.context_window,
                        prompt_cache_key: true,
                        prompt_cache_retention: None,
                        thinking: if matches!(
                            entry.auth,
                            Provider::KimiCode | Provider::Glm | Provider::Zai
                        ) {
                            ModelThinking::without_reasoning()
                        } else if let Some(efforts) = model.efforts {
                            ModelThinking::from_levels(efforts).unwrap_or_default()
                        } else {
                            ModelThinking::default()
                        },
                    });
                }
                providers
            })
            .collect()
    }
}
