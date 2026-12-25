#![allow(clippy::items_after_test_module)]

use std::{collections::HashMap, net::SocketAddr, sync::Arc, time::Duration};

use axum::{
    Json, Router,
    body::{Body, to_bytes},
    extract::{Request, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, head, post},
};
use bytes::Bytes;
use futures_util::Stream;
use reqwest::Client;
use serde_json::{Value, json};
use tokio::{net::TcpListener, sync::oneshot};
use tokio_stream::StreamExt;

use crate::{
    config::Config,
    config::RuntimeSecrets,
    conversion::{anthropic_sse_event, anthropic_to_openai, openai_to_anthropic},
    error::GatewayError,
    routing::key_allows,
    storage::{GatewayKeyRecord, Storage},
};

#[derive(Clone)]
pub struct GatewayState {
    pub config: Arc<Config>,
    pub secrets: Arc<RuntimeSecrets>,
    pub client: Client,
    pub storage: Option<Arc<Storage>>,
}

pub struct ServerHandle {
    pub addr: SocketAddr,
    shutdown: Option<oneshot::Sender<()>>,
}

impl ServerHandle {
    pub async fn shutdown(mut self) {
        if let Some(sender) = self.shutdown.take() {
            let _ = sender.send(());
        }
    }
}

#[allow(dead_code)]
pub async fn start_server(
    config: Config,
    secrets: RuntimeSecrets,
) -> Result<ServerHandle, GatewayError> {
    start_server_with_storage(config, secrets, None).await
}

pub async fn start_server_with_storage(
    config: Config,
    secrets: RuntimeSecrets,
    storage: Option<Arc<Storage>>,
) -> Result<ServerHandle, GatewayError> {
    let bind_addr = format!("{}:{}", config.server.bind, config.server.port)
        .parse::<SocketAddr>()
        .map_err(|e| GatewayError::Configuration(e.to_string()))?;
    let listener = TcpListener::bind(bind_addr)
        .await
        .map_err(|e| GatewayError::Configuration(e.to_string()))?;
    let actual_addr = listener
        .local_addr()
        .map_err(|e| GatewayError::Configuration(e.to_string()))?;
    let (shutdown_tx, shutdown_rx) = oneshot::channel();
    let app = router_with_storage(config, secrets, storage)?;
    tokio::spawn(async move {
        let _ = axum::serve(listener, app)
            .with_graceful_shutdown(async {
                let _ = shutdown_rx.await;
            })
            .await;
    });
    Ok(ServerHandle {
        addr: actual_addr,
        shutdown: Some(shutdown_tx),
    })
}

#[allow(dead_code)]
pub fn router(config: Config, secrets: RuntimeSecrets) -> Result<Router, GatewayError> {
    router_with_storage(config, secrets, None)
}

pub fn router_with_storage(
    config: Config,
    secrets: RuntimeSecrets,
    storage: Option<Arc<Storage>>,
) -> Result<Router, GatewayError> {
    let client = Client::builder()
        .timeout(Duration::from_secs(config.upstream.timeout_seconds))
        .danger_accept_invalid_certs(!config.upstream.verify_tls)
        .build()
        .map_err(GatewayError::Upstream)?;
    let state = GatewayState {
        config: Arc::new(config),
        secrets: Arc::new(secrets),
        client,
        storage,
    };
    Ok(Router::new()
        .route("/api/hello", head(hello))
        .route("/healthz", get(healthz))
        .route("/v1/models", get(models))
        .route("/v1/messages/count_tokens", post(count_tokens))
        .route("/v1/messages", post(messages))
        .route("/v1/chat/completions", post(chat_completions))
        .route("/v1/responses", post(responses))
        .with_state(state))
}

async fn hello() -> StatusCode {
    StatusCode::NO_CONTENT
}
async fn healthz() -> Json<Value> {
    Json(json!({"status":"ok"}))
}

