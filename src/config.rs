use std::{
    collections::BTreeMap,
    env, fs,
    net::IpAddr,
    path::{Path, PathBuf},
    str::FromStr,
};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub server: ServerConfig,
    pub upstream: UpstreamConfig,
    #[serde(default)]
    pub upstreams: Vec<UpstreamConfig>,
    #[serde(default)]
    pub credentials: CredentialsConfig,
    pub runtime: RuntimeConfig,
    pub models: BTreeMap<String, String>,
    #[serde(default)]
    pub routes: BTreeMap<String, RouteConfig>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct CredentialsConfig {
    pub gateway_api_key: String,
    pub upstream_api_key: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ServerConfig {
    pub bind: String,
    pub port: u16,
    pub require_client_key: bool,
    pub allow_loopback_any_key: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct UpstreamConfig {
    #[serde(default = "default_upstream_id")]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default = "default_upstream_protocol")]
    pub protocol: String,
    pub base_url: String,
    pub default_model: String,
    #[serde(default)]
    pub models: Vec<String>,
    #[serde(default = "default_true")]
    pub enabled: bool,
    pub timeout_seconds: u64,
    pub verify_tls: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RouteConfig {
    pub upstream: String,
    pub model: String,
}

fn default_upstream_id() -> String {
    "default".into()
}
fn default_upstream_protocol() -> String {
    "openai_chat".into()
}
fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct RuntimeConfig {
    pub light_mode: bool,
    pub auto_start: bool,
    pub close_behavior: CloseBehavior,
    pub log_level: String,
    pub server_side_auto_mode_checks: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CloseBehavior {
    #[default]
    Tray,
    Exit,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            bind: "127.0.0.1".into(),
            port: 8000,
            require_client_key: true,
            allow_loopback_any_key: true,
        }
    }
}

impl Default for UpstreamConfig {
    fn default() -> Self {
        Self {
            id: "default".into(),
            name: "Default upstream".into(),
            protocol: "openai_chat".into(),
            base_url: "http://127.0.0.1:59999/v1".into(),
            default_model: "gpt-4o-mini".into(),
            models: Vec::new(),
            enabled: true,
            timeout_seconds: 180,
            verify_tls: true,
        }
    }
}

impl Default for RuntimeConfig {
    fn default() -> Self {
        Self {
            light_mode: true,
            auto_start: true,
            close_behavior: CloseBehavior::Tray,
            log_level: "warn".into(),
            server_side_auto_mode_checks: false,
        }
    }
}

impl Config {
    pub fn data_root() -> Result<PathBuf> {
        if let Some(root) = env::var_os("AYY_CLAUDE_GATEWAY_HOME") {
            return Ok(PathBuf::from(root));
        }
        let home = env::var_os("USERPROFILE")
            .or_else(|| env::var_os("HOME"))
            .map(PathBuf::from)
            .context("无法确定用户目录")?;
        Ok(home.join(".ayy-cg"))
    }

    pub fn path() -> Result<PathBuf> {
        Ok(Self::data_root()?.join("config.toml"))
    }

    pub fn database_path() -> Result<PathBuf> {
        Ok(Self::data_root()?.join("gateway.db"))
    }

    pub fn logs_dir() -> Result<PathBuf> {
        Ok(Self::data_root()?.join("logs"))
    }

    pub fn load(path: &Path) -> Result<Self> {
        if !path.exists() {
            return Ok(Self::default());
        }
        let raw = fs::read_to_string(path)
            .with_context(|| format!("读取配置失败: {}", path.display()))?;
        let config =
            toml::from_str(&raw).with_context(|| format!("解析 TOML 失败: {}", path.display()))?;
        Ok(config)
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .with_context(|| format!("创建配置目录失败: {}", parent.display()))?;
        }
        let raw = toml::to_string_pretty(self).context("序列化配置失败")?;
        let tmp = path.with_extension("toml.tmp");
        fs::write(&tmp, raw).with_context(|| format!("写入临时配置失败: {}", tmp.display()))?;
        fs::rename(&tmp, path).with_context(|| format!("替换配置失败: {}", path.display()))?;
        Ok(())
    }

    pub fn configured_upstreams(&self) -> Vec<UpstreamConfig> {
        let mut all = Vec::with_capacity(self.upstreams.len() + 1);
        all.push(self.upstream.clone());
        for upstream in &self.upstreams {
            if let Some(existing) = all.iter_mut().find(|item| item.id == upstream.id) {
                *existing = upstream.clone();
            } else {
                all.push(upstream.clone());
            }
        }
        all
    }

    pub fn select_upstream(&self, requested_model: &str) -> (UpstreamConfig, String) {
        if let Some(route) = self.routes.get(requested_model)
            && let Some(upstream) = self
                .configured_upstreams()
                .into_iter()
                .find(|item| item.id == route.upstream && item.enabled)
        {
            return (upstream, route.model.clone());
        }
        let upstream = self
            .configured_upstreams()
            .into_iter()
            .find(|item| {
                item.enabled
                    && (item.models.is_empty()
                        || item.models.iter().any(|model| model == requested_model))
            })
            .unwrap_or_else(|| self.upstream.clone());
        let resolved = self
            .models
            .get(requested_model)
            .cloned()
            .unwrap_or_else(|| {
                if requested_model.is_empty() || requested_model.starts_with("claude-") {
                    upstream.default_model.clone()
                } else {
                    requested_model.to_owned()
                }
            });
        (upstream, resolved)
    }

    pub fn validate(&self) -> Result<()> {
        IpAddr::from_str(&self.server.bind)
            .with_context(|| format!("无效监听地址: {}", self.server.bind))?;
        if self.server.port == 0 {
            anyhow::bail!("监听端口不能为 0")
        }
        if self.upstream.base_url.trim().is_empty() {
            anyhow::bail!("上游 base_url 不能为空")
        }
        if self.upstream.default_model.trim().is_empty() {
            anyhow::bail!("上游 default_model 不能为空")
        }
        Ok(())
    }
}

#[derive(Debug, Clone)]
pub struct RuntimeSecrets {
    pub client_api_key: String,
    pub upstream_api_key: String,
}

impl RuntimeSecrets {
    pub fn load(config: &Config) -> Self {
        let client_api_key = env::var("AYY_CLAUDE_GATEWAY_API_KEY")
            .ok()
            .filter(|value| !value.trim().is_empty())
            .or_else(|| {
                (!config.credentials.gateway_api_key.trim().is_empty())
                    .then(|| config.credentials.gateway_api_key.clone())
            })
            .unwrap_or_else(|| format!("local_{}", uuid::Uuid::new_v4().simple()));
        let upstream_api_key = env::var("AYY_CLAUDE_GATEWAY_UPSTREAM_API_KEY")
            .ok()
            .filter(|value| !value.trim().is_empty())
            .or_else(|| {
                env::var("OPENAI_API_KEY")
                    .ok()
                    .filter(|value| !value.trim().is_empty())
            })
            .or_else(|| {
                (!config.credentials.upstream_api_key.trim().is_empty())
                    .then(|| config.credentials.upstream_api_key.clone())
            })
            .unwrap_or_default();
        Self {
            client_api_key,
            upstream_api_key,
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saves_and_loads_config() {
        let directory = tempfile::tempdir().expect("tempdir");
        let path = directory.path().join("config.toml");
        let mut config = Config::default();
        config.server.port = 8123;
        config.credentials.gateway_api_key = "test-key".into();
        config.save(&path).expect("save");
        let loaded = Config::load(&path).expect("load");
        assert_eq!(loaded.server.port, 8123);
        assert_eq!(loaded.credentials.gateway_api_key, "test-key");
    }

    #[test]
    fn rejects_invalid_port() {
        let mut config = Config::default();
        config.server.port = 0;
        assert!(config.validate().is_err());
    }
}
