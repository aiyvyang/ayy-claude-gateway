use crate::error::GatewayError;
use serde_json::{Map, Value, json};
use std::collections::HashMap;

pub fn map_model(model: &str, default_model: &str, model_map: &HashMap<String, String>) -> String {
    model_map.get(model).cloned().unwrap_or_else(|| {
        if model.is_empty() {
            default_model.to_owned()
        } else {
            model.to_owned()
        }
    })
}

pub fn anthropic_to_openai(
    body: &Value,
    default_model: &str,
    model_map: &HashMap<String, String>,
) -> Result<Value, GatewayError> {
    let object = body
        .as_object()
        .ok_or_else(|| GatewayError::BadRequest("request body must be a JSON object".into()))?;
    let model = object
        .get("model")
        .and_then(Value::as_str)
        .ok_or_else(|| GatewayError::BadRequest("model is required".into()))?;
    let messages = object
        .get("messages")
        .and_then(Value::as_array)
        .ok_or_else(|| GatewayError::BadRequest("messages must be an array".into()))?;
    let mut output = Map::new();
    output.insert(
        "model".into(),
        Value::String(map_model(model, default_model, model_map)),
    );
    output.insert(
        "messages".into(),
        Value::Array(convert_messages(object.get("system"), messages)?),
    );
    output.insert(
        "stream".into(),
        Value::Bool(
            object
                .get("stream")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        ),
    );
    if let Some(value) = object.get("max_tokens") {
        output.insert("max_tokens".into(), value.clone());
    }
    for key in ["temperature", "top_p"] {
        if let Some(value) = object.get(key) {
            output.insert(key.into(), value.clone());
        }
    }
    if let Some(value) = object.get("stop_sequences") {
        output.insert("stop".into(), value.clone());
    }
    if let Some(tools) = object.get("tools").and_then(Value::as_array) {
        output.insert("tools".into(), Value::Array(convert_tools(tools)));
    }
    if let Some(choice) = object.get("tool_choice")
        && let Some(mapped) = convert_tool_choice(choice)
    {
        output.insert("tool_choice".into(), mapped);
    }
    Ok(Value::Object(output))
}

fn convert_messages(
    system: Option<&Value>,
    messages: &[Value],
) -> Result<Vec<Value>, GatewayError> {
    let mut converted = Vec::new();
    if let Some(system) = system {
        converted.push(json!({"role":"system", "content":content_to_openai(system)?}));
    }
    for message in messages {
        let object = message
            .as_object()
            .ok_or_else(|| GatewayError::BadRequest("each message must be an object".into()))?;
        let role = object.get("role").and_then(Value::as_str).unwrap_or("user");
        let empty_content = Value::String(String::new());
        let content = object.get("content").unwrap_or(&empty_content);
        let blocks = content
            .as_array()
            .cloned()
            .unwrap_or_else(|| vec![json!({"type":"text", "text":content})]);
        if role == "user"
            && blocks
                .iter()
                .any(|block| block.get("type").and_then(Value::as_str) == Some("tool_result"))
        {
            let mut normal = Vec::new();
            for block in blocks {
                if block.get("type").and_then(Value::as_str) == Some("tool_result") {
                    converted.push(json!({"role":"tool", "tool_call_id":block.get("tool_use_id").cloned().unwrap_or(Value::String(String::new())), "content":tool_result_text(&block)}));
                } else {
                    normal.push(block);
                }
            }
            if !normal.is_empty() {
                converted.push(json!({"role":role, "content":content_blocks_to_openai(&normal)?}));
            }
            continue;
        }
        if role == "assistant" {
            let mut assistant = Map::new();
            assistant.insert("role".into(), Value::String("assistant".into()));
            let mut text_blocks = Vec::new();
            let mut calls = Vec::new();
            for block in blocks {
                match block.get("type").and_then(Value::as_str) {
                    Some("tool_use") => calls.push(json!({"id":block.get("id").cloned().unwrap_or(Value::String(format!("call_{}", uuid::Uuid::new_v4().simple()))), "type":"function", "function":{"name":block.get("name").cloned().unwrap_or(Value::String("tool".into())), "arguments":serde_json::to_string(block.get("input").unwrap_or(&json!({})))?}})),
                    Some("text") => text_blocks.push(block),
                    _ => {}
                }
            }
            assistant.insert(
                "content".into(),
                if text_blocks.is_empty() {
                    Value::Null
                } else {
                    content_blocks_to_openai(&text_blocks)?
                },
            );
            if !calls.is_empty() {
                assistant.insert("tool_calls".into(), Value::Array(calls));
            }
            converted.push(Value::Object(assistant));
            continue;
        }
        converted.push(json!({"role":role, "content":content_blocks_to_openai(&blocks)?}));
    }
    Ok(converted)
}

