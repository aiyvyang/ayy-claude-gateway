use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DashboardSnapshot {
    pub gateway_online: bool,
    pub active_upstreams: usize,
    pub model_count: usize,
    pub request_count_today: u64,
    pub error_count_today: u64,
    pub input_tokens_today: u64,
    pub output_tokens_today: u64,
    pub average_latency_ms: u64,
    pub models: Vec<ModelSummary>,
    pub keys: Vec<KeySummary>,
    pub requests: Vec<RequestSummary>,
    pub usage: UsageSummary,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ModelSummary {
    pub id: String,
    pub upstream: String,
    pub protocol: String,
    pub enabled: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct KeySummary {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    pub models: usize,
    pub requests: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RequestSummary {
    pub id: String,
    pub time: String,
    pub protocol: String,
    pub key: String,
    pub model: String,
    pub upstream: String,
    pub status: u16,
    pub latency_ms: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub stream: bool,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UsageSummary {
    pub today_tokens: u64,
    pub week_tokens: u64,
    pub month_tokens: u64,
    pub today_cost: f64,
    pub week_cost: f64,
    pub month_cost: f64,
}