#[allow(dead_code)]
fn authorize(headers: &HeaderMap, expected: &str, required: bool) -> Result<(), GatewayError> {
    if !required {
        return Ok(());
    }
    let bearer = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .unwrap_or_default();
    let api_key = headers
        .get("x-api-key")
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    if bearer != expected && api_key != expected {
        return Err(GatewayError::UpstreamStatus {
            status: StatusCode::UNAUTHORIZED,
            body: "invalid gateway credential".into(),
        });
    }
    Ok(())
}

fn supplied_key(headers: &HeaderMap) -> &str {
    headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .or_else(|| {
            headers
                .get("x-api-key")
                .and_then(|value| value.to_str().ok())
        })
        .unwrap_or_default()
}

fn authenticate_request(
    state: &GatewayState,
    headers: &HeaderMap,
) -> Result<GatewayKeyRecord, GatewayError> {
    if !state.config.server.require_client_key {
        return Ok(GatewayKeyRecord {
            id: "anonymous".into(),
            name: "Anonymous".into(),
            enabled: true,
            models: Vec::new(),
            created_at: 0,
            last_used_at: None,
        });
    }
    let supplied = supplied_key(headers);
    if let Some(storage) = &state.storage {
        let now = current_epoch();
        if let Some(record) = storage
            .authenticate_key(supplied, now)
            .map_err(|error| GatewayError::Configuration(error.to_string()))?
            && record.enabled
        {
            return Ok(record);
        }
    }
    if supplied == state.secrets.client_api_key {
        return Ok(GatewayKeyRecord {
            id: "local-desktop".into(),
            name: "Local Desktop".into(),
            enabled: true,
            models: Vec::new(),
            created_at: 0,
            last_used_at: None,
        });
    }
    // Claude Desktop users often paste the same upstream `sk-...` token into
    // the local Gateway form. Accept it only while the Gateway is loopback-only
    // and the token is already configured as the upstream credential.
    let loopback = matches!(
        state.config.server.bind.as_str(),
        "127.0.0.1" | "localhost" | "::1"
    );
    if loopback
        && !state.secrets.upstream_api_key.is_empty()
        && supplied == state.secrets.upstream_api_key
    {
        return Ok(GatewayKeyRecord {
            id: "upstream-credential".into(),
            name: "Upstream credential".into(),
            enabled: true,
            models: Vec::new(),
            created_at: 0,
            last_used_at: None,
        });
    }
    if loopback && state.config.server.allow_loopback_any_key {
        return Ok(GatewayKeyRecord {
            id: "loopback-client".into(),
            name: "Loopback client".into(),
            enabled: true,
            models: Vec::new(),
            created_at: 0,
            last_used_at: None,
        });
    }
    Err(GatewayError::UpstreamStatus {
        status: StatusCode::UNAUTHORIZED,
        body: "invalid gateway credential".into(),
    })
}

async fn models(
    State(state): State<GatewayState>,
    request: Request,
) -> Result<Response, GatewayError> {
    let _key = authenticate_request(&state, request.headers())?;
    let url = format!(
        "{}/models",
        state.config.upstream.base_url.trim_end_matches('/')
    );
    let mut upstream = state.client.get(url);
    if !state.secrets.upstream_api_key.is_empty() {
        upstream = upstream.bearer_auth(&state.secrets.upstream_api_key);
    }
    let response = upstream.send().await?;
    let status = response.status();
    let body = response.text().await?;
    let aliases = local_model_aliases(&state.config);
    if !status.is_success() {
        let data = aliases.into_iter().map(|(alias, target)| json!({"id":alias,"object":"model","display_name":alias,"owned_by":"ayy-claude-gateway","upstream_model":target})).collect::<Vec<_>>();
        if !data.is_empty() {
            tracing::warn!(status = %status, "upstream model discovery failed, returning local model aliases");
            return Ok(Json(json!({"object":"list","data":data})).into_response());
        }
        return Err(GatewayError::UpstreamStatus { status, body });
    }
    let mut value: Value = serde_json::from_str(&body)?;
    let data = value
        .as_object_mut()
        .and_then(|object| object.get_mut("data"))
        .and_then(Value::as_array_mut);
    if let Some(data) = data {
        for (alias, target) in aliases {
            if !data
                .iter()
                .any(|item| item.get("id").and_then(Value::as_str) == Some(alias.as_str()))
            {
                data.push(json!({"id":alias,"object":"model","display_name":alias,"owned_by":"ayy-claude-gateway","upstream_model":target}));
            }
        }
    }
    Ok((status, Json(value)).into_response())
}