fn content_blocks_to_openai(blocks: &[Value]) -> Result<Value, GatewayError> {
    if blocks.len() == 1 && blocks[0].get("type").and_then(Value::as_str) == Some("text") {
        return Ok(Value::String(
            blocks[0]
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .into(),
        ));
    }
    let mut parts = Vec::new();
    for block in blocks {
        match block.get("type").and_then(Value::as_str) {
            Some("text") => parts.push(json!({"type":"text", "text":block.get("text").cloned().unwrap_or(Value::String(String::new()))})),
            Some("image") => {
                let source = block.get("source").and_then(Value::as_object).cloned().unwrap_or_default();
                let url = match source.get("type").and_then(Value::as_str) {
                    Some("url") => source.get("url").and_then(Value::as_str).unwrap_or_default().to_owned(),
                    Some("base64") => format!("data:{};base64,{}", source.get("media_type").and_then(Value::as_str).unwrap_or("application/octet-stream"), source.get("data").and_then(Value::as_str).unwrap_or_default()),
                    _ => continue,
                };
                parts.push(json!({"type":"image_url", "image_url":{"url":url}}));
            }
            Some("document") => parts.push(json!({"type":"text", "text":"[document content is not supported by Chat Completions]"})),
            Some("tool_reference") => parts.push(json!({"type":"text", "text":format!("[deferred tool: {}]", block.get("tool_name").and_then(Value::as_str).unwrap_or("tool"))})),
            _ => {}
        }
    }
    Ok(Value::Array(parts))
}

fn content_to_openai(value: &Value) -> Result<Value, GatewayError> {
    if value.is_string() {
        return Ok(value.clone());
    }
    let blocks = value
        .as_array()
        .ok_or_else(|| GatewayError::BadRequest("system must be a string or block array".into()))?;
    content_blocks_to_openai(blocks)
}

fn tool_result_text(block: &Value) -> String {
    match block.get("content") {
        Some(Value::String(text)) => text.clone(),
        Some(value) => value
            .as_array()
            .map(|blocks| {
                blocks
                    .iter()
                    .filter_map(|b| b.get("text").and_then(Value::as_str))
                    .collect::<String>()
            })
            .unwrap_or_else(|| value.to_string()),
        None => String::new(),
    }
}

fn convert_tools(tools: &[Value]) -> Vec<Value> {
    tools.iter().filter_map(|tool| {
        let object = tool.as_object()?;
        Some(json!({"type":"function", "function":{"name":object.get("name")?, "description":object.get("description").cloned().unwrap_or(Value::String(String::new())), "parameters":object.get("input_schema").cloned().unwrap_or(json!({"type":"object","properties":{}}))}}))
    }).collect()
}

fn convert_tool_choice(choice: &Value) -> Option<Value> {
    match choice {
        Value::String(value) if value == "auto" || value == "none" => {
            Some(Value::String(value.clone()))
        }
        Value::String(value) if value == "any" => Some(Value::String("required".into())),
        Value::Object(object) if object.get("type").and_then(Value::as_str) == Some("tool") => {
            Some(json!({"type":"function","function":{"name":object.get("name")?}}))
        }
        _ => None,
    }
}

pub fn openai_to_anthropic(body: &Value, requested_model: &str) -> Value {
    let choice = body
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|v| v.first())
        .cloned()
        .unwrap_or_default();
    let message = choice.get("message").cloned().unwrap_or_default();
    let mut content = Vec::new();
    if let Some(text) = message.get("content").and_then(Value::as_str)
        && !text.is_empty()
    {
        content.push(json!({"type":"text", "text":text}));
    }
    if let Some(calls) = message.get("tool_calls").and_then(Value::as_array) {
        for call in calls {
            let function = call.get("function").cloned().unwrap_or_default();
            let input = function
                .get("arguments")
                .and_then(Value::as_str)
                .and_then(|s| serde_json::from_str(s).ok())
                .unwrap_or_else(|| json!({}));
            content.push(json!({"type":"tool_use", "id":call.get("id").cloned().unwrap_or(Value::String(format!("toolu_{}", uuid::Uuid::new_v4().simple()))), "name":function.get("name").cloned().unwrap_or(Value::String("tool".into())), "input":input}));
        }
    }
    let finish = match choice.get("finish_reason").and_then(Value::as_str) {
        Some("tool_calls") => "tool_use",
        Some("length") => "max_tokens",
        Some("content_filter") => "refusal",
        _ => "end_turn",
    };
    let usage = body.get("usage").cloned().unwrap_or_default();
    json!({"id":format!("msg_{}", uuid::Uuid::new_v4().simple()), "type":"message", "role":"assistant", "model":requested_model, "content":if content.is_empty(){vec![json!({"type":"text","text":""})]}else{content}, "stop_reason":finish, "stop_sequence":null, "usage":{"input_tokens":usage.get("prompt_tokens").and_then(Value::as_u64).unwrap_or(0), "output_tokens":usage.get("completion_tokens").and_then(Value::as_u64).unwrap_or(0)}})
}

