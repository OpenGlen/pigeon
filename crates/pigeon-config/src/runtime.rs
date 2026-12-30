//! Shared by the CLI and the TUI: turns model names into live providers and
//! gathers what the model picker shows.

use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Result, bail};
use async_trait::async_trait;
use pigeon_core::testing::{RecordingProvider, ReplayProvider};
use pigeon_core::{EventStream, Provider, ProviderRequest};
use pigeon_providers::{Capture, models::ModelInfo};

use crate::{Config, Dirs, ModelChoice, keys, provider_names, provider_spec, resolve_model};

pub struct Runtime {
    pub cfg: Config,
    pub dirs: Dirs,
    pub http: pigeon_providers::reqwest::Client,
    pub capture: std::sync::Mutex<Option<Arc<Capture>>>,
    /// Save every model response here (debugging, test fixtures).
    pub record: Option<PathBuf>,
    /// Play responses from a recording instead of calling a model.
    pub replay: Option<PathBuf>,
}

impl Runtime {
    pub fn new(cfg: Config, dirs: Dirs) -> Self {
        Self {
            cfg,
            dirs,
            http: pigeon_providers::http_client(),
            capture: std::sync::Mutex::new(None),
            record: None,
            replay: None,
        }
    }

    /// The context window of `model_name` (`provider:model`).
    pub async fn context_window(&self, model_name: &str) -> u64 {
        match resolve_model(&self.cfg, model_name) {
            Ok(choice) => crate::model_context_window(&self.cfg, &choice, &self.http).await,
            Err(_) => crate::DEFAULT_WINDOW,
        }
    }

    /// Whether `model_name` (`provider:model`) reads images.
    pub async fn vision(&self, model_name: &str) -> bool {
        match resolve_model(&self.cfg, model_name) {
            Ok(choice) => crate::model_vision(&self.cfg, &choice, &self.http).await,
            Err(_) => false,
        }
    }

    pub fn provider(&self, model_name: &str) -> Result<(Arc<dyn Provider>, ModelChoice)> {
        let choice = resolve_model(&self.cfg, model_name)?;
        if let Some(path) = &self.replay {
            let p: Arc<dyn Provider> = Arc::new(ReplayProvider::load(path, &choice.spec.name)?);
            return Ok((p, choice));
        }
        if keys::needs_key(&choice.spec.name)
            && choice.spec.api_key.is_none()
            && pigeon_providers::presets::preset(&choice.spec.name).is_some()
        {
            bail!(
                "no API key for {}. Run `pigeon login {}` or set {}.",
                choice.spec.name,
                choice.spec.name,
                keys::env_vars(&choice.spec.name, None).join(" or ")
            );
        }
        let cap = self.capture.lock().unwrap().clone();
        let mut p = pigeon_providers::build(choice.spec.clone(), self.http.clone(), cap)?;
        if let Some(path) = &self.record {
            p = Arc::new(RecordingProvider::new(p, path.clone()));
        }
        Ok((p, choice))
    }

    /// Every provider with its key status and models (queried in parallel).
    pub async fn catalog(&self) -> Vec<ProviderEntry> {
        let names = provider_names(&self.cfg);
        let futs = names.into_iter().map(|name| async move {
            let label = pigeon_providers::presets::preset(&name)
                .map(|p| p.label.to_string())
                .unwrap_or_else(|| name.clone());
            let custom_env = self
                .cfg
                .providers
                .get(&name)
                .and_then(|p| p.key_env.clone());
            let key = keys::find(&name, custom_env.as_deref()).map(|(_, s)| s.to_string());
            let needs_key =
                keys::needs_key(&name) && pigeon_providers::presets::preset(&name).is_some();
            let spec = match provider_spec(&self.cfg, &name) {
                Ok(s) => s,
                Err(e) => {
                    return ProviderEntry {
                        name,
                        label,
                        key,
                        needs_key,
                        base_url: String::new(),
                        models: Err(e.to_string()),
                    };
                }
            };
            let base_url = spec.base_url.clone();
            let models = if needs_key && key.is_none() {
                Err(format!("no key · pigeon login {name}"))
            } else {
                match tokio::time::timeout(
                    std::time::Duration::from_secs(8),
                    pigeon_providers::models::list_models(&spec, &self.http),
                )
                .await
                {
                    Ok(Ok(m)) => Ok(m),
                    Ok(Err(e)) => Err(short(&e.to_string())),
                    Err(_) => Err("timed out".into()),
                }
            };
            ProviderEntry {
                name,
                label,
                key,
                needs_key,
                base_url,
                models,
            }
        });
        futures::future::join_all(futs).await
    }
}

fn short(s: &str) -> String {
    let s = s.lines().next().unwrap_or(s);
    if s.chars().count() > 80 {
        format!("{}…", s.chars().take(80).collect::<String>())
    } else {
        s.to_string()
    }
}

#[derive(Clone, Debug)]
pub struct ProviderEntry {
    pub name: String,
    pub label: String,
    /// Where the key came from, if found.
    pub key: Option<String>,
    pub needs_key: bool,
    pub base_url: String,
    pub models: Result<Vec<ModelInfo>, String>,
}

/// Placeholder used until the user picks a model.
pub struct NoProvider;

#[async_trait]
impl Provider for NoProvider {
    fn name(&self) -> &str {
        "none"
    }
    async fn stream(&self, _req: ProviderRequest) -> Result<EventStream> {
        bail!(
            "No model is selected. Press Ctrl+P (or type /model) to pick one, or start with --model provider:model."
        )
    }
}
