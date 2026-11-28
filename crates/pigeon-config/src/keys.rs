//! API keys: environment variables first, then the OS keychain.

use anyhow::{Result, anyhow};
use pigeon_providers::presets;

const SERVICE: &str = "pigeon";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum KeySource {
    Env(String),
    Keychain,
}

impl std::fmt::Display for KeySource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            KeySource::Env(v) => write!(f, "env {v}"),
            KeySource::Keychain => write!(f, "keychain"),
        }
    }
}

/// Environment variables checked for a provider's key.
pub fn env_vars(provider: &str, custom: Option<&str>) -> Vec<String> {
    let mut v: Vec<String> = custom.map(|s| vec![s.to_string()]).unwrap_or_default();
    if let Some(p) = presets::preset(provider) {
        v.extend(p.key_env.iter().map(|s| s.to_string()));
    }
    v
}

/// Does this provider need a key at all?
pub fn needs_key(provider: &str) -> bool {
    presets::preset(provider)
        .map(|p| !p.key_env.is_empty())
        .unwrap_or(true)
}

pub fn find(provider: &str, custom_env: Option<&str>) -> Option<(String, KeySource)> {
    for var in env_vars(provider, custom_env) {
        if let Ok(k) = std::env::var(&var)
            && !k.trim().is_empty()
        {
            return Some((k.trim().to_string(), KeySource::Env(var)));
        }
    }
    if std::env::var_os("PIGEON_NO_KEYCHAIN").is_some() {
        return None;
    }
    keychain_get(provider).map(|k| (k, KeySource::Keychain))
}

pub fn keychain_get(provider: &str) -> Option<String> {
    let e = keyring::Entry::new(SERVICE, provider).ok()?;
    match e.get_password() {
        Ok(k) if !k.is_empty() => Some(k),
        Ok(_) => None,
        Err(err) => {
            tracing::debug!("keychain lookup for {provider}: {err}");
            None
        }
    }
}

pub fn keychain_set(provider: &str, key: &str) -> Result<()> {
    keyring::Entry::new(SERVICE, provider)
        .and_then(|e| e.set_password(key))
        .map_err(|e| anyhow!("could not save the key in the OS keychain: {e}"))
}

pub fn keychain_delete(provider: &str) -> Result<bool> {
    let e = keyring::Entry::new(SERVICE, provider).map_err(|e| anyhow!("{e}"))?;
    match e.delete_credential() {
        Ok(()) => Ok(true),
        Err(keyring::Error::NoEntry) => Ok(false),
        Err(e) => Err(anyhow!("could not remove the key: {e}")),
    }
}