pub fn anthropic_sse_event(event: &str, data: Value) -> String {
    format!("event: {event}\ndata: {}\n\n", data)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_text_system_and_model_alias() {
        let mut models = HashMap::new();
        models.insert("claude-sonnet-4-6".to_owned(), "gpt-4o-mini".to_owned());
        let request = json!({
            "model": "claude-sonnet-4-6",
            "system": "Be concise",
            "messages": [{"role":"user", "content":"hello"}],
            "max_tokens": 32
        });
        let converted =
            anthropic_to_openai(&request, "fallback", &models).expect("conversion succeeds");
        assert_eq!(converted["model"], "gpt-4o-mini");
        assert_eq!(converted["messages"][0]["role"], "system");
        assert_eq!(converted["messages"][1]["content"], "hello");
    }

    #[test]
    fn converts_tools_and_tool_results() {
        let request = json!({
            "model": "m",
            "messages": [
                {"role":"assistant", "content":[{"type":"tool_use","id":"toolu_1","name":"read","input":{"path":"a"}}]},
                {"role":"user", "content":[{"type":"tool_result","tool_use_id":"toolu_1","content":"ok"}]}
            ],
            "tools": [{"name":"read","description":"Read file","input_schema":{"type":"object"}}]
        });
        let converted = anthropic_to_openai(&request, "fallback", &HashMap::new())
            .expect("conversion succeeds");
        assert_eq!(
            converted["messages"][0]["tool_calls"][0]["function"]["name"],
            "read"
        );
        assert_eq!(converted["messages"][1]["role"], "tool");
        assert_eq!(converted["tools"][0]["type"], "function");
    }

    #[test]
    fn converts_openai_response_to_anthropic() {
        let response = json!({
            "choices": [{"finish_reason":"stop", "message":{"content":"ok"}}],
            "usage": {"prompt_tokens": 3, "completion_tokens": 1}
        });
        let converted = openai_to_anthropic(&response, "claude-sonnet-4-6");
        assert_eq!(converted["type"], "message");
        assert_eq!(converted["stop_reason"], "end_turn");
        assert_eq!(converted["content"][0]["text"], "ok");
        assert_eq!(converted["usage"]["input_tokens"], 3);
    }
}

#[cfg(test)]
mod image_tests {
    use super::*;

    #[test]
    fn maps_anthropic_request_with_image_and_tool() {
        let body = json!({
            "model": "claude-sonnet-4-6",
            "max_tokens": 32,
            "messages": [
                {"role":"user","content":[
                    {"type":"text","text":"inspect"},
                    {"type":"image","source":{"type":"url","url":"https://example.test/a.png"}}
                ]},
                {"role":"assistant","content":[{"type":"tool_use","id":"toolu_1","name":"read","input":{"path":"a"}}]},
                {"role":"user","content":[{"type":"tool_result","tool_use_id":"toolu_1","content":"ok"}]}
            ],
            "tools":[{"name":"read","description":"Read a file","input_schema":{"type":"object"}}],
            "tool_choice":{"type":"tool","name":"read"}
        });
        let mut models = HashMap::new();
        models.insert("claude-sonnet-4-6".to_owned(), "gpt-4o-mini".to_owned());
        let converted = anthropic_to_openai(&body, "gpt-4o", &models).expect("conversion");
        assert_eq!(converted["model"], "gpt-4o-mini");
        assert_eq!(converted["messages"][1]["role"], "assistant");
        assert_eq!(
            converted["messages"][1]["tool_calls"][0]["function"]["name"],
            "read"
        );
        assert_eq!(converted["messages"][2]["role"], "tool");
        assert_eq!(converted["messages"][0]["content"][1]["type"], "image_url");
    }

    #[test]
    fn maps_openai_response_with_tool_call() {
        let response = json!({
            "choices":[{"finish_reason":"tool_calls","message":{
                "content":"working",
                "tool_calls":[{"id":"call_1","function":{"name":"read","arguments":"{\"path\":\"a\"}"}}]
            }}],
            "usage":{"prompt_tokens":12,"completion_tokens":7}
        });
        let converted = openai_to_anthropic(&response, "claude-sonnet-4-6");
        assert_eq!(converted["stop_reason"], "tool_use");
        assert_eq!(converted["content"][1]["type"], "tool_use");
        assert_eq!(converted["usage"]["input_tokens"], 12);
        assert_eq!(converted["usage"]["output_tokens"], 7);
    }
}