fn local_model_aliases(config: &Config) -> Vec<(String, String)> {
    if !config.models.is_empty() {
        return config
            .models
            .iter()
            .map(|(alias, upstream)| (alias.clone(), upstream.clone()))
            .collect();
    }
    vec![(
        "claude-sonnet-4-6".into(),
        config.upstream.default_model.clone(),
    )]
}

async fn count_tokens(
    State(state): State<GatewayState>,
    request: Request,
) -> Result<Response, GatewayError> {
    let _key = authenticate_request(&state, request.headers())?;
    let (_, body) = request.into_parts();
    let bytes = to_bytes(body, 16 * 1024 * 1024)
        .await
        .map_err(|e| GatewayError::BadRequest(e.to_string()))?;
    Ok(Json(json!({"input_tokens":(bytes.len() as u64 / 4).max(1)})).into_response())
}

fn messages_endpoint(base: &str) -> String {
    let base = base.trim_end_matches('/');
    if base.ends_with("/messages") {
        base.to_owned()
    } else if base.ends_with("/v1") {
        format!("{base}/messages")
    } else {
        format!("{base}/v1/messages")
    }
}

fn client_for_upstream(upstream: &crate::config::UpstreamConfig) -> Result<Client, GatewayError> {
    Client::builder()
        .timeout(Duration::from_secs(upstream.timeout_seconds))
        .danger_accept_invalid_certs(!upstream.verify_tls)
        .build()
        .map_err(GatewayError::Upstream)
}

async fn proxy_anthropic_messages(
    state: &GatewayState,
    upstream: &crate::config::UpstreamConfig,
    body: Value,
    requested_model: &str,
    resolved_model: &str,
) -> Result<Response, GatewayError> {
    let mut body = body;
    if resolved_model != requested_model
        && let Some(object) = body.as_object_mut()
    {
        object.insert("model".into(), Value::String(resolved_model.into()));
    }
    let client = client_for_upstream(upstream)?;
    let mut request = client
        .post(messages_endpoint(&upstream.base_url))
        .json(&body);
    if !state.secrets.upstream_api_key.is_empty() {
        request = request.bearer_auth(&state.secrets.upstream_api_key);
    }
    let response = request
        .header("anthropic-version", "2023-06-01")
        .send()
        .await?;
    let status = response.status();
    if !status.is_success() {
        return Err(GatewayError::UpstreamStatus {
            status,
            body: response.text().await.unwrap_or_default(),
        });
    }
    let content_type = response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("application/json")
        .to_owned();
    if body.get("stream").and_then(Value::as_bool).unwrap_or(false) {
        return Ok(Response::builder()
            .status(status)
            .header(header::CONTENT_TYPE, content_type)
            .header(header::CACHE_CONTROL, "no-cache")
            .body(Body::from_stream(response.bytes_stream()))
            .expect("valid Anthropic response"));
    }
    Ok(Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, content_type)
        .body(Body::from(response.bytes().await?))
        .expect("valid Anthropic response"))
}

