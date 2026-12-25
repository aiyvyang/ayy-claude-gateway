#![allow(dead_code)]

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpstreamProtocol {
    OpenaiChat,
    OpenaiResponses,
    AnthropicMessages,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClientProtocol {
    AnthropicMessages,
    OpenaiChat,
    OpenaiResponses,
}

#[derive(Debug, Clone)]
pub struct CanonicalRequest {
    pub client_protocol: ClientProtocol,
    pub model: String,
    pub messages: Value,
    pub tools: Option<Value>,
    pub stream: bool,
    pub max_tokens: Option<u64>,
    pub session_id: Option<String>,
}

pub fn openai_chat_to_canonical(body: &Value) -> anyhow::Result<CanonicalRequest> {
    let object = body
        .as_object()
        .ok_or_else(|| anyhow::anyhow!("OpenAI Chat body must be an object"))?;
    Ok(CanonicalRequest {
        client_protocol: ClientProtocol::OpenaiChat,
        model: object
            .get("model")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        messages: object.get("messages").cloned().unwrap_or_else(|| json!([])),
        tools: object.get("tools").cloned(),
        stream: object
            .get("stream")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        max_tokens: object.get("max_tokens").and_then(Value::as_u64),
        session_id: None,
    })
}

pub fn responses_to_canonical(body: &Value) -> anyhow::Result<CanonicalRequest> {
    let object = body
        .as_object()
        .ok_or_else(|| anyhow::anyhow!("OpenAI Responses body must be an object"))?;
    let input = object.get("input").cloned().unwrap_or_else(|| json!([]));
    Ok(CanonicalRequest {
        client_protocol: ClientProtocol::OpenaiResponses,
        model: object
            .get("model")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        messages: input,
        tools: object.get("tools").cloned(),
        stream: object
            .get("stream")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        max_tokens: object.get("max_output_tokens").and_then(Value::as_u64),
        session_id: None,
    })
}

pub fn anthropic_to_canonical(body: &Value) -> anyhow::Result<CanonicalRequest> {
    let object = body
        .as_object()
        .ok_or_else(|| anyhow::anyhow!("Anthropic body must be an object"))?;
    Ok(CanonicalRequest {
        client_protocol: ClientProtocol::AnthropicMessages,
        model: object
            .get("model")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        messages: object.get("messages").cloned().unwrap_or_else(|| json!([])),
        tools: object.get("tools").cloned(),
        stream: object
            .get("stream")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        max_tokens: object.get("max_tokens").and_then(Value::as_u64),
        session_id: None,
    })
}
