use std::{
    collections::BTreeSet,
    path::Path,
    sync::{Arc, Mutex},
};

use anyhow::{Context, Result};
use rusqlite::{Connection, OptionalExtension, params};
use sha2::{Digest, Sha256};

#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct GatewayKeyRecord {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    pub models: Vec<String>,
    pub created_at: i64,
    pub last_used_at: Option<i64>,
}

#[derive(Debug, Clone)]
pub struct RequestRecord {
    pub id: String,
    pub created_at: i64,
    pub finished_at: i64,
    pub gateway_key_id: String,
    pub client_protocol: String,
    pub upstream_id: String,
    pub requested_model: String,
    pub resolved_model: String,
    pub status_code: u16,
    pub latency_ms: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    pub error_type: Option<String>,
    pub error_message: Option<String>,
    pub session_id: Option<String>,
    pub stream: bool,
}

#[derive(Debug, Clone, Default)]
pub struct UsageStats {
    pub requests: u64,
    pub errors: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub average_latency_ms: u64,
}

#[derive(Clone)]
pub struct Storage {
    connection: Arc<Mutex<Connection>>,
}

#[allow(dead_code)]
impl Storage {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let connection = Connection::open(path)
            .with_context(|| format!("打开数据库失败: {}", path.display()))?;
        let storage = Self {
            connection: Arc::new(Mutex::new(connection)),
        };
        storage.migrate()?;
        Ok(storage)
    }

    pub fn migrate(&self) -> Result<()> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| anyhow::anyhow!("数据库锁已损坏"))?;
        connection.execute_batch(r#"
            PRAGMA journal_mode = WAL;
            CREATE TABLE IF NOT EXISTS schema_migrations (version INTEGER PRIMARY KEY, applied_at INTEGER NOT NULL);
            CREATE TABLE IF NOT EXISTS gateway_keys (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                secret_hash TEXT NOT NULL UNIQUE,
                enabled INTEGER NOT NULL DEFAULT 1,
                models_allowlist TEXT NOT NULL DEFAULT '[]',
                created_at INTEGER NOT NULL,
                updated_at INTEGER NOT NULL,
                last_used_at INTEGER
            );
            CREATE TABLE IF NOT EXISTS upstreams (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                protocol TEXT NOT NULL,
                base_url TEXT NOT NULL,
                default_model TEXT NOT NULL,
                models TEXT NOT NULL DEFAULT '[]',
                verify_tls INTEGER NOT NULL DEFAULT 1,
                enabled INTEGER NOT NULL DEFAULT 1,
                created_at INTEGER NOT NULL,
                updated_at INTEGER NOT NULL
            );
            CREATE TABLE IF NOT EXISTS model_routes (
                model TEXT PRIMARY KEY,
                upstream_id TEXT NOT NULL,
                upstream_model TEXT NOT NULL,
                enabled INTEGER NOT NULL DEFAULT 1,
                updated_at INTEGER NOT NULL
            );
            CREATE TABLE IF NOT EXISTS request_logs (
                id TEXT PRIMARY KEY,
                created_at INTEGER NOT NULL,
                finished_at INTEGER NOT NULL,
                gateway_key_id TEXT NOT NULL,
                client_protocol TEXT NOT NULL,
                upstream_id TEXT NOT NULL,
                requested_model TEXT NOT NULL,
                resolved_model TEXT NOT NULL,
                status_code INTEGER NOT NULL,
                latency_ms INTEGER NOT NULL,
                input_tokens INTEGER NOT NULL DEFAULT 0,
                output_tokens INTEGER NOT NULL DEFAULT 0,
                cache_read_tokens INTEGER NOT NULL DEFAULT 0,
                cache_write_tokens INTEGER NOT NULL DEFAULT 0,
                error_type TEXT,
                error_message TEXT,
                session_id TEXT,
                stream INTEGER NOT NULL DEFAULT 0
            );
            CREATE INDEX IF NOT EXISTS idx_request_logs_created_at ON request_logs(created_at DESC);
            CREATE INDEX IF NOT EXISTS idx_request_logs_key ON request_logs(gateway_key_id, created_at DESC);
            CREATE INDEX IF NOT EXISTS idx_request_logs_model ON request_logs(requested_model, created_at DESC);
            CREATE TABLE IF NOT EXISTS usage_records (
                id TEXT PRIMARY KEY,
                created_at INTEGER NOT NULL,
                gateway_key_id TEXT NOT NULL,
                model TEXT NOT NULL,
                input_tokens INTEGER NOT NULL DEFAULT 0,
                output_tokens INTEGER NOT NULL DEFAULT 0,
                cache_read_tokens INTEGER NOT NULL DEFAULT 0,
                cache_write_tokens INTEGER NOT NULL DEFAULT 0,
                latency_ms INTEGER NOT NULL DEFAULT 0,
                status_code INTEGER NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_usage_created_at ON usage_records(created_at DESC);
        "#)?;
        Ok(())
    }

    pub fn upsert_key(
        &self,
        id: &str,
        name: &str,
        secret: &str,
        models: &[String],
        now: i64,
    ) -> Result<()> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| anyhow::anyhow!("数据库锁已损坏"))?;
        let allowlist = serde_json::to_string(models)?;
        connection.execute(
            r#"INSERT INTO gateway_keys(id,name,secret_hash,models_allowlist,created_at,updated_at)
            VALUES(?1,?2,?3,?4,?5,?5)
            ON CONFLICT(id) DO UPDATE SET name=excluded.name, secret_hash=excluded.secret_hash,
            models_allowlist=excluded.models_allowlist, updated_at=excluded.updated_at"#,
            params![id, name, hash_secret(secret), allowlist, now],
        )?;
        Ok(())
    }

    pub fn authenticate_key(&self, secret: &str, now: i64) -> Result<Option<GatewayKeyRecord>> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| anyhow::anyhow!("数据库锁已损坏"))?;
        let mut stmt = connection.prepare("SELECT id,name,enabled,models_allowlist,created_at,last_used_at FROM gateway_keys WHERE secret_hash=?1")?;
        let result = stmt
            .query_row(params![hash_secret(secret)], |row| {
                let models_json: String = row.get(3)?;
                Ok(GatewayKeyRecord {
                    id: row.get(0)?,
                    name: row.get(1)?,
                    enabled: row.get::<_, i64>(2)? != 0,
                    models: serde_json::from_str(&models_json).unwrap_or_default(),
                    created_at: row.get(4)?,
                    last_used_at: row.get(5)?,
                })
            })
            .optional()?;
        if let Some(record) = &result {
            connection.execute(
                "UPDATE gateway_keys SET last_used_at=?1 WHERE id=?2",
                params![now, record.id],
            )?;
        }
        Ok(result)
    }

    pub fn list_keys(&self) -> Result<Vec<GatewayKeyRecord>> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| anyhow::anyhow!("数据库锁已损坏"))?;
        let mut stmt = connection.prepare("SELECT id,name,enabled,models_allowlist,created_at,last_used_at FROM gateway_keys ORDER BY created_at DESC")?;
        let rows = stmt
            .query_map([], |row| {
                let models_json: String = row.get(3)?;
                Ok(GatewayKeyRecord {
                    id: row.get(0)?,
                    name: row.get(1)?,
                    enabled: row.get::<_, i64>(2)? != 0,
                    models: serde_json::from_str(&models_json).unwrap_or_default(),
                    created_at: row.get(4)?,
                    last_used_at: row.get(5)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    pub fn set_key_enabled(&self, id: &str, enabled: bool, now: i64) -> Result<()> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| anyhow::anyhow!("数据库锁已损坏"))?;
        connection.execute(
            "UPDATE gateway_keys SET enabled=?1,updated_at=?2 WHERE id=?3",
            params![enabled as i64, now, id],
        )?;
        Ok(())
    }

    pub fn delete_key(&self, id: &str) -> Result<()> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| anyhow::anyhow!("数据库锁已损坏"))?;
        connection.execute("DELETE FROM gateway_keys WHERE id=?1", params![id])?;
        Ok(())
    }

    pub fn record_request(&self, record: &RequestRecord) -> Result<()> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| anyhow::anyhow!("数据库锁已损坏"))?;
        connection.execute("INSERT INTO request_logs VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18)", params![record.id,record.created_at,record.finished_at,record.gateway_key_id,record.client_protocol,record.upstream_id,record.requested_model,record.resolved_model,record.status_code,record.latency_ms,record.input_tokens,record.output_tokens,record.cache_read_tokens,record.cache_write_tokens,record.error_type,record.error_message,record.session_id,record.stream as i64])?;
        connection.execute(
            "INSERT INTO usage_records VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
            params![
                record.id,
                record.created_at,
                record.gateway_key_id,
                record.requested_model,
                record.input_tokens,
                record.output_tokens,
                record.cache_read_tokens,
                record.cache_write_tokens,
                record.latency_ms,
                record.status_code
            ],
        )?;
        Ok(())
    }

    pub fn summary_since(&self, since: i64) -> Result<UsageStats> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| anyhow::anyhow!("数据库锁已损坏"))?;
        let mut stmt = connection.prepare("SELECT COUNT(*), SUM(CASE WHEN status_code >= 400 THEN 1 ELSE 0 END), COALESCE(SUM(input_tokens),0), COALESCE(SUM(output_tokens),0), COALESCE(AVG(latency_ms),0) FROM request_logs WHERE created_at >= ?1")?;
        let stats = stmt.query_row(params![since], |row| {
            Ok(UsageStats {
                requests: row.get::<_, i64>(0)? as u64,
                errors: row.get::<_, i64>(1)? as u64,
                input_tokens: row.get::<_, i64>(2)? as u64,
                output_tokens: row.get::<_, i64>(3)? as u64,
                average_latency_ms: row.get::<_, f64>(4)? as u64,
            })
        })?;
        Ok(stats)
    }

    pub fn recent_requests(&self, limit: u32) -> Result<Vec<RequestRecord>> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| anyhow::anyhow!("数据库锁已损坏"))?;
        let mut stmt = connection.prepare("SELECT id,created_at,finished_at,gateway_key_id,client_protocol,upstream_id,requested_model,resolved_model,status_code,latency_ms,input_tokens,output_tokens,cache_read_tokens,cache_write_tokens,error_type,error_message,session_id,stream FROM request_logs ORDER BY created_at DESC LIMIT ?1")?;
        let rows = stmt
            .query_map(params![limit], |row| {
                Ok(RequestRecord {
                    id: row.get(0)?,
                    created_at: row.get(1)?,
                    finished_at: row.get(2)?,
                    gateway_key_id: row.get(3)?,
                    client_protocol: row.get(4)?,
                    upstream_id: row.get(5)?,
                    requested_model: row.get(6)?,
                    resolved_model: row.get(7)?,
                    status_code: row.get(8)?,
                    latency_ms: row.get(9)?,
                    input_tokens: row.get(10)?,
                    output_tokens: row.get(11)?,
                    cache_read_tokens: row.get(12)?,
                    cache_write_tokens: row.get(13)?,
                    error_type: row.get(14)?,
                    error_message: row.get(15)?,
                    session_id: row.get(16)?,
                    stream: row.get::<_, i64>(17)? != 0,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }
}

fn hash_secret(secret: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(secret.as_bytes());
    format!("{:x}", hasher.finalize())
}

pub fn normalize_models(models: &[String]) -> Vec<String> {
    models
        .iter()
        .map(|item| item.trim().to_owned())
        .filter(|item| !item.is_empty())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn creates_keys_and_filters_model_usage() {
        let directory = tempfile::tempdir().expect("tempdir");
        let storage = Storage::open(&directory.path().join("gateway.db")).expect("storage");
        storage
            .upsert_key(
                "key-1",
                "Desktop",
                "secret",
                &["claude-sonnet-4-6".into()],
                1,
            )
            .expect("key");
        let key = storage
            .authenticate_key("secret", 2)
            .expect("auth")
            .expect("record");
        assert!(key.enabled);
        assert_eq!(key.models, vec!["claude-sonnet-4-6"]);
        assert!(
            storage
                .authenticate_key("wrong", 2)
                .expect("auth")
                .is_none()
        );
    }

    #[test]
    fn writes_and_reads_request_metadata() {
        let directory = tempfile::tempdir().expect("tempdir");
        let storage = Storage::open(&directory.path().join("gateway.db")).expect("storage");
        storage
            .record_request(&RequestRecord {
                id: "req-1".into(),
                created_at: 1,
                finished_at: 2,
                gateway_key_id: "key-1".into(),
                client_protocol: "anthropic_messages".into(),
                upstream_id: "upstream".into(),
                requested_model: "claude-sonnet-4-6".into(),
                resolved_model: "gpt-test".into(),
                status_code: 200,
                latency_ms: 12,
                input_tokens: 10,
                output_tokens: 5,
                cache_read_tokens: 0,
                cache_write_tokens: 0,
                error_type: None,
                error_message: None,
                session_id: Some("session".into()),
                stream: true,
            })
            .expect("record");
        let rows = storage.recent_requests(10).expect("recent");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].resolved_model, "gpt-test");
        assert!(rows[0].stream);
    }
}