async fn messages(
    State(state): State<GatewayState>,
    request: Request,
) -> Result<Response, GatewayError> {
    let _key = authenticate_request(&state, request.headers())?;
    let (_, body) = request.into_parts();
    let bytes = to_bytes(body, 16 * 1024 * 1024)
        .await
        .map_err(|e| GatewayError::BadRequest(e.to_string()))?;
    let anthropic: Value =
        serde_json::from_slice(&bytes).map_err(|e| GatewayError::BadRequest(e.to_string()))?;
    let stream_requested = anthropic
        .get("stream")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let requested_model = anthropic
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or(&state.config.upstream.default_model)
        .to_owned();
    let (selected_upstream, resolved_model) = state.config.select_upstream(&requested_model);
    if selected_upstream.protocol == "anthropic_messages" {
        return proxy_anthropic_messages(
            &state,
            &selected_upstream,
            anthropic,
            &requested_model,
            &resolved_model,
        )
        .await;
    }
    if !key_allows(&_key.models, &requested_model) {
        return Err(GatewayError::UpstreamStatus {
            status: StatusCode::FORBIDDEN,
            body: format!("model {requested_model} is not allowed for this Gateway key"),
        });
    }
    let (selected_upstream, resolved_model) = state.config.select_upstream(&requested_model);
    if selected_upstream.protocol == "anthropic_messages" {
        let url = format!(
            "{}/messages",
            selected_upstream.base_url.trim_end_matches('/')
        );
        let mut upstream = state.client.post(url).json(&anthropic);
        if !state.secrets.upstream_api_key.is_empty() {
            upstream = upstream.bearer_auth(&state.secrets.upstream_api_key);
        }
        let response = upstream.send().await?;
        let status = response.status();
        let content_type = response.headers().get(header::CONTENT_TYPE).cloned();
        let body = response.bytes().await?;
        let mut builder = Response::builder().status(status);
        if let Some(content_type) = content_type {
            builder = builder.header(header::CONTENT_TYPE, content_type);
        }
        return Ok(builder
            .body(Body::from(body))
            .expect("valid Anthropic proxy response"));
    }
    let mut model_map: HashMap<String, String> = state.config.models.clone().into_iter().collect();
    model_map.insert(requested_model.clone(), resolved_model.clone());
    let mut openai = anthropic_to_openai(&anthropic, &selected_upstream.default_model, &model_map)?;
    if let Some(object) = openai.as_object_mut() {
        object.insert("model".into(), Value::String(resolved_model.clone()));
    }
    let url = format!(
        "{}/chat/completions",
        selected_upstream.base_url.trim_end_matches('/')
    );
    let mut upstream = state.client.post(url).json(&openai);
    if !state.secrets.upstream_api_key.is_empty() {
        upstream = upstream.bearer_auth(&state.secrets.upstream_api_key);
    }
    let response = upstream.send().await?;
    let status = response.status();
    if !status.is_success() {
        return Err(GatewayError::UpstreamStatus {
            status,
            body: response.text().await.unwrap_or_default(),
        });
    }
    if !stream_requested {
        return Ok(Json(openai_to_anthropic(
            &response.json::<Value>().await?,
            &requested_model,
        ))
        .into_response());
    }
    let stream = anthropic_stream(response.bytes_stream(), requested_model);
    Ok(Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "text/event-stream")
        .header(header::CACHE_CONTROL, "no-cache")
        .body(Body::from_stream(stream))
        .expect("valid streaming response"))
}

