use std::env;

use anyhow::{Context, Result};
use keyring::Entry;
use uuid::Uuid;

const SERVICE: &str = "ayy-claude-gateway";

#[derive(Debug, Clone, Copy)]
pub struct SecretStore;

impl SecretStore {
    pub fn new() -> Self {
        Self
    }

    pub fn get(&self, name: &str) -> Result<Option<String>> {
        if let Some(value) = env::var_os(env_name(name)) {
            return Ok(Some(value.to_string_lossy().into_owned()));
        }
        let entry = Entry::new(SERVICE, name).with_context(|| format!("创建凭据项失败: {name}"))?;
        match entry.get_password() {
            Ok(value) => Ok(Some(value)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(error) => Err(error).with_context(|| format!("读取凭据失败: {name}")),
        }
    }

    pub fn set(&self, name: &str, value: &str) -> Result<()> {
        let entry = Entry::new(SERVICE, name).with_context(|| format!("创建凭据项失败: {name}"))?;
        entry
            .set_password(value)
            .with_context(|| format!("保存凭据失败: {name}"))?;
        Ok(())
    }

    pub fn get_or_create(&self, name: &str) -> Result<String> {
        if let Some(value) = self.get(name)? {
            return Ok(value);
        }
        let value = format!("local_{}", Uuid::new_v4().simple());
        self.set(name, &value)?;
        Ok(value)
    }
}

fn env_name(name: &str) -> String {
    format!("AYY_CLAUDE_GATEWAY_{}", name.to_ascii_uppercase())
}