#[allow(clippy::possible_missing_else, clippy::map_entry)]
fn anthropic_stream<S>(
    mut upstream: S,
    requested_model: String,
) -> impl Stream<Item = Result<Bytes, std::io::Error>> + Send + 'static
where
    S: Stream<Item = Result<Bytes, reqwest::Error>> + Send + Unpin + 'static,
{
    async_stream::try_stream! {
        let message_id = format!("msg_{}", uuid::Uuid::new_v4().simple());
        yield Bytes::from(anthropic_sse_event("message_start", json!({"type":"message_start","message":{"id":message_id,"type":"message","role":"assistant","model":requested_model,"content":[],"stop_reason":null,"stop_sequence":null,"usage":{"input_tokens":0,"output_tokens":0}}})));
        let mut pending = String::new(); let mut text_started = false; let mut content_index = 0usize; let mut tool_blocks: HashMap<usize, usize> = HashMap::new(); let mut finish_reason = "end_turn"; let mut output_tokens = 0u64;
        while let Some(chunk) = upstream.next().await {
            let chunk = chunk.map_err(|e| std::io::Error::other(e.to_string()))?; pending.push_str(&String::from_utf8_lossy(&chunk));
            while let Some(position) = pending.find('\n') {
                let line = pending[..position].trim_end_matches('\r').to_owned(); pending.drain(..=position); if !line.starts_with("data:") { continue; }
                let raw = line.trim_start_matches("data:").trim(); if raw == "[DONE]" { break; }
                let Ok(chunk) = serde_json::from_str::<Value>(raw) else { continue; }; if let Some(usage) = chunk.get("usage") { output_tokens = usage.get("completion_tokens").and_then(Value::as_u64).unwrap_or(output_tokens); }
                let Some(choice) = chunk.get("choices").and_then(Value::as_array).and_then(|v| v.first()) else { continue; }; if let Some(reason) = choice.get("finish_reason").and_then(Value::as_str) { finish_reason = if reason == "tool_calls" { "tool_use" } else if reason == "length" { "max_tokens" } else { "end_turn" }; }
                let Some(delta) = choice.get("delta") else { continue; };
                if let Some(text) = delta.get("content").and_then(Value::as_str) { if !text_started { yield Bytes::from(anthropic_sse_event("content_block_start", json!({"type":"content_block_start","index":content_index,"content_block":{"type":"text","text":""}}))); text_started = true; } yield Bytes::from(anthropic_sse_event("content_block_delta", json!({"type":"content_block_delta","index":content_index,"delta":{"type":"text_delta","text":text}}))); }
                if let Some(calls) = delta.get("tool_calls").and_then(Value::as_array) { for call in calls { let upstream_index = call.get("index").and_then(Value::as_u64).unwrap_or(0) as usize; let function = call.get("function").cloned().unwrap_or_default(); if !tool_blocks.contains_key(&upstream_index) { if text_started { yield Bytes::from(anthropic_sse_event("content_block_stop", json!({"type":"content_block_stop","index":content_index}))); text_started = false; content_index += 1; } let index = content_index; content_index += 1; tool_blocks.insert(upstream_index, index); yield Bytes::from(anthropic_sse_event("content_block_start", json!({"type":"content_block_start","index":index,"content_block":{"type":"tool_use","id":call.get("id").cloned().unwrap_or(Value::String(format!("toolu_{}",uuid::Uuid::new_v4().simple()))),"name":function.get("name").cloned().unwrap_or(Value::String("tool".into())),"input":{}}}))); } if let Some(arguments) = function.get("arguments").and_then(Value::as_str) { yield Bytes::from(anthropic_sse_event("content_block_delta", json!({"type":"content_block_delta","index":tool_blocks[&upstream_index],"delta":{"type":"input_json_delta","partial_json":arguments}}))); } } }
            }
        }
        if text_started { yield Bytes::from(anthropic_sse_event("content_block_stop", json!({"type":"content_block_stop","index":content_index}))); } for index in tool_blocks.values() { yield Bytes::from(anthropic_sse_event("content_block_stop", json!({"type":"content_block_stop","index":index}))); } yield Bytes::from(anthropic_sse_event("message_delta", json!({"type":"message_delta","delta":{"stop_reason":finish_reason,"stop_sequence":null},"usage":{"output_tokens":output_tokens}}))); yield Bytes::from(anthropic_sse_event("message_stop", json!({"type":"message_stop"})));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{body::Body, http::Request};
    use http_body_util::BodyExt;
    use tower::ServiceExt;

    #[tokio::test]
    async fn exposes_health_endpoint() {
        let app = router(
            Config::default(),
            RuntimeSecrets {
                client_api_key: "test".into(),
                upstream_api_key: String::new(),
            },
        )
        .expect("router");
        let response = app
            .oneshot(
                Request::builder()
                    .uri("/healthz")
                    .body(Body::empty())
                    .expect("request"),
            )
            .await
            .expect("response");
        assert_eq!(response.status(), StatusCode::OK);
        let body = response
            .into_body()
            .collect()
            .await
            .expect("body")
            .to_bytes();
        assert_eq!(body, &b"{\"status\":\"ok\"}"[..]);
    }

    #[tokio::test]
    async fn local_loopback_accepts_blank_client_key() {
        let app = router(
            Config::default(),
            RuntimeSecrets {
                client_api_key: "test".into(),
                upstream_api_key: String::new(),
            },
        )
        .expect("router");
        let response = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/messages")
                    .header("content-type", "application/json")
                    .body(Body::from("{}"))
                    .expect("request"),
            )
            .await
            .expect("response");
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    }
}

async fn chat_completions(
    State(state): State<GatewayState>,
    request: Request,
) -> Result<Response, GatewayError> {
    proxy_openai_endpoint(state, request, "chat/completions").await
}

async fn responses(
    State(state): State<GatewayState>,
    request: Request,
) -> Result<Response, GatewayError> {
    proxy_openai_endpoint(state, request, "responses").await
}

async fn proxy_openai_endpoint(
    state: GatewayState,
    request: Request,
    endpoint: &str,
) -> Result<Response, GatewayError> {
    let key = authenticate_request(&state, request.headers())?;
    let (_, body) = request.into_parts();
    let bytes = to_bytes(body, 16 * 1024 * 1024)
        .await
        .map_err(|error| GatewayError::BadRequest(error.to_string()))?;
    let value: Value = serde_json::from_slice(&bytes)
        .map_err(|error| GatewayError::BadRequest(error.to_string()))?;
    let requested_model = value
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if !key_allows(&key.models, requested_model) {
        return Err(GatewayError::UpstreamStatus {
            status: StatusCode::FORBIDDEN,
            body: format!("model {requested_model} is not allowed for this Gateway key"),
        });
    }
    let (selected_upstream, resolved_model) = state.config.select_upstream(requested_model);
    let url = format!(
        "{}/{}",
        selected_upstream.base_url.trim_end_matches('/'),
        endpoint
    );
    let mut upstream = state.client.post(url).json(&value);
    if !state.secrets.upstream_api_key.is_empty() {
        upstream = upstream.bearer_auth(&state.secrets.upstream_api_key);
    }
    let response = upstream.send().await?;
    let status = response.status();
    let headers = response.headers().clone();
    if !status.is_success() {
        return Err(GatewayError::UpstreamStatus {
            status,
            body: response.text().await.unwrap_or_default(),
        });
    }
    let content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("application/json")
        .to_owned();
    let stream = value
        .get("stream")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if stream {
        Ok(Response::builder()
            .status(status)
            .header(header::CONTENT_TYPE, content_type)
            .header(header::CACHE_CONTROL, "no-cache")
            .body(Body::from_stream(response.bytes_stream()))
            .expect("valid proxy response"))
    } else {
        let body = response.bytes().await?;
        let builder = Response::builder()
            .status(status)
            .header(header::CONTENT_TYPE, content_type);
        if let Some(storage) = state.storage {
            let now = current_epoch();
            let record = crate::storage::RequestRecord {
                id: uuid::Uuid::new_v4().simple().to_string(),
                created_at: now,
                finished_at: now,
                gateway_key_id: "local".into(),
                client_protocol: endpoint.into(),
                upstream_id: "default".into(),
                requested_model: requested_model.into(),
                resolved_model: resolved_model.clone(),
                status_code: status.as_u16(),
                latency_ms: 0,
                input_tokens: 0,
                output_tokens: 0,
                cache_read_tokens: 0,
                cache_write_tokens: 0,
                error_type: None,
                error_message: None,
                session_id: None,
                stream: false,
            };
            let _ = storage.record_request(&record);
        }
        Ok(builder
            .body(Body::from(body))
            .expect("valid proxy response"))
    }
}

fn current_epoch() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or_default()
}
