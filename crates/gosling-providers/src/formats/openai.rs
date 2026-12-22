use crate::conversation::message::{Message, MessageContent, ProviderMetadata};
use crate::conversation::token_usage::{ProviderUsage, Usage};
use crate::errors::ProviderError;
use crate::http_status::{is_context_length_exceeded_message, redact_provider_error_text};
use crate::images::{convert_image, detect_image_path, load_image_file, ImageFormat};
use crate::json::{parse_tool_arguments, truncation_error_message};
use crate::mcp_utils::extract_text_from_resource;
use crate::model::ModelConfig;
use crate::thinking::{
    split_think_blocks, FilterOut, ThinkFilter, ThinkingEffort, GEMINI_THOUGHT_SIGNATURE_KEY,
};
use anyhow::{anyhow, Error};
use async_stream::try_stream;
use chrono;
use futures::Stream;
use regex::Regex;
use rmcp::model::{
    object, AnnotateAble, CallToolRequestParams, Content, ErrorCode, ErrorData, JsonObject,
    RawContent, Role, Tool,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::borrow::Cow;
use std::collections::HashMap;
use std::ops::Deref;
use std::sync::OnceLock;

type ToolCallData = HashMap<
    i32,
    (
        String,
        String,
        String,
        Option<serde_json::Map<String, Value>>,
    ),
>;

fn deserialize_null_default_string<'de, D>(deserializer: D) -> Result<String, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(Option::<String>::deserialize(deserializer)?.unwrap_or_default())
}

fn describe_json_value(value: &Value) -> &'static str {
    match value {
        Value::Array(_) => "an array",
        Value::String(_) => "a string",
        Value::Number(_) => "a number",
        Value::Bool(_) => "a boolean",
        Value::Null => "null",
        Value::Object(_) => "an object",
    }
}

fn is_reserved_request_param_key(key: &str) -> bool {
    matches!(key, "messages" | "model" | "stream" | "stream_options")
}

#[derive(Debug, Clone, Copy, Default)]
pub struct OpenAiFormatOptions {
    pub preserve_thinking_context: bool,
}

fn merge_reasoning_text(prefix: &str, suffix: &str) -> String {
    if prefix.is_empty() {
        return suffix.to_string();
    }
    if suffix.is_empty() {
        return prefix.to_string();
    }
    if suffix.starts_with(prefix) {
        return suffix.to_string();
    }
    if prefix.ends_with(suffix) {
        return prefix.to_string();
    }

    format!("{prefix}{suffix}")
}

#[derive(Serialize, Deserialize, Debug, Default)]
struct DeltaToolCallFunction {
    name: Option<String>,
    #[serde(default, deserialize_with = "deserialize_null_default_string")]
    arguments: String,
}

#[derive(Serialize, Deserialize, Debug)]
struct DeltaToolCall {
    id: Option<String>,
    function: DeltaToolCallFunction,
    index: Option<i32>,
    r#type: Option<String>,
    #[serde(flatten)]
    extra: Option<serde_json::Map<String, Value>>,
}

#[derive(Default)]
struct StreamingToolCalls {
    calls: ToolCallData,
    indices: HashMap<String, i32>,
    positional: bool,
}

impl StreamingToolCalls {
    fn merge(&mut self, deltas: &[DeltaToolCall]) -> Result<(), ProviderError> {
        let ambiguous = || {
            ProviderError::RequestFailed(
                "Cannot determine which tool call a streamed argument belongs to".into(),
            )
        };
        // Only use array order when the entire batch has consistently omitted
        // indices. An indexed provider can reorder or omit calls in later batches.
        let first = self.calls.is_empty();
        if first {
            self.positional = deltas.iter().all(|delta| delta.index.is_none());
        } else if !deltas.is_empty() {
            self.positional &= deltas.len() == self.calls.len()
                && deltas
                    .iter()
                    .all(|delta| delta.index.is_none() && delta.id.is_none());
        }

        for (position, delta) in deltas.iter().enumerate() {
            let incoming_id = delta.id.as_ref().filter(|id| !id.is_empty());
            let known = incoming_id.and_then(|id| self.indices.get(id)).copied();
            let index = if let Some(index) = delta.index {
                if known.is_some_and(|existing| existing != index) {
                    return Err(ambiguous());
                }
                index
            } else if let Some(index) = known {
                index
            } else if first || self.positional {
                position as i32
            } else if incoming_id.is_some() {
                self.calls
                    .keys()
                    .max()
                    .copied()
                    .unwrap_or(-1)
                    .checked_add(1)
                    .ok_or_else(ambiguous)?
            } else if deltas.len() == 1 && self.calls.len() == 1 {
                *self.calls.keys().next().ok_or_else(ambiguous)?
            } else {
                return Err(ambiguous());
            };

            if let Some((id, name, args, extra)) = self.calls.get_mut(&index) {
                if first || incoming_id.is_some_and(|incoming| incoming != id) {
                    return Err(ambiguous());
                }
                if let Some(incoming) = delta.function.name.as_ref().filter(|name| !name.is_empty())
                {
                    if !name.is_empty() && name != incoming {
                        return Err(ambiguous());
                    }
                    name.clone_from(incoming);
                }
                args.push_str(&delta.function.arguments);
                if let Some(fields) = &delta.extra {
                    let metadata = extra.get_or_insert_with(serde_json::Map::new);
                    for (key, value) in fields {
                        metadata.entry(key.clone()).or_insert_with(|| value.clone());
                    }
                }
            } else {
                let id = incoming_id.ok_or_else(ambiguous)?;
                self.indices.insert(id.clone(), index);
                self.calls.insert(
                    index,
                    (
                        id.clone(),
                        delta.function.name.clone().unwrap_or_default(),
                        delta.function.arguments.clone(),
                        delta.extra.clone(),
                    ),
                );
            }
        }
        Ok(())
    }
}

#[derive(Serialize, Deserialize, Debug)]
#[serde(untagged)]
enum DeltaContent {
    String(String),
    Array(Vec<ContentPart>),
}

#[derive(Serialize, Deserialize, Debug)]
struct ContentPart {
    r#type: String,
    #[serde(default)]
    text: Option<String>,
    #[serde(rename = "thoughtSignature")]
    thought_signature: Option<String>,
    #[serde(default)]
    thinking: Vec<ContentPart>,
}

#[derive(Serialize, Deserialize, Debug, Default)]
struct Delta {
    #[serde(default)]
    content: Option<DeltaContent>,
    role: Option<String>,
    tool_calls: Option<Vec<DeltaToolCall>>,
    reasoning_details: Option<Vec<Value>>,
    reasoning: Option<String>,
    reasoning_content: Option<String>,
}

impl Delta {
    /// Prefer `reasoning_content` (DeepSeek/OpenRouter) over `reasoning`
    /// (vLLM); some servers (gpt-oss via vLLM) emit both. Skip empty values.
    fn reasoning_text(&self) -> Option<std::borrow::Cow<'_, str>> {
        let raw = self
            .reasoning_content
            .as_deref()
            .filter(|s| !s.is_empty())
            .or_else(|| self.reasoning.as_deref().filter(|s| !s.is_empty()));
        if let Some(raw) = raw {
            return Some(std::borrow::Cow::Borrowed(raw));
        }
        if let Some(DeltaContent::Array(parts)) = &self.content {
            let thinking = content_part_thinking(parts);
            if !thinking.is_empty() {
                return Some(std::borrow::Cow::Owned(thinking));
            }
        }
        None
    }
}

fn content_part_thinking(parts: &[ContentPart]) -> String {
    parts
        .iter()
        .filter(|part| part.r#type == "thinking")
        .flat_map(|part| &part.thinking)
        .filter(|part| part.r#type == "text")
        .filter_map(|part| part.text.as_deref())
        .collect()
}

#[derive(Serialize, Deserialize, Debug)]
struct StreamingChoice {
    #[serde(default)]
    delta: Delta,
    index: Option<i32>,
    finish_reason: Option<String>,
}

#[derive(Serialize, Deserialize, Debug)]
struct StreamingChunk {
    choices: Vec<StreamingChoice>,
    created: Option<i64>,
    id: Option<String>,
    usage: Option<Value>,
    model: Option<String>,
}

#[derive(Deserialize)]
struct StreamingPayload {
    choices: Option<Vec<StreamingChoice>>,
    created: Option<i64>,
    id: Option<String>,
    usage: Option<Value>,
    model: Option<String>,
    error: Option<StreamingError>,
    object: Option<String>,
    message: Option<String>,
}

#[derive(Deserialize)]
struct StreamingError {
    message: Option<String>,
    code: Option<Value>,
    r#type: Option<Value>,
}

impl StreamingError {
    fn into_provider_error(self) -> ProviderError {
        let marks_context_limit = [&self.code, &self.r#type]
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .any(|value| value.contains("context_length_exceeded"));
        let message = self
            .message
            .unwrap_or_else(|| "Unknown server error".to_string());
        let context_limit = marks_context_limit || is_context_length_exceeded_message(&message);
        let message = redact_provider_error_text(&message);
        if context_limit {
            ProviderError::ContextLengthExceeded(message)
        } else {
            ProviderError::ServerError(message)
        }
    }
}

fn extract_content_and_signature(
    delta_content: Option<&DeltaContent>,
) -> (Option<String>, Option<String>) {
    match delta_content {
        Some(DeltaContent::String(s)) => (Some(s.clone()), None),
        Some(DeltaContent::Array(parts)) => {
            let text_parts: Vec<_> = parts.iter().filter(|p| p.r#type == "text").collect();

            let text = text_parts
                .iter()
                .filter_map(|p| p.text.as_deref())
                .collect::<String>();

            let signature = text_parts
                .iter()
                .find_map(|p| p.thought_signature.as_ref())
                .cloned();

            let text = if text.is_empty() { None } else { Some(text) };

            (text, signature)
        }
        None => (None, None),
    }
}

fn filter_delta_text_into(
    delta_content: Option<&DeltaContent>,
    think_filter: &mut ThinkFilter,
    last_signature: &mut Option<String>,
    out: &mut FilterOut,
) {
    let (text, signature) = extract_content_and_signature(delta_content);
    if let Some(sig) = signature {
        *last_signature = Some(sig);
    }
    if let Some(text) = text {
        let filtered = think_filter.push(&text);
        out.content.push_str(&filtered.content);
        out.thinking.push_str(&filtered.thinking);
    }
}

pub fn format_messages(messages: &[Message], image_format: &ImageFormat) -> Vec<Value> {
    format_messages_with_options(
        messages,
        image_format,
        OpenAiFormatOptions {
            preserve_thinking_context: true,
        },
    )
}

pub fn format_messages_with_options(
    messages: &[Message],
    image_format: &ImageFormat,
    options: OpenAiFormatOptions,
) -> Vec<Value> {
    let mut messages_spec = Vec::new();
    let mut pending_assistant_reasoning = String::new();
    // Reasoning to propagate across consecutive tool-call messages in the same turn.
    // DeepSeek/Kimi require reasoning_content on every assistant tool-call message.
    let mut tool_call_turn_reasoning = String::new();
    let mut saw_tool_response = false;

    for message in messages {
        if options.preserve_thinking_context && message.role != Role::Assistant {
            pending_assistant_reasoning.clear();
        }

        if options.preserve_thinking_context && message.role == Role::User {
            if message
                .content
                .iter()
                .any(|c| matches!(c, MessageContent::ToolResponse(_)))
            {
                saw_tool_response = true;
            } else {
                tool_call_turn_reasoning.clear();
                saw_tool_response = false;
            }
        }

        // A new assistant message after tool results creates a new turn.
        // Prevents reasoning from the previous turn leaking into the new one.
        if options.preserve_thinking_context && message.role == Role::Assistant && saw_tool_response
        {
            tool_call_turn_reasoning.clear();
            saw_tool_response = false;
        }

        let mut converted = json!({
            "role": message.role
        });

        let mut output = Vec::new();
        let mut content_array = Vec::new();
        let mut has_non_text_content = false;
        let mut reasoning_text = String::new();

        for content in &message.content {
            match content {
                MessageContent::Text(text) => {
                    if !text.text.is_empty() {
                        if message.role == Role::User {
                            if let Some(image_path) = detect_image_path(&text.text) {
                                if let Ok(image) = load_image_file(image_path.as_ref()) {
                                    has_non_text_content = true;
                                    content_array.push(json!({"type": "text", "text": text.text}));
                                    content_array.push(convert_image(&image, image_format));
                                } else {
                                    content_array.push(json!({"type": "text", "text": text.text}));
                                }
                            } else {
                                content_array.push(json!({"type": "text", "text": text.text}));
                            }
                        } else {
                            content_array.push(json!({"type": "text", "text": text.text}));
                        }
                    }
                }
                MessageContent::Thinking(t) => {
                    reasoning_text.push_str(&t.thinking);
                }
                MessageContent::RedactedThinking(_) => {
                    continue;
                }
                MessageContent::SystemNotification(_) => {
                    continue;
                }
                MessageContent::ToolRequest(request) => match &request.tool_call {
                    Ok(tool_call) => {
                        let sanitized_name = sanitize_function_name(&tool_call.name);
                        let arguments_str = match &tool_call.arguments {
                            Some(args) => {
                                serde_json::to_string(args).unwrap_or_else(|_| "{}".to_string())
                            }
                            None => "{}".to_string(),
                        };

                        let tool_calls = converted
                            .as_object_mut()
                            .unwrap()
                            .entry("tool_calls")
                            .or_insert(json!([]));

                        let mut tool_call_json = json!({
                            "id": request.id,
                            "type": "function",
                            "function": {
                                "name": sanitized_name,
                                "arguments": arguments_str,
                            }
                        });

                        if let Some(metadata) = &request.metadata {
                            for (key, value) in metadata {
                                tool_call_json[key] = value.clone();
                            }
                        }

                        tool_calls.as_array_mut().unwrap().push(tool_call_json);
                    }
                    Err(_e) => {
                        // An unparseable tool call still needs a valid assistant
                        // `tool_calls` entry. Emitting the error as a bare `role:"tool"`
                        // message (the old behavior) leaves the paired tool response —
                        // which carries the parse error — as an orphan `role:"tool"` with
                        // no preceding assistant `tool_calls`, which strict
                        // OpenAI-compatible APIs reject. Emit a placeholder call with the
                        // same id so the history stays well-formed; the error rides on the
                        // following tool response.
                        let tool_calls = converted
                            .as_object_mut()
                            .unwrap()
                            .entry("tool_calls")
                            .or_insert(json!([]));
                        tool_calls.as_array_mut().unwrap().push(json!({
                            "id": request.id,
                            "type": "function",
                            "function": {
                                "name": "unparseable_tool_call",
                                "arguments": "{}",
                            }
                        }));
                    }
                },
                MessageContent::ToolResponse(response) => {
                    match &response.tool_result {
                        Ok(result) => {
                            // Process all content, replacing images with placeholder text
                            let mut tool_content = Vec::new();
                            let mut image_messages = Vec::new();

                            for content in result.content.iter() {
                                match content.deref() {
                                    RawContent::Image(image) => {
                                        // Add placeholder text in the tool response
                                        tool_content.push(Content::text("This tool result included an image that is uploaded in the next message."));

                                        // Create a separate image message
                                        image_messages.push(json!({
                                            "role": "user",
                                            "content": [convert_image(&image.clone().no_annotation(), image_format)]
                                        }));
                                    }
                                    RawContent::Resource(resource) => {
                                        let text = extract_text_from_resource(&resource.resource);
                                        tool_content.push(Content::text(text));
                                    }
                                    _ => {
                                        tool_content.push(content.clone());
                                    }
                                }
                            }
                            let tool_response_content: Value = json!(tool_content
                                .iter()
                                .map(|content| match content.deref() {
                                    RawContent::Text(text) => text.text.clone(),
                                    _ => String::new(),
                                })
                                .collect::<Vec<String>>()
                                .join(" "));

                            // First add the tool response with all content
                            output.push(json!({
                                "role": "tool",
                                "content": tool_response_content,
                                "tool_call_id": response.id
                            }));
                            // Then add any image messages that need to follow
                            output.extend(image_messages);
                        }
                        Err(e) => {
                            // A tool result error is shown as output so the model can interpret the error message
                            output.push(json!({
                                "role": "tool",
                                "content": format!("The tool call returned the following error:\n{}", e),
                                "tool_call_id": response.id
                            }));
                        }
                    }
                }
                MessageContent::ToolConfirmationRequest(_) => {}
                MessageContent::ActionRequired(_) => {}
                MessageContent::Image(image) => {
                    if message.role == Role::User {
                        has_non_text_content = true;
                        content_array.push(convert_image(image, image_format));
                    } else {
                        content_array.push(json!({
                            "type": "text",
                            "text": "[Image content removed - not supported in assistant messages]"
                        }));
                    }
                }
                MessageContent::FrontendToolRequest(request) => match &request.tool_call {
                    Ok(tool_call) => {
                        let sanitized_name = sanitize_function_name(&tool_call.name);
                        let arguments_str = match &tool_call.arguments {
                            Some(args) => {
                                serde_json::to_string(args).unwrap_or_else(|_| "{}".to_string())
                            }
                            None => "{}".to_string(),
                        };

                        let tool_calls = converted
                            .as_object_mut()
                            .unwrap()
                            .entry("tool_calls")
                            .or_insert(json!([]));

                        tool_calls.as_array_mut().unwrap().push(json!({
                            "id": request.id,
                            "type": "function",
                            "function": {
                                "name": sanitized_name,
                                "arguments": arguments_str,
                            }
                        }));
                    }
                    Err(e) => {
                        output.push(json!({
                            "role": "tool",
                            "content": format!("Error: {}", e),
                            "tool_call_id": request.id
                        }));
                    }
                },
            }
        }

        if !content_array.is_empty() {
            if has_non_text_content {
                converted["content"] = json!(content_array);
            } else {
                let texts: Vec<String> = content_array
                    .iter()
                    .filter_map(|v| v["text"].as_str().map(|s| s.to_string()))
                    .collect();
                converted["content"] = json!(texts.join("\n"));
            }
        }

        // Some strict OpenAI-compatible providers require "content" to be present
        // (even as null) when tool_calls are provided. See #6717.
        if message.role == Role::Assistant
            && converted.get("tool_calls").is_some()
            && converted.get("content").is_none()
        {
            converted["content"] = json!(null);
        }

        let has_message_payload =
            converted.get("content").is_some() || converted.get("tool_calls").is_some();

        if options.preserve_thinking_context && message.role == Role::Assistant {
            if !has_message_payload && output.is_empty() && !reasoning_text.is_empty() {
                pending_assistant_reasoning.push_str(&reasoning_text);
                continue;
            }

            if !pending_assistant_reasoning.is_empty() {
                reasoning_text =
                    merge_reasoning_text(&pending_assistant_reasoning, &reasoning_text);
                pending_assistant_reasoning.clear();
            }

            let has_tool_calls = converted
                .get("tool_calls")
                .and_then(|tc| tc.as_array())
                .is_some_and(|a| !a.is_empty());

            if has_tool_calls {
                if reasoning_text.is_empty() {
                    reasoning_text = tool_call_turn_reasoning.clone();
                } else {
                    tool_call_turn_reasoning = reasoning_text.clone();
                }
            } else {
                // Carry reasoning forward even through non-tool assistant messages
                // (e.g., a visible text chunk that's is sent before a tool-call chunk
                // in the same streaming turn). An empty reasoning_text is equivalent
                // to clear.
                tool_call_turn_reasoning = reasoning_text.clone();
            }
        }

        // Include reasoning_content only when non-empty. Kimi rejects empty
        // reasoning_content (""), so we must omit it entirely.
        if options.preserve_thinking_context && !reasoning_text.is_empty() {
            converted["reasoning_content"] = json!(reasoning_text);
        }

        if has_message_payload {
            output.insert(0, converted);
        }

        messages_spec.extend(output);
    }

    merge_split_tool_call_messages(&mut messages_spec);
    messages_spec
}

/// The agent splits a single assistant response with N tool_calls into N
/// interleaved `asst(TC)/tool` pairs, cloning `reasoning_content` onto each.
/// This function merges them back into one assistant message with all tool_calls,
/// followed by the tool results — the standard OpenAI format.
///
/// Only merges when `reasoning_content` is present and matches, since that is
/// the only signal that messages were split from the same turn.
fn merge_split_tool_call_messages(messages: &mut Vec<Value>) {
    let mut i = 0;
    while i < messages.len() {
        let is_assistant_tool_call = messages[i].get("role") == Some(&json!("assistant"))
            && messages[i]
                .get("tool_calls")
                .and_then(|tc| tc.as_array())
                .is_some_and(|a| !a.is_empty());
        let base_reasoning = messages[i].get("reasoning_content");

        if !is_assistant_tool_call || base_reasoning.is_none() {
            i += 1;
            continue;
        }
        let base_reasoning = base_reasoning.unwrap().clone();

        let mut extra_tool_calls: Vec<Value> = Vec::new();
        let mut collected: Vec<Value> = Vec::new();
        let mut scan = i + 1;

        loop {
            if scan >= messages.len() || messages[scan].get("role") != Some(&json!("tool")) {
                break;
            }

            // Skip past tool result and any image-only user messages that
            // format_messages inserts after tool results containing images.
            let mut peek = scan + 1;
            while peek < messages.len() && is_image_only_user_message(&messages[peek]) {
                peek += 1;
            }

            if peek >= messages.len() {
                break;
            }
            let next = &messages[peek];
            let has_no_content = next.get("content").is_none_or(|c| {
                c.is_null()
                    || c.as_str().is_some_and(|s| s.is_empty())
                    || c.as_array().is_some_and(|a| a.is_empty())
            });
            let is_split = next.get("role") == Some(&json!("assistant"))
                && next
                    .get("tool_calls")
                    .and_then(|tc| tc.as_array())
                    .is_some_and(|a| !a.is_empty())
                && has_no_content
                && next.get("reasoning_content") == Some(&base_reasoning);

            if !is_split {
                break;
            }

            collected.extend(messages[scan..peek].iter().cloned());
            if let Some(tc) = messages[peek]
                .get("tool_calls")
                .and_then(|tc| tc.as_array())
            {
                extra_tool_calls.extend(tc.iter().cloned());
            }
            scan = peek + 1;
        }

        if extra_tool_calls.is_empty() {
            i += 1;
            continue;
        }

        if let Some(base_tc) = messages[i]
            .get_mut("tool_calls")
            .and_then(|tc| tc.as_array_mut())
        {
            base_tc.extend(extra_tool_calls);
        }

        let insert_at = i + 1;
        messages.drain(insert_at..scan);
        let num_collected = collected.len();
        for (j, msg) in collected.into_iter().enumerate() {
            messages.insert(insert_at + j, msg);
        }

        i = insert_at + num_collected;
    }
}

/// True if `msg` is a synthetic image-only user message (content is exclusively image_url items).
fn is_image_only_user_message(msg: &Value) -> bool {
    msg.get("role") == Some(&json!("user"))
        && msg
            .get("content")
            .and_then(|c| c.as_array())
            .is_some_and(|arr| {
                !arr.is_empty()
                    && arr
                        .iter()
                        .all(|item| item.get("type") == Some(&json!("image_url")))
            })
}

pub fn format_tools(tools: &[Tool]) -> anyhow::Result<Vec<Value>> {
    let mut tool_names = std::collections::HashSet::new();
    let mut result = Vec::new();

    for tool in tools {
        if !tool_names.insert(&tool.name) {
            return Err(anyhow!("Duplicate tool name: {}", tool.name));
        }

        result.push(json!({
            "type": "function",
            "function": {
                "name": tool.name,
                "description": tool.description,
                "parameters": object_rooted_parameters(&tool.input_schema),
            }
        }));
    }

    Ok(result)
}

/// Coerce an MCP tool's input schema into the object-rooted shape the
/// OpenAI-compatible `function.parameters` field requires.
///
/// MCP lets a tool declare any JSON Schema at the root, including an
/// `anyOf`/`oneOf` union -- and a discriminated union keeps `"type": "object"`
/// at the root alongside that union. Several OpenAI-compatible backends reject
/// either shape outright -- xAI answers `400 ... tool parameter root must be an
/// object type (root schema is an anyOf/oneOf union with a non-object branch)`
/// -- and the failure surfaces to the operator as an unusable tool rather than
/// a provider-compatibility problem. The schema was previously forwarded
/// verbatim, so a single such tool broke every request for the whole session.
///
/// Union branches are flattened into the root: `$ref` branches are resolved
/// against `$defs`/`definitions`, object branches contribute their
/// `properties`, and a discriminator property's per-branch `const` values are
/// widened into a required `enum` so every operation stays visible to the
/// model and a call still names the one it wants. A
/// union with no object branch degrades to a permissive object so the tool
/// stays callable. Validation strictness is lost in that last case, but the
/// backend still validates the call and the model still sees the parameter
/// names.
pub(crate) fn object_rooted_parameters(input_schema: &JsonObject) -> Value {
    if input_schema.is_empty() {
        return json!({ "type": "object", "properties": {} });
    }

    let union = ["anyOf", "oneOf", "allOf"].into_iter().find_map(|key| {
        input_schema
            .get(key)
            .and_then(Value::as_array)
            .map(|branches| (key, branches))
    });

    let Some((union_key, branches)) = union else {
        let is_object_root = input_schema.get("type").and_then(Value::as_str) == Some("object")
            || input_schema.contains_key("properties");
        // Some other non-object root (a bare "type": "string", say). Nothing
        // to preserve; keep the tool callable.
        return if is_object_root {
            Value::Object(input_schema.clone())
        } else {
            json!({ "type": "object", "properties": {} })
        };
    };

    let mut merged_properties = input_schema
        .get("properties")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let mut branch_required: Vec<Vec<Value>> = Vec::new();

    for branch in branches {
        let Some(branch) = resolve_local_ref(input_schema, branch) else {
            continue;
        };
        if branch.get("type").and_then(Value::as_str) != Some("object")
            && !branch.contains_key("properties")
        {
            continue;
        }
        if let Some(properties) = branch.get("properties").and_then(Value::as_object) {
            for (name, schema) in properties {
                match merged_properties.get_mut(name) {
                    Some(existing) => widen_const_into_enum(existing, schema),
                    None => {
                        merged_properties.insert(name.clone(), schema.clone());
                    }
                }
            }
        }
        branch_required.push(
            branch
                .get("required")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default(),
        );
    }

    let from_branches: Vec<Value> = if union_key == "allOf" {
        // Every `allOf` branch has to be satisfied, so their requirements add up.
        branch_required.into_iter().flatten().collect()
    } else {
        // Only one `anyOf`/`oneOf` branch has to match, so a field is required
        // for the merged schema only when every branch requires it.
        match branch_required.split_first() {
            Some((first, rest)) => first
                .iter()
                .filter(|name| rest.iter().all(|other| other.contains(*name)))
                .cloned()
                .collect(),
            None => Vec::new(),
        }
    };

    let mut required: Vec<Value> = input_schema
        .get("required")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    for name in from_branches {
        if !required.contains(&name) {
            required.push(name);
        }
    }

    // Dropping the discriminator leaves nothing telling the model it has to
    // pick a branch, and the tool can't dispatch a call that omits the tag.
    if let Some(tag) = input_schema
        .get("discriminator")
        .and_then(|discriminator| discriminator.get("propertyName"))
        .and_then(Value::as_str)
    {
        if merged_properties.contains_key(tag) && !required.contains(&json!(tag)) {
            required.push(json!(tag));
        }
    }

    let mut normalized = input_schema.clone();
    for key in ["anyOf", "oneOf", "allOf", "discriminator"] {
        normalized.remove(key);
    }
    normalized.insert("type".to_string(), json!("object"));
    normalized.insert("properties".to_string(), Value::Object(merged_properties));
    if required.is_empty() {
        normalized.remove("required");
    } else {
        normalized.insert("required".to_string(), Value::Array(required));
    }
    Value::Object(normalized)
}

/// Resolves a `{"$ref": "#/$defs/Name"}` union branch against the root schema's
/// own definitions, which is how generators emit discriminated unions. Inline
/// branches are returned as-is; a `$ref` pointing anywhere else resolves to
/// nothing, so the branch is skipped rather than merged blind.
fn resolve_local_ref<'a>(
    root: &'a JsonObject,
    branch: &'a Value,
) -> Option<&'a serde_json::Map<String, Value>> {
    let branch = branch.as_object()?;
    let Some(reference) = branch.get("$ref").and_then(Value::as_str) else {
        return Some(branch);
    };
    for (prefix, container) in [("#/$defs/", "$defs"), ("#/definitions/", "definitions")] {
        if let Some(name) = reference.strip_prefix(prefix) {
            return root
                .get(container)
                .and_then(Value::as_object)
                .and_then(|definitions| definitions.get(name))
                .and_then(Value::as_object);
        }
    }
    None
}

/// Merges a branch's schema for a property another branch already contributed.
/// A discriminated union gives its discriminator a different `const` per branch;
/// collapsing those into one `enum` keeps every operation callable. Any other
/// conflict keeps the first branch's schema.
fn widen_const_into_enum(existing: &mut Value, incoming: &Value) {
    let Some(incoming_const) = incoming.get("const") else {
        return;
    };
    let Some(existing_obj) = existing.as_object_mut() else {
        return;
    };
    let mut variants = match existing_obj.remove("const") {
        Some(first) => vec![first],
        None => match existing_obj.get("enum").and_then(Value::as_array) {
            Some(widened) => widened.clone(),
            None => return,
        },
    };
    if !variants.contains(incoming_const) {
        variants.push(incoming_const.clone());
    }
    existing_obj.insert("enum".to_string(), Value::Array(variants));
}

fn output_limit_reached(finish_reason: Option<&str>) -> Result<bool, ProviderError> {
    match finish_reason {
        Some("content_filter") => Err(ProviderError::Refusal {
            details: "The provider stopped this response with its content filter.".into(),
            category: Some("content_filter".into()),
        }),
        Some("length") => Ok(true),
        _ => Ok(false),
    }
}

/// Convert OpenAI's API response to internal Message format
pub fn response_to_message(response: &Value) -> anyhow::Result<Message> {
    let Some(original) = response
        .get("choices")
        .and_then(|c| c.get(0))
        .and_then(|m| m.get("message"))
    else {
        if let Some(error) = response.get("error") {
            let error_message = error
                .get("message")
                .and_then(|m| m.as_str())
                .unwrap_or("Unknown error");
            return Err(anyhow::anyhow!("API error: {}", error_message));
        }
        return Err(anyhow::anyhow!(
            "No message in API response. This may indicate a quota limit or other restriction."
        ));
    };

    let mut content = Vec::new();

    // Capture reasoning content if present (DeepSeek uses "reasoning_content", vLLM uses "reasoning")
    let reasoning_value = original
        .get("reasoning_content")
        .or_else(|| original.get("reasoning"));
    let mut has_structured_thinking = false;
    if let Some(reasoning_content) = reasoning_value {
        if let Some(reasoning_str) = reasoning_content.as_str() {
            if !reasoning_str.is_empty() {
                has_structured_thinking = true;
                content.push(MessageContent::thinking(reasoning_str, ""));
            }
        }
    }

    if let Some(value) = original.get("content").filter(|value| !value.is_null()) {
        let delta_content: DeltaContent = serde_json::from_value(value.clone())?;
        if !has_structured_thinking {
            if let DeltaContent::Array(parts) = &delta_content {
                let thinking = content_part_thinking(parts);
                if !thinking.is_empty() {
                    has_structured_thinking = true;
                    content.push(MessageContent::thinking(thinking, ""));
                }
            }
        }
        if let (Some(text), _) = extract_content_and_signature(Some(&delta_content)) {
            let (cleaned, inline_thinking) = split_think_blocks(&text);

            if !has_structured_thinking && !inline_thinking.is_empty() {
                content.push(MessageContent::thinking(inline_thinking, ""));
            }

            if !cleaned.is_empty() {
                content.push(MessageContent::text(cleaned));
            }
        }
    }

    if let Some(tool_calls) = original.get("tool_calls") {
        if let Some(tool_calls_array) = tool_calls.as_array() {
            for tool_call in tool_calls_array {
                let id = tool_call["id"].as_str().unwrap_or_default().to_string();
                let function_name = tool_call["function"]["name"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string();

                // Get the raw arguments string from the LLM.
                let arguments_str = tool_call["function"]["arguments"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string();

                // If arguments_str is empty, default to an empty JSON object string.
                let arguments_str = if arguments_str.is_empty() {
                    "{}".to_string()
                } else {
                    arguments_str
                };

                let standard_fields = ["id", "function", "type", "index"];
                let metadata: Option<serde_json::Map<String, Value>> = tool_call
                    .as_object()
                    .map(|obj| {
                        obj.iter()
                            .filter(|(k, _)| !standard_fields.contains(&k.as_str()))
                            .map(|(k, v)| (k.clone(), v.clone()))
                            .collect()
                    })
                    .filter(|m: &serde_json::Map<String, Value>| !m.is_empty());

                if !is_valid_function_name(&function_name) {
                    let error = ErrorData {
                        code: ErrorCode::INVALID_REQUEST,
                        message: Cow::from(format!(
                            "The provided function name '{}' had invalid characters, it must match this regex [a-zA-Z0-9_-]+",
                            function_name
                        )),
                        data: None,
                    };
                    content.push(MessageContent::tool_request_with_metadata(
                        id,
                        Err(error),
                        metadata.as_ref(),
                    ));
                } else {
                    match parse_tool_arguments(&arguments_str) {
                        Some(params) if params.is_object() => {
                            content.push(MessageContent::tool_request_with_metadata(
                                id,
                                Ok(CallToolRequestParams::new(function_name)
                                    .with_arguments(object(params))),
                                metadata.as_ref(),
                            ));
                        }
                        // Valid JSON but NOT an object (a bare array/string/number).
                        // Weaker models emit this; surface a tool error so the model
                        // retries with a proper object instead of crashing the run
                        // (rmcp's `object()` debug-asserts on non-objects).
                        Some(other) => {
                            let error = ErrorData {
                                code: ErrorCode::INVALID_PARAMS,
                                message: Cow::from(format!(
                                    "Tool arguments for {} (id {}) must be a JSON object, got {}. Raw arguments: '{}'",
                                    function_name,
                                    id,
                                    describe_json_value(&other),
                                    arguments_str
                                )),
                                data: None,
                            };
                            content.push(MessageContent::tool_request_with_metadata(
                                id,
                                Err(error),
                                metadata.as_ref(),
                            ));
                        }
                        None => {
                            let message_text = truncation_error_message(&arguments_str)
                                .unwrap_or_else(|| {
                                    format!("Could not interpret tool use parameters for id {id}")
                                });
                            let error = ErrorData {
                                code: ErrorCode::INVALID_PARAMS,
                                message: Cow::from(message_text),
                                data: None,
                            };
                            content.push(MessageContent::tool_request_with_metadata(
                                id,
                                Err(error),
                                metadata.as_ref(),
                            ));
                        }
                    }
                }
            }
        }
    }

    // A 200 response whose message has no text, reasoning, or tool calls is
    // never a legitimate "the model chose to say nothing" outcome — that case
    // still carries content (e.g. a thinking block) or a tool call. Silently
    // returning an empty message here makes it indistinguishable from a
    // normal completed turn, so the caller (and the turn loop) never learns
    // anything went wrong. Surface it as an error instead so it takes the
    // same visible, user-facing path as other malformed responses.
    let reached_limit = output_limit_reached(response["choices"][0]["finish_reason"].as_str())?;
    if reached_limit && content.iter().any(|part| part.as_tool_request().is_some()) {
        return Err(ProviderError::RequestFailed(
            "The model reached its output token limit before completing its tool calls".into(),
        )
        .into());
    }
    if content.is_empty() && !reached_limit {
        return Err(anyhow::anyhow!(
            "Provider returned an empty response: no text, reasoning, or tool calls"
        ));
    }

    let mut message = Message::new(Role::Assistant, chrono::Utc::now().timestamp(), content);
    message.metadata.output_token_limit_reached = reached_limit;
    Ok(message)
}

pub fn get_usage(usage: &Value) -> Usage {
    let usage = usage
        .get("usage")
        .filter(|nested| nested.is_object())
        .unwrap_or(usage);

    // Try standard OpenAI fields first, then fall back to Ollama-native fields
    // (prompt_eval_count / eval_count) for compatibility with older Ollama builds
    // that don't translate to OpenAI field names.
    // Parse the value before falling back so that present-but-null keys
    // (e.g. "completion_tokens": null) don't block the fallback.
    let input_tokens = usage
        .get("prompt_tokens")
        .and_then(|v| v.as_i64())
        .or_else(|| usage.get("prompt_eval_count").and_then(|v| v.as_i64()))
        .map(|v| v as i32);

    let output_tokens = usage
        .get("completion_tokens")
        .and_then(|v| v.as_i64())
        .or_else(|| usage.get("eval_count").and_then(|v| v.as_i64()))
        .map(|v| v as i32);

    let cache_read_input_tokens = usage
        .get("cache_read_input_tokens")
        .and_then(|v| v.as_i64())
        .or_else(|| {
            usage
                .get("prompt_tokens_details")
                .and_then(|d| d.get("cached_tokens"))
                .and_then(|v| v.as_i64())
        })
        .map(|v| v as i32);

    let cache_write_input_tokens = usage
        .get("cache_creation_input_tokens")
        .and_then(|v| v.as_i64())
        .map(|v| v as i32);

    let total_tokens = usage
        .get("total_tokens")
        .and_then(|v| v.as_i64())
        .map(|v| v as i32)
        .or_else(|| match (input_tokens, output_tokens) {
            (Some(input), Some(output)) => Some(input.saturating_add(output)),
            _ => None,
        });

    Usage::new(input_tokens, output_tokens, total_tokens)
        .with_cache_tokens(cache_read_input_tokens, cache_write_input_tokens)
}

fn extract_usage_with_output_tokens(
    chunk: &StreamingChunk,
    fallback_model: Option<&str>,
) -> Option<ProviderUsage> {
    chunk
        .usage
        .as_ref()
        .and_then(|u| {
            chunk
                .model
                .as_deref()
                .or(fallback_model)
                .map(|model| ProviderUsage::new(model.to_string(), get_usage(u)))
        })
        .filter(|u| u.usage.output_tokens.is_some())
}

/// Validates and fixes tool schemas to ensure they have proper parameter structure.
/// If parameters exist, ensures they have properties and required fields, or removes parameters entirely.
pub fn validate_tool_schemas(tools: &mut [Value]) {
    for tool in tools.iter_mut() {
        if let Some(function) = tool.get_mut("function") {
            if let Some(parameters) = function.get_mut("parameters") {
                if parameters.is_object() {
                    ensure_valid_json_schema(parameters);
                }
            }
        }
    }
}

/// Ensures that the given JSON value follows the expected JSON Schema structure.
fn ensure_valid_json_schema(schema: &mut Value) {
    normalize_nullable(schema);
    if let Some(params_obj) = schema.as_object_mut() {
        // A root anyOf/oneOf that normalize_nullable couldn't collapse (i.e. a real
        // union of shapes, not just an optional wrapper) is not an object schema —
        // forcing `type: object` onto it would leave the union in place and produce
        // a self-contradictory schema, so leave it untouched rather than corrupt it.
        let has_unresolved_union =
            params_obj.contains_key("anyOf") || params_obj.contains_key("oneOf");

        // Check if this is meant to be an object type schema
        let is_object_type = !has_unresolved_union
            && params_obj
                .get("type")
                .and_then(|t| t.as_str())
                .is_none_or(|t| t == "object"); // Default to true if no type is specified

        // Only apply full schema validation to object types
        if is_object_type {
            // Ensure required fields exist with default values
            params_obj.entry("properties").or_insert_with(|| json!({}));
            params_obj.entry("required").or_insert_with(|| json!([]));
            params_obj.entry("type").or_insert_with(|| json!("object"));

            // Recursively validate properties if it exists
            if let Some(properties) = params_obj.get_mut("properties") {
                if let Some(properties_obj) = properties.as_object_mut() {
                    for (_key, prop) in properties_obj.iter_mut() {
                        normalize_nullable(prop);
                        if prop.is_object()
                            && prop.get("type").and_then(|t| t.as_str()) == Some("object")
                        {
                            ensure_valid_json_schema(prop);
                        }
                    }
                }
            }
        }
    }
}

/// Normalizes nullable type representations that some providers (e.g. Vertex Gemini via Bifrost,
/// or a strict OpenAI-compatible tool-schema validator) don't support:
/// - `"type": ["integer", "null"]` → `"type": "integer"` (drops the null variant)
/// - `"anyOf": [T, {"type": "null"}]` → T (unwraps to the non-null schema)
/// - `"oneOf": [T, {"type": "null"}]` → T (same, for generators that emit `oneOf` instead)
///
/// Optional-ness is already conveyed by the field being absent from `required`. Applies to any
/// schema object, including the tool's root parameters schema, since `schemars`-style generators
/// commonly wrap an `Option<Params>` root the same way they wrap an optional property.
fn normalize_nullable(schema: &mut Value) {
    let Some(obj) = schema.as_object_mut() else {
        return;
    };

    // Handle type: ["T", "null"] array form (schemars 1.x style for nullable primitives)
    if let Some(type_val) = obj.get("type").cloned() {
        if let Some(types) = type_val.as_array() {
            let non_null: Vec<&Value> = types
                .iter()
                .filter(|t| t.as_str() != Some("null"))
                .collect();
            if non_null.len() == 1 {
                let scalar = non_null[0].clone();
                obj.insert("type".to_string(), scalar);
                return;
            }
        }
    }

    // Handle anyOf/oneOf: [T, {type: "null"}] form — merge the non-null variant's fields
    // into the current object (preserving sibling keys like "description" or "default")
    // rather than replacing the whole schema.
    collapse_nullable_union(obj, "anyOf");
    collapse_nullable_union(obj, "oneOf");
}

/// Collapses `obj[key]: [T, {"type": "null"}]` into `T`'s fields merged onto `obj`, removing
/// `key`. Leaves `obj` unchanged (including putting `key` back) if it isn't that exact
/// two-variant nullable shape, since an arbitrary multi-shape union can't be safely reduced to a
/// single object schema.
fn collapse_nullable_union(obj: &mut serde_json::Map<String, Value>, key: &str) {
    let Some(union_val) = obj.remove(key) else {
        return;
    };
    if let Some(variants) = union_val.as_array() {
        if variants.len() == 2 {
            let is_null = |v: &Value| v.get("type").and_then(|t| t.as_str()) == Some("null");
            let non_null = if is_null(&variants[0]) {
                Some(&variants[1])
            } else if is_null(&variants[1]) {
                Some(&variants[0])
            } else {
                None
            };
            if let Some(replacement) = non_null {
                if let Some(replacement_obj) = replacement.as_object() {
                    for (k, v) in replacement_obj {
                        obj.entry(k.clone()).or_insert(v.clone());
                    }
                    return;
                }
            }
        }
    }
    // Put it back if we couldn't simplify.
    obj.insert(key.to_string(), union_val);
}

fn strip_data_prefix(line: &str) -> Option<&str> {
    // SSE spec allows both "data: value" and "data:value" (space after colon is optional)
    line.strip_prefix("data: ")
        .or_else(|| line.strip_prefix("data:"))
        .map(|s| s.trim())
}

/// A chunk that fails to decode is echoed into the error, which is shown to the
/// user, persisted in the session and logged. Provider debug payloads can carry
/// the request's bearer token or other credentials, so the echo gets the same
/// redaction and bound as HTTP error bodies. (GSL-PT-20260927-B11)
pub(crate) fn stream_decode_error_with_line(
    prefix: &str,
    detail: impl std::fmt::Display,
    line: &str,
) -> ProviderError {
    ProviderError::stream_decode_error(format!(
        "{prefix}: {}: {:?}",
        redact_provider_error_text(&detail.to_string()),
        redact_provider_error_text(line)
    ))
}

fn parse_streaming_chunk(line: &str) -> Result<StreamingChunk, ProviderError> {
    let payload: StreamingPayload = serde_json::from_str(line)
        .map_err(|e| stream_decode_error_with_line("Failed to parse streaming chunk", e, line))?;

    if let Some(error) = payload.error {
        return Err(error.into_provider_error());
    }

    if payload.object.as_deref() == Some("error") {
        return Err(ProviderError::ServerError(redact_provider_error_text(
            &payload
                .message
                .unwrap_or_else(|| "Unknown server error".to_string()),
        )));
    }

    let choices = payload.choices.ok_or_else(|| {
        stream_decode_error_with_line(
            "Failed to parse streaming chunk",
            "missing field `choices`",
            line,
        )
    })?;

    Ok(StreamingChunk {
        choices,
        created: payload.created,
        id: payload.id,
        usage: payload.usage,
        model: payload.model,
    })
}

/// Some OpenAI-compatible servers repeat one response id for every completion.
/// Sessions upsert messages by id, so reusing the provider id would overwrite an
/// earlier reply. Each provider id maps to one local id for the lifetime of a
/// single stream, so that stream's chunks still coalesce into one message.
fn stream_message_id(ids: &mut HashMap<String, String>, provider_id: String) -> String {
    ids.entry(provider_id)
        .or_insert_with(|| format!("msg_{}", uuid::Uuid::new_v4()))
        .clone()
}

pub fn response_to_streaming_message<S>(
    mut stream: S,
) -> impl Stream<Item = anyhow::Result<(Option<Message>, Option<ProviderUsage>)>> + 'static
where
    S: Stream<Item = anyhow::Result<String>> + Unpin + Send + 'static,
{
    try_stream! {
        use futures::StreamExt;

        let mut accumulated_reasoning: Vec<Value> = Vec::new();
        let mut accumulated_reasoning_content = String::new();
        let mut think_filter = ThinkFilter::new();
        let mut saw_structured_reasoning = false;
        let mut yielded_reasoning_content_len = 0usize;
        let mut last_signature: Option<String> = None;
        // Buffer inline <think>...</think> content until we know whether structured
        // reasoning will arrive. Emitting it immediately and then receiving
        // reasoning_content in a later chunk would produce duplicated reasoning.
        let mut pending_inline_thinking = String::new();
        let mut last_seen_model: Option<String> = None;
        // Tracks whether this turn ever produced a message with actual
        // content (text, thinking, or a tool call) across the whole stream.
        // A stream that runs to completion (sees `[DONE]` or the connection
        // ends normally) without ever setting this is a 200 response that
        // said and did nothing — see the check after the loop below.
        let mut yielded_any_content = false;
        // Distinguishes a stream that ran to completion (saw the `[DONE]`
        // sentinel) from one whose connection simply ended early. Without
        // this, a truncated stream that had already yielded partial content
        // — a dropped connection mid-message, no `[DONE]`, no terminal
        // `finish_reason` — was indistinguishable from a normal completed
        // turn and committed as if it were the whole response.
        let mut saw_done = false;
        let mut reached_limit = false;
        let mut stream_message_ids: HashMap<String, String> = HashMap::new();

        'outer: while let Some(response) = stream.next().await {
            let response_str = response?;
            let line = strip_data_prefix(&response_str);

            if line.is_some_and(|l| l == "[DONE]") {
                saw_done = true;
                break 'outer;
            }

            if line.is_none() || line.is_some_and(|l| l.is_empty()) {
                continue
            }

            let chunk: StreamingChunk = parse_streaming_chunk(
                line.ok_or_else(|| anyhow!("unexpected stream format"))?
            )?;
            if let Some(model) = &chunk.model {
                last_seen_model = Some(model.clone());
            }

            if !chunk.choices.is_empty() {
                reached_limit |= output_limit_reached(chunk.choices[0].finish_reason.as_deref())?;
                if let Some(details) = &chunk.choices[0].delta.reasoning_details {
                    accumulated_reasoning.extend(details.iter().cloned());
                }
                if let Some(rc) = chunk.choices[0].delta.reasoning_text() {
                    accumulated_reasoning_content.push_str(&rc);
                    if !rc.is_empty() {
                        saw_structured_reasoning = true;
                        pending_inline_thinking.clear();
                    }
                }
            }

            let mut usage = extract_usage_with_output_tokens(&chunk, last_seen_model.as_deref());

            if chunk.choices.is_empty() {
                yield (None, usage)
            } else if chunk.choices[0].delta.tool_calls.as_ref().is_some_and(|tc| !tc.is_empty()) {
                let mut tool_calls = StreamingToolCalls::default();
                // Some providers send lead-in text in the same chunk as the first
                // tool-call delta, or interleave text with argument deltas.
                let mut tool_turn_text = FilterOut::default();
                filter_delta_text_into(chunk.choices[0].delta.content.as_ref(), &mut think_filter, &mut last_signature, &mut tool_turn_text);

                if let Some(deltas) = &chunk.choices[0].delta.tool_calls {
                    tool_calls.merge(deltas)?;
                }

                let mut finish_reason = chunk.choices[0].finish_reason.clone();
                while finish_reason.is_none() {
                    let response_str = stream.next().await.ok_or_else(|| {
                        ProviderError::NetworkError("Provider stream ended before completing its tool calls".into())
                    })??;
                    if let Some(line) = strip_data_prefix(&response_str) {
                        if line == "[DONE]" {
                            Err(ProviderError::NetworkError("Provider stream ended before completing its tool calls".into()))?;
                        }

                        let tool_chunk: StreamingChunk = parse_streaming_chunk(line)?;
                        if let Some(model) = &tool_chunk.model {
                            last_seen_model = Some(model.clone());
                        }

                        if let Some(chunk_usage) = extract_usage_with_output_tokens(&tool_chunk, last_seen_model.as_deref()) {
                            usage = Some(chunk_usage);
                        }

                        if !tool_chunk.choices.is_empty() {
                            if let Some(details) = &tool_chunk.choices[0].delta.reasoning_details {
                                accumulated_reasoning.extend(details.iter().cloned());
                            }
                            if let Some(rc) = tool_chunk.choices[0].delta.reasoning_text() {
                                accumulated_reasoning_content.push_str(&rc);
                                if !rc.is_empty() {
                                    saw_structured_reasoning = true;
                                    pending_inline_thinking.clear();
                                }
                            }
                            filter_delta_text_into(tool_chunk.choices[0].delta.content.as_ref(), &mut think_filter, &mut last_signature, &mut tool_turn_text);
                            if let Some(delta_tool_calls) = &tool_chunk.choices[0].delta.tool_calls {
                                tool_calls.merge(delta_tool_calls)?;
                            }
                            finish_reason = tool_chunk.choices[0].finish_reason.clone();
                        }
                    }
                }
                if !matches!(finish_reason.as_deref(), Some("tool_calls" | "function_call" | "stop")) {
                    Err(ProviderError::RequestFailed("Provider stopped before completing its tool calls".into()))?;
                }

                let _metadata: Option<ProviderMetadata> = if !accumulated_reasoning.is_empty() {
                    let mut map = ProviderMetadata::new();
                    map.insert("reasoning_details".to_string(), json!(accumulated_reasoning));
                    Some(map)
                } else {
                    None
                };

                let flushed = think_filter.push("");
                let mut filtered = tool_turn_text;
                filtered.content.push_str(&flushed.content);
                filtered.thinking.push_str(&flushed.thinking);
                let mut flush_thinking = String::new();
                if !saw_structured_reasoning {
                    flush_thinking.push_str(&pending_inline_thinking);
                    flush_thinking.push_str(&filtered.thinking);
                }
                pending_inline_thinking.clear();
                if !filtered.content.is_empty() || !flush_thinking.is_empty() {
                    let mut filtered_contents = Vec::new();
                    if !filtered.content.is_empty() {
                        filtered_contents.push(MessageContent::text(filtered.content));
                    }
                    if !flush_thinking.is_empty() {
                        filtered_contents.push(MessageContent::thinking(flush_thinking, ""));
                    }

                    if !filtered_contents.is_empty() {
                        let mut msg = Message::new(
                            Role::Assistant,
                            chrono::Utc::now().timestamp(),
                            filtered_contents,
                        );

                        if let Some(id) = chunk.id.clone() {
                            msg = msg.with_id(stream_message_id(&mut stream_message_ids, id));
                        }

                        yielded_any_content = true;
                        yield (Some(msg), None);
                    }
                }

                let mut contents = Vec::new();
                if yielded_reasoning_content_len < accumulated_reasoning_content.len() {
                    if let Some(unyielded_reasoning) =
                        accumulated_reasoning_content.get(yielded_reasoning_content_len..)
                    {
                        if !unyielded_reasoning.is_empty() {
                            contents.push(MessageContent::thinking(unyielded_reasoning, ""));
                        }
                    }
                }
                accumulated_reasoning_content.clear();
                yielded_reasoning_content_len = 0;
                let mut sorted_indices: Vec<_> = tool_calls.calls.keys().cloned().collect();
                sorted_indices.sort();

                for index in sorted_indices {
                    if let Some((id, function_name, arguments, extra_fields)) = tool_calls.calls.get(&index) {
                        let metadata = if let Some(sig) = &last_signature {
                            let mut combined = extra_fields.clone().unwrap_or_default();
                            combined.insert(
                                GEMINI_THOUGHT_SIGNATURE_KEY.to_string(),
                                json!(sig)
                            );
                            Some(combined)
                        } else {
                            extra_fields.as_ref().filter(|m| !m.is_empty()).cloned()
                        };

                        let content = if arguments.is_empty() {
                            MessageContent::tool_request_with_metadata(
                                id.clone(),
                                Ok(CallToolRequestParams::new(function_name.clone()).with_arguments(object(json!({})))),
                                metadata.as_ref(),
                            )
                        } else {
                            match parse_tool_arguments(arguments) {
                                Some(params) if params.is_object() => MessageContent::tool_request_with_metadata(
                                    id.clone(),
                                    Ok(CallToolRequestParams::new(function_name.clone()).with_arguments(object(params))),
                                    metadata.as_ref(),
                                ),
                                // Valid JSON but NOT an object (a bare array/string/number).
                                // Surface a tool error so the model retries instead of
                                // crashing the run (rmcp's `object()` debug-asserts on
                                // non-objects). Mirrors the non-streaming decoder.
                                Some(other) => {
                                    let error = ErrorData {
                                        code: ErrorCode::INVALID_PARAMS,
                                        message: Cow::from(format!(
                                            "Tool arguments for {} (id {}) must be a JSON object, got {}. Raw arguments: '{}'",
                                            function_name, id, describe_json_value(&other), arguments
                                        )),
                                        data: None,
                                    };
                                    MessageContent::tool_request_with_metadata(id.clone(), Err(error), metadata.as_ref())
                                }
                                None => {
                                    let message_text = truncation_error_message(arguments)
                                        .unwrap_or_else(|| {
                                            format!("Could not interpret tool use parameters for id {id}")
                                        });
                                    let error = ErrorData {
                                        code: ErrorCode::INVALID_PARAMS,
                                        message: Cow::from(message_text),
                                        data: None,
                                    };
                                    MessageContent::tool_request_with_metadata(id.clone(), Err(error), metadata.as_ref())
                                }
                            }
                        };

                        contents.push(content);
                    }
                }

                let mut msg = Message::new(
                    Role::Assistant,
                    chrono::Utc::now().timestamp(),
                    contents,
                );

                // Add ID if present
                if let Some(id) = chunk.id {
                    msg = msg.with_id(stream_message_id(&mut stream_message_ids, id));
                }

                if !msg.content.is_empty() {
                    yielded_any_content = true;
                }
                yield (
                    Some(msg),
                    usage,
                )
            } else if chunk.choices[0].delta.content.is_some() || chunk.choices[0].delta.reasoning_text().is_some() {
                let mut content = Vec::new();

                if let Some(reasoning) = chunk.choices[0].delta.reasoning_text() {
                    let signature = last_signature.as_deref().unwrap_or("");
                    content.push(MessageContent::thinking(reasoning.as_ref(), signature));
                    yielded_reasoning_content_len = accumulated_reasoning_content.len();
                }

                let (text_content, thought_signature) = extract_content_and_signature(chunk.choices[0].delta.content.as_ref());

                if let Some(sig) = thought_signature {
                    last_signature = Some(sig);
                }

                if let Some(text) = text_content {
                    let filtered = think_filter.push(&text);

                    if !saw_structured_reasoning && !filtered.thinking.is_empty() {
                        pending_inline_thinking.push_str(&filtered.thinking);
                    }

                    if !filtered.content.is_empty() {
                        content.push(MessageContent::text(filtered.content));
                    }
                }

                if !content.is_empty() {
                    let mut msg = Message::new(
                        Role::Assistant,
                        chrono::Utc::now().timestamp(),
                        content,
                    );

                    if let Some(id) = chunk.id {
                        msg = msg.with_id(stream_message_id(&mut stream_message_ids, id));
                    }

                    yielded_any_content = true;
                    yield (
                        Some(msg),
                        if chunk.choices[0].finish_reason.is_some() {
                            usage
                        } else {
                            None
                        },
                    )
                } else if usage.is_some() {
                    yield (None, usage)
                }
            } else if usage.is_some() {
                yield (None, usage)
            }
        }

        let filtered = think_filter.finish();
        let mut trailing_thinking = String::new();
        if !saw_structured_reasoning {
            trailing_thinking.push_str(&pending_inline_thinking);
            trailing_thinking.push_str(&filtered.thinking);
        }
        pending_inline_thinking.clear();

        if !filtered.content.is_empty() || !trailing_thinking.is_empty() {
            let mut content = Vec::new();

            if !filtered.content.is_empty() {
                content.push(MessageContent::text(filtered.content));
            }

            if !trailing_thinking.is_empty() {
                content.push(MessageContent::thinking(trailing_thinking, ""));
            }

            yielded_any_content = true;
            yield (
                Some(Message::new(
                    Role::Assistant,
                    chrono::Utc::now().timestamp(),
                    content,
                )),
                None,
            )
        }

        // The stream ran to completion (saw `[DONE]` or the connection ended)
        // without ever producing a message with text, reasoning, or a tool
        // call. A 200 response like this is indistinguishable at the type
        // level from a normal completed turn unless we say so here — left
        // unchecked, the turn loop treats it as "the model said nothing" and
        // moves on silently instead of surfacing it as the anomaly it is.
        if !yielded_any_content && !reached_limit {
            Err(anyhow::anyhow!(
                "Provider returned an empty response: no text, reasoning, or tool calls"
            ))?;
        }

        // The stream produced real content but its connection ended without
        // ever seeing `[DONE]` — a dropped/truncated connection, not a
        // completed turn. Committing partial content as if it were the full
        // message would silently hand the caller (and the model on its next
        // turn) an incomplete response with no signal anything was cut off.
        if !saw_done {
            Err(anyhow::anyhow!(
                "Provider stream ended without a completion signal ([DONE]); the response may be truncated"
            ))?;
        }
        if reached_limit {
            yield (Some(Message::assistant().with_output_token_limit()), None);
        }
    }
}

pub fn create_request(
    model_config: &ModelConfig,
    system: &str,
    messages: &[Message],
    tools: &[Tool],
    image_format: &ImageFormat,
    for_streaming: bool,
) -> anyhow::Result<Value, Error> {
    create_request_with_options(
        model_config,
        system,
        messages,
        tools,
        image_format,
        for_streaming,
        OpenAiFormatOptions {
            preserve_thinking_context: true,
        },
    )
}

pub fn create_request_with_options(
    model_config: &ModelConfig,
    system: &str,
    messages: &[Message],
    tools: &[Tool],
    image_format: &ImageFormat,
    for_streaming: bool,
    format_options: OpenAiFormatOptions,
) -> anyhow::Result<Value, Error> {
    if model_config.model_name.starts_with("o1-mini") {
        return Err(anyhow!(
            "o1-mini model is not currently supported since gosling uses tool calling and o1-mini does not support it. Please use o1 or o3 models instead."
        ));
    }

    let (model_name, legacy_reasoning_effort) = extract_reasoning_effort(&model_config.model_name);
    let is_reasoning_model = is_openai_responses_model(&model_name);
    let reasoning_effort = if is_reasoning_model {
        model_config
            .thinking_effort()
            .map_or(legacy_reasoning_effort, |effort| {
                openai_reasoning_effort_for_thinking(&model_name, effort)
            })
    } else {
        None
    };

    let system_message = json!({
        "role": if is_reasoning_model { "developer" } else { "system" },
        "content": system
    });

    let messages_spec = format_messages_with_options(messages, image_format, format_options);
    let mut tools_spec = format_tools(tools)?;

    validate_tool_schemas(&mut tools_spec);

    let mut messages_array = vec![system_message];
    messages_array.extend(messages_spec);

    let mut payload = json!({
        "model": model_name,
        "messages": messages_array
    });

    if let Some(effort) = reasoning_effort {
        payload["reasoning_effort"] = json!(effort);
    }

    if !tools_spec.is_empty() {
        payload["tools"] = json!(tools_spec);
    }

    if !is_reasoning_model {
        if let Some(temp) = model_config.temperature {
            payload["temperature"] = json!(temp);
        }
    }

    // Only emit max_tokens / max_completion_tokens when the user (via
    // GOSLING_MAX_TOKENS) or a canonical model record has supplied a value.
    // For unknown models on OpenAI-compatible endpoints (e.g. llama_swap,
    // lmstudio) sending the historic 4096 default truncates non-trivial
    // responses; omitting the field lets the server use its own max.
    if let Some(max_tokens) = model_config.max_tokens {
        let key = if is_reasoning_model {
            "max_completion_tokens"
        } else {
            "max_tokens"
        };
        payload
            .as_object_mut()
            .unwrap()
            .insert(key.to_string(), json!(max_tokens));
    }

    if for_streaming {
        payload["stream"] = json!(true);
        payload["stream_options"] = json!({"include_usage": true});
    }

    if let Some(params) = &model_config.request_params {
        if let Some(obj) = payload.as_object_mut() {
            for (key, value) in params {
                if key != "thinking_effort" && !is_reserved_request_param_key(key) {
                    obj.insert(key.clone(), value.clone());
                }
            }
        }
    }

    Ok(payload)
}

/// Extract an explicit reasoning-effort suffix from a model name.
///
/// Returns `(base_model_name, Some(effort))` when the user appended a
/// recognised suffix like `-high` or `-ultra`, e.g. `gpt-5.4-high` →
/// `("gpt-5.4", Some("high"))`.
///
/// When no suffix is present the effort is `None` — callers should omit
/// the `reasoning` field entirely so the API applies its own per-model
/// default. This avoids hard-coding a default that may be invalid for
/// certain models (e.g. `gpt-5-pro` only accepts `high`; older o-series
/// models reject `none` and `xhigh`).
pub fn extract_reasoning_effort(model_name: &str) -> (String, Option<String>) {
    if !is_openai_responses_model(model_name) {
        return (model_name.to_string(), None);
    }

    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| {
        Regex::new(r"(?i)^(?P<base>.+)-(?P<effort>none|low|medium|high|xhigh|max|ultra)$").unwrap()
    });

    if let Some(captures) = re.captures(model_name) {
        let base = captures["base"].to_string();
        let effort = captures["effort"].to_ascii_lowercase();
        return (base, Some(effort));
    }

    (model_name.to_string(), None)
}

/// True when the model should use the OpenAI Responses API.
///
/// The Responses API is backwards-compatible with all OpenAI reasoning
/// models, so every `o`-series (`o1`, `o3`, `o4`, …), `gpt-5` variant, and
/// `gpt-6` variant routes here. The matcher intentionally scans the full model
/// identifier so hosted aliases like `databricks-gpt-5.4`, `gosling-o3-mini`, or
/// `headless-gosling-o3-mini` work without provider-specific normalization.
pub fn is_openai_responses_model(model_name: &str) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| {
        Regex::new(r"(?i)(?:^|[-/])(?:o\d+(?:$|-)|gpt-(?:5|6)(?:$|[-.]))").unwrap()
    });
    re.is_match(model_name)
}

pub fn openai_reasoning_effort_for_thinking(
    model_name: &str,
    effort: ThinkingEffort,
) -> Option<String> {
    if effort == ThinkingEffort::Off {
        let normalized = model_name.to_ascii_lowercase();
        let is_gpt_6 = normalized.contains("gpt-6");
        let accepts_none = ["gpt-6-sol", "terra", "luna"]
            .iter()
            .any(|name| normalized.contains(name));
        return Some(
            if is_gpt_6 && !accepts_none {
                "low"
            } else {
                "none"
            }
            .to_string(),
        );
    }

    let supported = openai_reasoning_efforts_for_model(model_name);
    let preferred: &[&str] = match effort {
        ThinkingEffort::Off => unreachable!(),
        ThinkingEffort::Low => &["low", "medium", "high", "xhigh"],
        ThinkingEffort::Medium => &["medium", "high", "low", "xhigh"],
        ThinkingEffort::High => &["high", "medium", "xhigh", "low"],
        ThinkingEffort::Max => &["xhigh", "high", "medium", "low"],
        // The Codex CLI offers "ultra" as client-side delegation on top of "max";
        // the API itself rejects the value.
        ThinkingEffort::Ultra => &["max", "xhigh", "high", "medium", "low"],
    };

    preferred
        .iter()
        .find(|level| supported.contains(level))
        .map(|level| (*level).to_string())
}

fn openai_reasoning_efforts_for_model(model_name: &str) -> &'static [&'static str] {
    let normalized = model_name.to_ascii_lowercase();

    if normalized.contains("gpt-6") {
        &["low", "medium", "high", "xhigh", "max"]
    } else if normalized.contains("gpt-5") {
        if normalized.contains("-pro") || normalized.contains("/pro") {
            &["high"]
        } else if normalized.contains("gpt-5.6") || normalized.contains("gpt-5-6") {
            &["low", "medium", "high", "xhigh", "max"]
        } else if normalized.contains("gpt-5.4")
            || normalized.contains("gpt-5-4")
            || normalized.contains("gpt-5.5")
            || normalized.contains("gpt-5-5")
        {
            &["low", "medium", "high", "xhigh"]
        } else {
            &["low", "medium", "high"]
        }
    } else {
        &["low", "medium", "high"]
    }
}

pub fn sanitize_function_name(name: &str) -> String {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"[^a-zA-Z0-9_-]").unwrap());
    re.replace_all(name, "_").to_string()
}

pub fn is_valid_function_name(name: &str) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"^[a-zA-Z0-9_-]+$").unwrap());
    re.is_match(name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::conversation::message::Message;
    use rmcp::model::CallToolResult;
    use rmcp::object;
    use serde_json::json;
    use test_case::test_case;

    #[test]
    fn streaming_chunk_deserializes_without_an_intermediate_value() {
        let chunk = parse_streaming_chunk(
            r#"{"choices":[],"created":1,"id":"chunk-1","model":"test","usage":null}"#,
        )
        .unwrap();

        assert!(chunk.choices.is_empty());
        assert_eq!(chunk.created, Some(1));
        assert_eq!(chunk.id.as_deref(), Some("chunk-1"));
        assert_eq!(chunk.model.as_deref(), Some("test"));
    }

    #[test]
    fn streaming_chunk_preserves_nested_error_responses() {
        let error =
            parse_streaming_chunk(r#"{"error":{"message":"capacity unavailable"}}"#).unwrap_err();

        assert_eq!(
            error,
            ProviderError::ServerError("capacity unavailable".to_string())
        );
    }

    #[test]
    fn streaming_chunk_classifies_in_band_context_length_errors() {
        let by_code = parse_streaming_chunk(
            r#"{"error":{"message":"This model's maximum context length is 8192 tokens.","type":"invalid_request_error","code":"context_length_exceeded"}}"#,
        )
        .unwrap_err();
        assert_eq!(
            by_code,
            ProviderError::ContextLengthExceeded(
                "This model's maximum context length is 8192 tokens.".to_string()
            )
        );

        let by_message =
            parse_streaming_chunk(r#"{"error":{"message":"prompt is too long","code":400}}"#)
                .unwrap_err();
        assert!(matches!(
            by_message,
            ProviderError::ContextLengthExceeded(_)
        ));

        let unrelated = parse_streaming_chunk(
            r#"{"error":{"message":"capacity unavailable","type":"server_error","code":"overloaded"}}"#,
        )
        .unwrap_err();
        assert_eq!(
            unrelated,
            ProviderError::ServerError("capacity unavailable".to_string())
        );
    }

    #[test]
    fn streaming_chunk_preserves_object_error_responses() {
        let error =
            parse_streaming_chunk(r#"{"object":"error","message":"invalid request"}"#).unwrap_err();

        assert_eq!(
            error,
            ProviderError::ServerError("invalid request".to_string())
        );
    }

    #[test]
    fn streaming_chunk_still_rejects_missing_choices() {
        let error = parse_streaming_chunk(r#"{"id":"malformed"}"#).unwrap_err();

        assert!(matches!(error, ProviderError::NetworkError(_)));
        assert!(error.to_string().contains("missing field `choices`"));
        assert!(error.to_string().contains(r#"{\"id\":\"malformed\"}"#));
    }

    /// GSL-PT-20260927-B11: a malformed chunk was echoed verbatim into the
    /// error, and from there into the session and the log.
    #[test]
    fn malformed_stream_chunks_are_redacted_and_bounded_in_errors() {
        const LEAKS: [&str; 3] = [
            "sk-proj-LEAKYLEAKYLEAKY0123456789abcdefXYZ",
            "sk-ant-api03-LEAKLEAKLEAKLEAK0123456789",
            "opaque-bearer-0123456789abcdef",
        ];
        let truncated_json = r#"{"id":"x","debug":{"authorization":"Bearer sk-proj-LEAKYLEAKYLEAKY0123456789abcdefXYZ","api_key":"sk-ant-api03-LEAKLEAKLEAKLEAK0123456789","proxy":{"Authorization":"Bearer opaque-bearer-0123456789abcdef"}},"choices": ["#;
        let missing_choices = r#"{"id":"x","debug":{"authorization":"Bearer sk-proj-LEAKYLEAKYLEAKY0123456789abcdefXYZ","api_key":"sk-ant-api03-LEAKLEAKLEAKLEAK0123456789","proxy":{"Authorization":"Bearer opaque-bearer-0123456789abcdef"}}}"#;
        let in_band_error = r#"{"error":{"message":"rejected Authorization: Bearer opaque-bearer-0123456789abcdef and sk-proj-LEAKYLEAKYLEAKY0123456789abcdefXYZ / sk-ant-api03-LEAKLEAKLEAKLEAK0123456789"}}"#;

        for line in [truncated_json, missing_choices, in_band_error] {
            let message = parse_streaming_chunk(line).unwrap_err().to_string();
            assert!(message.contains("[REDACTED]"), "{message}");
            for leak in LEAKS {
                assert!(!message.contains(leak), "{leak} leaked: {message}");
            }
        }

        let huge = format!(r#"{{"id":"{}""#, "x".repeat(20_000));
        let message = parse_streaming_chunk(&huge).unwrap_err().to_string();
        assert!(message.contains("Failed to parse streaming chunk"));
        assert!(message.chars().count() < 2_200, "{} chars", message.len());
    }

    // xAI rejects a union root outright:
    //   400 ... tool parameter root must be an object type
    //   (root schema is an anyOf/oneOf union with a non-object branch)
    // The schema used to be forwarded verbatim, so one such MCP tool broke
    // every request for the session.
    #[test]
    fn union_rooted_tool_schema_is_coerced_to_an_object_root() {
        let schema = object!({
            "anyOf": [
                { "type": "object", "properties": { "expression": { "type": "string" } },
                  "required": ["expression"] },
                { "type": "string" }
            ]
        });
        let normalized = object_rooted_parameters(&schema);
        assert_eq!(normalized["type"], "object");
        assert_eq!(normalized["properties"]["expression"]["type"], "string");
        assert!(normalized.get("anyOf").is_none());
    }

    #[test]
    fn object_branches_are_merged_and_required_is_intersected() {
        let schema = object!({
            "oneOf": [
                { "type": "object",
                  "properties": { "a": { "type": "string" }, "shared": { "type": "number" } },
                  "required": ["a", "shared"] },
                { "type": "object",
                  "properties": { "b": { "type": "boolean" }, "shared": { "type": "number" } },
                  "required": ["b", "shared"] }
            ]
        });
        let normalized = object_rooted_parameters(&schema);
        let properties = normalized["properties"].as_object().unwrap();
        assert!(properties.contains_key("a"));
        assert!(properties.contains_key("b"));
        assert!(properties.contains_key("shared"));
        // Only `shared` is required by every branch.
        assert_eq!(normalized["required"], json!(["shared"]));
    }

    #[test]
    fn a_union_with_no_object_branch_stays_callable() {
        let schema = object!({ "anyOf": [{ "type": "string" }, { "type": "number" }] });
        let normalized = object_rooted_parameters(&schema);
        assert_eq!(normalized["type"], "object");
        assert!(normalized["properties"].as_object().unwrap().is_empty());
    }

    #[test]
    fn ordinary_object_schemas_pass_through_unchanged() {
        let schema = object!({
            "type": "object",
            "properties": { "path": { "type": "string" } },
            "required": ["path"]
        });
        assert_eq!(
            object_rooted_parameters(&schema),
            serde_json::Value::Object(schema.clone())
        );
    }

    // A discriminated union root keeps `"type": "object"` next to the union and
    // points every branch at `$defs`, so it used to pass the object-root check
    // untouched and still earn xAI's "root schema is an anyOf/oneOf union with a
    // non-object branch" 400 (math-mcp's `math_analyze` is one such tool).
    #[test]
    fn discriminated_union_root_is_flattened_into_its_branches() {
        let schema = object!({
            "$defs": {
                "FingerprintArguments": {
                    "type": "object",
                    "properties": {
                        "operation": { "const": "fingerprint" },
                        "input": { "type": "object" }
                    },
                    "required": ["input"]
                },
                "CheckDimensionsArguments": {
                    "type": "object",
                    "properties": {
                        "operation": { "const": "check_dimensions" },
                        "input": { "type": "object" },
                        "dimension_policy": { "type": "object" }
                    },
                    "required": ["input"]
                }
            },
            "discriminator": {
                "propertyName": "operation",
                "mapping": {
                    "fingerprint": "#/$defs/FingerprintArguments",
                    "check_dimensions": "#/$defs/CheckDimensionsArguments"
                }
            },
            "oneOf": [
                { "$ref": "#/$defs/FingerprintArguments" },
                { "$ref": "#/$defs/CheckDimensionsArguments" }
            ],
            "type": "object"
        });

        let normalized = object_rooted_parameters(&schema);

        assert_eq!(normalized["type"], "object");
        assert!(normalized.get("oneOf").is_none());
        assert!(normalized.get("discriminator").is_none());
        let properties = normalized["properties"].as_object().unwrap();
        assert!(properties.contains_key("input"));
        assert!(properties.contains_key("dimension_policy"));
        // Every branch's discriminator value stays visible to the model.
        assert_eq!(
            properties["operation"]["enum"],
            json!(["fingerprint", "check_dimensions"])
        );
        // The discriminator is required even though no branch listed it: with
        // the union gone, it's the only thing that selects an operation.
        assert_eq!(normalized["required"], json!(["input", "operation"]));
        // Nested `$ref`s in the merged properties still resolve.
        assert!(normalized.get("$defs").is_some());
    }

    #[test]
    fn union_branches_merge_onto_the_roots_own_properties() {
        let schema = object!({
            "type": "object",
            "properties": { "trace_id": { "type": "string" } },
            "required": ["trace_id"],
            "anyOf": [
                { "type": "object", "properties": { "query": { "type": "string" } },
                  "required": ["query"] },
                { "type": "object", "properties": { "id": { "type": "string" } },
                  "required": ["id"] }
            ]
        });

        let normalized = object_rooted_parameters(&schema);

        let properties = normalized["properties"].as_object().unwrap();
        assert!(properties.contains_key("trace_id"));
        assert!(properties.contains_key("query"));
        assert!(properties.contains_key("id"));
        assert!(normalized.get("anyOf").is_none());
        // The root's own requirement survives; neither branch's does.
        assert_eq!(normalized["required"], json!(["trace_id"]));
    }

    #[test]
    fn all_of_branches_combine_their_requirements() {
        let schema = object!({
            "allOf": [
                { "type": "object", "properties": { "a": { "type": "string" } },
                  "required": ["a"] },
                { "type": "object", "properties": { "b": { "type": "string" } },
                  "required": ["b"] }
            ]
        });

        let normalized = object_rooted_parameters(&schema);

        assert_eq!(normalized["required"], json!(["a", "b"]));
    }

    #[test]
    fn an_empty_schema_becomes_an_empty_object() {
        let normalized = object_rooted_parameters(&object!({}));
        assert_eq!(normalized["type"], "object");
    }
    use tokio::pin;
    use tokio_stream::{self, StreamExt};

    fn test_model_config(model_name: &str) -> ModelConfig {
        ModelConfig::new(model_name)
    }

    #[test]
    fn test_validate_tool_schemas() {
        // Test case 1: Empty parameters object
        // Input JSON with an incomplete parameters object
        let mut actual = vec![json!({
            "type": "function",
            "function": {
                "name": "test_func",
                "description": "test description",
                "parameters": {
                    "type": "object"
                }
            }
        })];

        // Run the function to validate and update schemas
        validate_tool_schemas(&mut actual);

        // Expected JSON after validation
        let expected = vec![json!({
            "type": "function",
            "function": {
                "name": "test_func",
                "description": "test description",
                "parameters": {
                    "type": "object",
                    "properties": {},
                    "required": []
                }
            }
        })];

        // Compare entire JSON structures instead of individual fields
        assert_eq!(actual, expected);

        // Test case 2: Missing type field
        let mut tools = vec![json!({
            "type": "function",
            "function": {
                "name": "test_func",
                "description": "test description",
                "parameters": {
                    "properties": {}
                }
            }
        })];

        validate_tool_schemas(&mut tools);

        let params = tools[0]["function"]["parameters"].as_object().unwrap();
        assert_eq!(params["type"], "object");

        // Test case 3: Complete valid schema should remain unchanged
        let original_schema = json!({
            "type": "function",
            "function": {
                "name": "test_func",
                "description": "test description",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "location": {
                            "type": "string",
                            "description": "City and country"
                        }
                    },
                    "required": ["location"]
                }
            }
        });

        let mut tools = vec![original_schema.clone()];
        validate_tool_schemas(&mut tools);
        assert_eq!(tools[0], original_schema);

        // Test case 4: anyOf nullable is unwrapped, preserving sibling metadata
        let mut tools = vec![json!({
            "type": "function",
            "function": {
                "name": "shell",
                "description": "run shell",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "command": { "type": "string" },
                        "timeout_secs": {
                            "description": "timeout in seconds",
                            "anyOf": [
                                { "type": "integer", "format": "uint64", "minimum": 0 },
                                { "type": "null" }
                            ]
                        }
                    },
                    "required": ["command"]
                }
            }
        })];
        validate_tool_schemas(&mut tools);
        let timeout_schema = &tools[0]["function"]["parameters"]["properties"]["timeout_secs"];
        assert_eq!(timeout_schema["type"], "integer");
        assert_eq!(timeout_schema["format"], "uint64");
        assert_eq!(timeout_schema["description"], "timeout in seconds");
        assert!(timeout_schema.get("anyOf").is_none());

        // Test case 4b: type array form (schemars 1.x style for nullable primitives)
        let mut tools = vec![json!({
            "type": "function",
            "function": {
                "name": "shell",
                "description": "run shell",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "command": { "type": "string" },
                        "timeout_secs": {
                            "type": ["integer", "null"],
                            "format": "uint64",
                            "minimum": 0
                        }
                    },
                    "required": ["command"]
                }
            }
        })];
        validate_tool_schemas(&mut tools);
        let timeout_schema = &tools[0]["function"]["parameters"]["properties"]["timeout_secs"];
        assert_eq!(timeout_schema["type"], "integer");
        assert!(!timeout_schema["type"].is_array());
    }

    #[test]
    fn test_validate_tool_schemas_root_nullable_union() {
        // A root parameters schema with no "type" key but an anyOf/oneOf wrapping an
        // optional object (schemars-style `Option<Params>`) must collapse to a plain
        // object schema, not gain a bogus `type: object` alongside the untouched union
        // (which is what a strict provider like xAI rejects as "root schema is an
        // anyOf/oneOf union with a non-object branch").
        let mut tools = vec![json!({
            "type": "function",
            "function": {
                "name": "brainstorm_fleet",
                "description": "brainstorm",
                "parameters": {
                    "anyOf": [
                        {
                            "type": "object",
                            "properties": { "topic": { "type": "string" } },
                            "required": ["topic"]
                        },
                        { "type": "null" }
                    ]
                }
            }
        })];
        validate_tool_schemas(&mut tools);
        let parameters = &tools[0]["function"]["parameters"];
        assert_eq!(parameters["type"], "object");
        assert!(parameters.get("anyOf").is_none());
        assert_eq!(parameters["properties"]["topic"]["type"], "string");
        assert_eq!(parameters["required"], json!(["topic"]));

        // Same shape via oneOf instead of anyOf.
        let mut tools = vec![json!({
            "type": "function",
            "function": {
                "name": "brainstorm_fleet",
                "description": "brainstorm",
                "parameters": {
                    "oneOf": [
                        { "type": "null" },
                        {
                            "type": "object",
                            "properties": { "topic": { "type": "string" } },
                            "required": ["topic"]
                        }
                    ]
                }
            }
        })];
        validate_tool_schemas(&mut tools);
        let parameters = &tools[0]["function"]["parameters"];
        assert_eq!(parameters["type"], "object");
        assert!(parameters.get("oneOf").is_none());
        assert_eq!(parameters["properties"]["topic"]["type"], "string");

        // A genuine multi-shape union (not just an optional wrapper) can't be safely
        // reduced to one object schema — it must be left as-is rather than gain a
        // corrupting `type: object` next to the untouched union.
        let mut tools = vec![json!({
            "type": "function",
            "function": {
                "name": "ambiguous",
                "description": "ambiguous",
                "parameters": {
                    "anyOf": [
                        { "type": "object", "properties": { "a": { "type": "string" } } },
                        { "type": "string" }
                    ]
                }
            }
        })];
        validate_tool_schemas(&mut tools);
        let parameters = &tools[0]["function"]["parameters"];
        assert!(parameters.get("type").is_none());
        assert!(parameters.get("anyOf").is_some());
    }

    const OPENAI_TOOL_USE_RESPONSE: &str = r#"{
        "choices": [{
            "role": "assistant",
            "message": {
                "tool_calls": [{
                    "id": "1",
                    "function": {
                        "name": "example_fn",
                        "arguments": "{\"param\": \"value\"}"
                    }
                }]
            }
        }],
        "usage": {
            "input_tokens": 10,
            "output_tokens": 25,
            "total_tokens": 35
        }
    }"#;

    #[test]
    fn test_format_messages() -> anyhow::Result<()> {
        let message = Message::user().with_text("Hello");
        let spec = format_messages(&[message], &ImageFormat::OpenAi);

        assert_eq!(spec.len(), 1);
        assert_eq!(spec[0]["role"], "user");
        assert_eq!(spec[0]["content"], "Hello");
        Ok(())
    }

    #[test]
    fn test_format_tools() -> anyhow::Result<()> {
        let tool = Tool::new(
            "test_tool",
            "A test tool",
            object!({
                "type": "object",
                "properties": {
                    "input": {
                        "type": "string",
                        "description": "Test parameter"
                    }
                },
                "required": ["input"]
            }),
        );

        let spec = format_tools(&[tool])?;

        assert_eq!(spec.len(), 1);
        assert_eq!(spec[0]["type"], "function");
        assert_eq!(spec[0]["function"]["name"], "test_tool");
        Ok(())
    }

    #[test]
    fn test_format_messages_complex() -> anyhow::Result<()> {
        let mut messages = vec![
            Message::assistant().with_text("Hello!"),
            Message::user().with_text("How are you?"),
            Message::assistant().with_tool_request(
                "tool1",
                Ok(CallToolRequestParams::new("example")
                    .with_arguments(object!({"param1": "value1"}))),
            ),
        ];

        // Get the ID from the tool request to use in the response
        let tool_id = if let MessageContent::ToolRequest(request) = &messages[2].content[0] {
            request.id.clone()
        } else {
            panic!("should be tool request");
        };

        messages.push(Message::user().with_tool_response(
            tool_id,
            Ok(CallToolResult::success(vec![Content::text("Result")])),
        ));

        let spec = format_messages(&messages, &ImageFormat::OpenAi);

        assert_eq!(spec.len(), 4);
        assert_eq!(spec[0]["role"], "assistant");
        assert_eq!(spec[0]["content"], "Hello!");
        assert_eq!(spec[1]["role"], "user");
        assert_eq!(spec[1]["content"], "How are you?");
        assert_eq!(spec[2]["role"], "assistant");
        assert!(spec[2]["tool_calls"].is_array());
        assert_eq!(spec[3]["role"], "tool");
        assert_eq!(spec[3]["content"], "Result");
        assert_eq!(spec[3]["tool_call_id"], spec[2]["tool_calls"][0]["id"]);

        Ok(())
    }

    #[test]
    fn test_format_messages_multiple_content() -> anyhow::Result<()> {
        let mut messages = vec![Message::assistant().with_tool_request(
            "tool1",
            Ok(CallToolRequestParams::new("example").with_arguments(object!({"param1": "value1"}))),
        )];

        // Get the ID from the tool request to use in the response
        let tool_id = if let MessageContent::ToolRequest(request) = &messages[0].content[0] {
            request.id.clone()
        } else {
            panic!("should be tool request");
        };

        messages.push(Message::user().with_tool_response(
            tool_id,
            Ok(CallToolResult::success(vec![Content::text("Result")])),
        ));

        let spec = format_messages(&messages, &ImageFormat::OpenAi);

        assert_eq!(spec.len(), 2);
        assert_eq!(spec[0]["role"], "assistant");
        assert!(spec[0]["tool_calls"].is_array());
        assert_eq!(spec[1]["role"], "tool");
        assert_eq!(spec[1]["content"], "Result");
        assert_eq!(spec[1]["tool_call_id"], spec[0]["tool_calls"][0]["id"]);

        Ok(())
    }

    #[test]
    fn test_format_tools_duplicate() -> anyhow::Result<()> {
        let tool1 = Tool::new(
            "test_tool",
            "Test tool",
            object!({
                "type": "object",
                "properties": {
                    "input": {
                        "type": "string",
                        "description": "Test parameter"
                    }
                },
                "required": ["input"]
            }),
        );

        let tool2 = Tool::new(
            "test_tool",
            "Test tool",
            object!({
                "type": "object",
                "properties": {
                    "input": {
                        "type": "string",
                        "description": "Test parameter"
                    }
                },
                "required": ["input"]
            }),
        );

        let result = format_tools(&[tool1, tool2]);
        assert!(result.is_err());
        assert!(result
            .unwrap_err()
            .to_string()
            .contains("Duplicate tool name"));

        Ok(())
    }

    #[test]
    fn test_format_tools_empty() -> anyhow::Result<()> {
        let spec = format_tools(&[])?;
        assert!(spec.is_empty());
        Ok(())
    }

    #[test]
    fn test_format_messages_with_image_path() -> anyhow::Result<()> {
        // Create a temporary PNG file with valid PNG magic numbers
        let temp_dir = tempfile::tempdir()?;
        let png_path = temp_dir.path().join("test.png");
        let png_data = [
            0x89, 0x50, 0x4E, 0x47, // PNG magic number
            0x0D, 0x0A, 0x1A, 0x0A, // PNG header
            0x00, 0x00, 0x00, 0x0D, // Rest of fake PNG data
        ];
        std::fs::write(&png_path, png_data)?;
        let png_path_str = png_path.to_str().unwrap();

        // Create user message with image path - should load the image
        let user_message = Message::user().with_text(format!("Here is an image: {}", png_path_str));
        let spec = format_messages(&[user_message], &ImageFormat::OpenAi);

        assert_eq!(spec.len(), 1);
        assert_eq!(spec[0]["role"], "user");

        // Content should be an array with text and image
        let content = spec[0]["content"].as_array().unwrap();
        assert_eq!(content.len(), 2);
        assert_eq!(content[0]["type"], "text");
        assert!(content[0]["text"].as_str().unwrap().contains(png_path_str));
        assert_eq!(content[1]["type"], "image_url");
        assert!(content[1]["image_url"]["url"]
            .as_str()
            .unwrap()
            .starts_with("data:image/png;base64,"));

        // Create assistant message with same text - should NOT load the image
        let assistant_message =
            Message::assistant().with_text(format!("I saved the output to {}", png_path_str));
        let spec = format_messages(&[assistant_message], &ImageFormat::OpenAi);

        assert_eq!(spec.len(), 1);
        assert_eq!(spec[0]["role"], "assistant");

        // Content should be plain text, NOT an array with image
        let content = spec[0]["content"].as_str();
        assert!(
            content.is_some(),
            "Assistant message content should be a string, not an array with image"
        );
        assert!(content.unwrap().contains(png_path_str));

        Ok(())
    }

    #[test]
    fn test_format_messages_with_text_and_image_preserves_order() {
        // Text before image: order should be [text, image]
        let msg_text_first = Message::user()
            .with_text("Describe this image")
            .with_image("aW1hZ2VkYXRh", "image/png");

        let spec = format_messages(&[msg_text_first], &ImageFormat::OpenAi);
        assert_eq!(spec.len(), 1);
        assert_eq!(spec[0]["role"], "user");

        let content = spec[0]["content"]
            .as_array()
            .expect("content should be an array");
        assert_eq!(content.len(), 2, "expected text + image entries");
        assert_eq!(content[0]["type"], "text");
        assert_eq!(content[0]["text"], "Describe this image");
        assert_eq!(content[1]["type"], "image_url");

        // Image before text: order should be [image, text]
        let msg_image_first = Message::user()
            .with_image("aW1hZ2VkYXRh", "image/png")
            .with_text("What do you see?");

        let spec2 = format_messages(&[msg_image_first], &ImageFormat::OpenAi);
        let content2 = spec2[0]["content"]
            .as_array()
            .expect("content should be an array");
        assert_eq!(content2.len(), 2, "expected image + text entries");
        assert_eq!(content2[0]["type"], "image_url");
        assert_eq!(content2[1]["type"], "text");
        assert_eq!(content2[1]["text"], "What do you see?");
    }

    #[test]
    fn test_response_to_message_text() -> anyhow::Result<()> {
        let response = json!({
            "choices": [{
                "role": "assistant",
                "message": {
                    "content": "Hello from John Cena!"
                }
            }],
            "usage": {
                "input_tokens": 10,
                "output_tokens": 25,
                "total_tokens": 35
            }
        });

        let message = response_to_message(&response)?;
        assert_eq!(message.content.len(), 1);
        if let MessageContent::Text(text) = &message.content[0] {
            assert_eq!(text.text, "Hello from John Cena!");
        } else {
            panic!("Expected Text content");
        }
        assert!(matches!(message.role, Role::Assistant));

        Ok(())
    }

    #[test]
    fn test_response_to_message_valid_toolrequest() -> anyhow::Result<()> {
        let response: Value = serde_json::from_str(OPENAI_TOOL_USE_RESPONSE)?;
        let message = response_to_message(&response)?;

        assert_eq!(message.content.len(), 1);
        if let MessageContent::ToolRequest(request) = &message.content[0] {
            let tool_call = request.tool_call.as_ref().unwrap();
            assert_eq!(tool_call.name, "example_fn");
            assert_eq!(tool_call.arguments, Some(object!({"param": "value"})));
        } else {
            panic!("Expected ToolRequest content");
        }

        Ok(())
    }

    #[test]
    fn test_response_to_message_invalid_func_name() -> anyhow::Result<()> {
        let mut response: Value = serde_json::from_str(OPENAI_TOOL_USE_RESPONSE)?;
        response["choices"][0]["message"]["tool_calls"][0]["function"]["name"] =
            json!("invalid fn");

        let message = response_to_message(&response)?;

        if let MessageContent::ToolRequest(request) = &message.content[0] {
            match &request.tool_call {
                Err(ErrorData {
                    code: ErrorCode::INVALID_REQUEST,
                    message: msg,
                    data: None,
                }) => {
                    assert!(msg.starts_with("The provided function name"));
                }
                _ => panic!("Expected ToolNotFound error"),
            }
        } else {
            panic!("Expected ToolRequest content");
        }

        Ok(())
    }

    #[test]
    fn test_response_to_message_json_decode_error() -> anyhow::Result<()> {
        let mut response: Value = serde_json::from_str(OPENAI_TOOL_USE_RESPONSE)?;
        response["choices"][0]["message"]["tool_calls"][0]["function"]["arguments"] =
            json!("invalid json {");

        let message = response_to_message(&response)?;

        if let MessageContent::ToolRequest(request) = &message.content[0] {
            match &request.tool_call {
                Err(ErrorData {
                    code: ErrorCode::INVALID_PARAMS,
                    message: msg,
                    data: None,
                }) => {
                    assert!(msg.contains("tool arguments") || msg.contains("truncated"));
                }
                _ => panic!("Expected InvalidParameters error"),
            }
        } else {
            panic!("Expected ToolRequest content");
        }

        Ok(())
    }

    #[test]
    fn test_response_to_message_non_object_arguments() -> anyhow::Result<()> {
        // Weaker models sometimes emit tool arguments that are valid JSON but
        // not an object (here, a bare array). This must surface as a tool error,
        // NOT panic via rmcp's `object()` debug-assert.
        let mut response: Value = serde_json::from_str(OPENAI_TOOL_USE_RESPONSE)?;
        response["choices"][0]["message"]["tool_calls"][0]["function"]["arguments"] =
            json!("[1, 2, 3]");

        let message = response_to_message(&response)?;

        if let MessageContent::ToolRequest(request) = &message.content[0] {
            match &request.tool_call {
                Err(ErrorData {
                    code: ErrorCode::INVALID_PARAMS,
                    message: msg,
                    data: None,
                }) => {
                    assert!(msg.contains("must be a JSON object"));
                    assert!(msg.contains("an array"));
                    assert!(
                        msg.contains("example_fn"),
                        "error must name the original tool so the model can retry it: {msg}"
                    );
                }
                _ => panic!("Expected InvalidParameters error for non-object args"),
            }
        } else {
            panic!("Expected ToolRequest content");
        }

        Ok(())
    }

    #[test]
    fn test_response_to_message_empty_argument() -> anyhow::Result<()> {
        let mut response: Value = serde_json::from_str(OPENAI_TOOL_USE_RESPONSE)?;
        response["choices"][0]["message"]["tool_calls"][0]["function"]["arguments"] =
            serde_json::Value::String("".to_string());

        let message = response_to_message(&response)?;

        if let MessageContent::ToolRequest(request) = &message.content[0] {
            let tool_call = request.tool_call.as_ref().unwrap();
            assert_eq!(tool_call.name, "example_fn");
            assert_eq!(tool_call.arguments, Some(object!({})));
        } else {
            panic!("Expected ToolRequest content");
        }

        Ok(())
    }

    #[test]
    fn test_response_to_message_api_error() -> anyhow::Result<()> {
        // Test that API responses with an "error" field return the error message
        let response = json!({
            "error": {
                "message": "You have exceeded your quota",
                "type": "insufficient_quota",
                "code": "quota_exceeded"
            }
        });

        let result = response_to_message(&response);
        assert!(result.is_err());
        let err = result.unwrap_err();
        assert!(err.to_string().contains("API error:"));
        assert!(err.to_string().contains("You have exceeded your quota"));

        Ok(())
    }

    #[test]
    fn test_response_to_message_api_error_unknown() -> anyhow::Result<()> {
        // Test that API responses with an "error" field but no message return "Unknown error"
        let response = json!({
            "error": {
                "type": "some_error"
            }
        });

        let result = response_to_message(&response);
        assert!(result.is_err());
        let err = result.unwrap_err();
        assert!(err.to_string().contains("API error:"));
        assert!(err.to_string().contains("Unknown error"));

        Ok(())
    }

    #[test]
    fn test_response_to_message_no_choices() -> anyhow::Result<()> {
        // Test that responses without "choices" return an error
        let response = json!({
            "id": "chatcmpl-123",
            "object": "chat.completion",
            "created": 1234567890
        });

        let result = response_to_message(&response);
        assert!(result.is_err());
        let err = result.unwrap_err();
        assert!(err.to_string().contains("No message in API response"));

        Ok(())
    }

    #[test]
    fn test_response_to_message_empty_content_is_error() -> anyhow::Result<()> {
        // A 200 with `choices[0].message` present but no text, tool_calls, or
        // reasoning must be surfaced as an error (DEP-002) rather than
        // silently accepted as a normal completed turn with an empty message.
        let response = json!({
            "id": "chatcmpl-123",
            "object": "chat.completion",
            "created": 1234567890,
            "choices": [{
                "index": 0,
                "message": {
                    "role": "assistant",
                    "content": ""
                },
                "finish_reason": "stop"
            }]
        });

        let result = response_to_message(&response);
        assert!(result.is_err());
        let err = result.unwrap_err();
        assert!(err.to_string().contains("empty response"));

        Ok(())
    }

    #[test]
    fn test_response_to_message_null_content_is_error() -> anyhow::Result<()> {
        let response = json!({
            "id": "chatcmpl-123",
            "object": "chat.completion",
            "created": 1234567890,
            "choices": [{
                "index": 0,
                "message": {
                    "role": "assistant",
                    "content": null
                },
                "finish_reason": "stop"
            }]
        });

        let result = response_to_message(&response);
        assert!(result.is_err());
        let err = result.unwrap_err();
        assert!(err.to_string().contains("empty response"));

        Ok(())
    }

    #[test]
    fn test_format_messages_tool_request_with_none_arguments() -> anyhow::Result<()> {
        // Test that tool calls with None arguments are formatted as "{}" string
        let message = Message::assistant()
            .with_tool_request("tool1", Ok(CallToolRequestParams::new("test_tool")));

        let spec = format_messages(&[message], &ImageFormat::OpenAi);

        assert_eq!(spec.len(), 1);
        assert_eq!(spec[0]["role"], "assistant");
        assert!(spec[0]["tool_calls"].is_array());

        let tool_call = &spec[0]["tool_calls"][0];
        assert_eq!(tool_call["id"], "tool1");
        assert_eq!(tool_call["type"], "function");
        assert_eq!(tool_call["function"]["name"], "test_tool");
        // This should be the string "{}", not null
        assert_eq!(tool_call["function"]["arguments"], "{}");

        Ok(())
    }

    #[test]
    fn test_format_messages_tool_request_with_some_arguments() -> anyhow::Result<()> {
        // Test that tool calls with Some arguments are properly JSON-serialized
        let message = Message::assistant().with_tool_request(
            "tool1",
            Ok(CallToolRequestParams::new("test_tool")
                .with_arguments(object!({"param": "value", "number": 42}))),
        );

        let spec = format_messages(&[message], &ImageFormat::OpenAi);

        assert_eq!(spec.len(), 1);
        assert_eq!(spec[0]["role"], "assistant");
        assert!(spec[0]["tool_calls"].is_array());

        let tool_call = &spec[0]["tool_calls"][0];
        assert_eq!(tool_call["id"], "tool1");
        assert_eq!(tool_call["type"], "function");
        assert_eq!(tool_call["function"]["name"], "test_tool");
        // This should be a JSON string representation
        let args_str = tool_call["function"]["arguments"].as_str().unwrap();
        let parsed_args: Value = serde_json::from_str(args_str)?;
        assert_eq!(parsed_args["param"], "value");
        assert_eq!(parsed_args["number"], 42);

        Ok(())
    }

    #[test]
    fn test_format_messages_frontend_tool_request_with_none_arguments() -> anyhow::Result<()> {
        // Test that FrontendToolRequest with None arguments are formatted as "{}" string
        let message = Message::assistant().with_frontend_tool_request(
            "frontend_tool1",
            Ok(CallToolRequestParams::new("frontend_test_tool")),
        );

        let spec = format_messages(&[message], &ImageFormat::OpenAi);

        assert_eq!(spec.len(), 1);
        assert_eq!(spec[0]["role"], "assistant");
        assert!(spec[0]["tool_calls"].is_array());

        let tool_call = &spec[0]["tool_calls"][0];
        assert_eq!(tool_call["id"], "frontend_tool1");
        assert_eq!(tool_call["type"], "function");
        assert_eq!(tool_call["function"]["name"], "frontend_test_tool");
        // This should be the string "{}", not null
        assert_eq!(tool_call["function"]["arguments"], "{}");

        Ok(())
    }

    #[test]
    fn test_format_messages_frontend_tool_request_with_some_arguments() -> anyhow::Result<()> {
        // Test that FrontendToolRequest with Some arguments are properly JSON-serialized
        let message = Message::assistant().with_frontend_tool_request(
            "frontend_tool1",
            Ok(CallToolRequestParams::new("frontend_test_tool")
                .with_arguments(object!({"action": "click", "element": "button"}))),
        );

        let spec = format_messages(&[message], &ImageFormat::OpenAi);

        assert_eq!(spec.len(), 1);
        assert_eq!(spec[0]["role"], "assistant");
        assert!(spec[0]["tool_calls"].is_array());

        let tool_call = &spec[0]["tool_calls"][0];
        assert_eq!(tool_call["id"], "frontend_tool1");
        assert_eq!(tool_call["type"], "function");
        assert_eq!(tool_call["function"]["name"], "frontend_test_tool");
        // This should be a JSON string representation
        let args_str = tool_call["function"]["arguments"].as_str().unwrap();
        let parsed_args: Value = serde_json::from_str(args_str)?;
        assert_eq!(parsed_args["action"], "click");
        assert_eq!(parsed_args["element"], "button");

        Ok(())
    }

    #[test]
    fn test_format_messages_multiple_text_blocks() -> anyhow::Result<()> {
        let message = Message::user()
            .with_text("--- Resource: file:///test.md ---\n# Test\n\n---\n")
            .with_text(" What is in the file?");

        let spec = format_messages(&[message], &ImageFormat::OpenAi);

        assert_eq!(spec.len(), 1);
        assert_eq!(spec[0]["role"], "user");
        assert_eq!(
            spec[0]["content"],
            "--- Resource: file:///test.md ---\n# Test\n\n---\n\n What is in the file?"
        );
        Ok(())
    }

    #[test]
    fn test_create_request_gpt_4o() -> anyhow::Result<()> {
        // Test default medium reasoning effort for O3 model
        let model_config = test_model_config("gpt-4o").with_max_tokens(Some(1024));
        let request = create_request(
            &model_config,
            "system",
            &[],
            &[],
            &ImageFormat::OpenAi,
            false,
        )?;
        let obj = request.as_object().unwrap();
        let expected = json!({
            "model": "gpt-4o",
            "messages": [
                {
                    "role": "system",
                    "content": "system"
                }
            ],
            "max_tokens": 1024
        });

        for (key, value) in expected.as_object().unwrap() {
            assert_eq!(obj.get(key).unwrap(), value);
        }

        Ok(())
    }

    #[test]
    fn test_create_request_omits_max_tokens_when_unset() -> anyhow::Result<()> {
        // Unknown models on OpenAI-compatible local providers (llama_swap,
        // lmstudio) have no canonical record and no GOSLING_MAX_TOKENS, so the
        // request must not pin the legacy 4096 default. See issue #9007.
        let model_config = test_model_config("some-unknown-local-model");
        let request = create_request(
            &model_config,
            "system",
            &[],
            &[],
            &ImageFormat::OpenAi,
            false,
        )?;
        let obj = request.as_object().unwrap();
        assert!(
            !obj.contains_key("max_tokens"),
            "max_tokens should be omitted when model_config.max_tokens is None"
        );
        assert!(
            !obj.contains_key("max_completion_tokens"),
            "max_completion_tokens should be omitted when model_config.max_tokens is None"
        );
        Ok(())
    }

    #[test]
    fn test_request_params_preserve_reserved_fields() -> anyhow::Result<()> {
        let params = std::collections::HashMap::from([
            (
                "thinking".to_string(),
                json!({
                    "type": "enabled",
                    "clear_thinking": false
                }),
            ),
            ("stream".to_string(), json!(false)),
            (
                "stream_options".to_string(),
                json!({"include_usage": false}),
            ),
            ("model".to_string(), json!("wrong-model")),
            ("messages".to_string(), json!([])),
            ("max_tokens".to_string(), json!(1)),
            ("temperature".to_string(), json!(2.0)),
            ("provider_custom".to_string(), json!("allowed")),
        ]);
        let model_config = test_model_config("glm-4.7")
            .with_max_tokens(Some(4096))
            .with_merged_request_params(params);

        let request = create_request(
            &model_config,
            "system",
            &[],
            &[],
            &ImageFormat::OpenAi,
            true,
        )?;

        assert_eq!(
            request["thinking"],
            json!({
                "type": "enabled",
                "clear_thinking": false
            })
        );
        assert_eq!(request["stream"], true);
        assert_eq!(request["stream_options"], json!({"include_usage": true}));
        assert_eq!(request["model"], "glm-4.7");
        assert_eq!(request["messages"][0]["role"], "system");
        assert_eq!(request["max_tokens"], 1);
        assert_eq!(request["temperature"], 2.0);
        assert_eq!(request["provider_custom"], "allowed");

        Ok(())
    }

    #[test]
    fn test_create_request_o1_default() -> anyhow::Result<()> {
        let model_config = test_model_config("o1").with_max_tokens(Some(1024));
        let request = create_request(
            &model_config,
            "system",
            &[],
            &[],
            &ImageFormat::OpenAi,
            false,
        )?;
        let obj = request.as_object().unwrap();
        let expected = json!({
            "model": "o1",
            "messages": [
                {
                    "role": "developer",
                    "content": "system"
                }
            ],
            "max_completion_tokens": 1024
        });

        for (key, value) in expected.as_object().unwrap() {
            assert_eq!(obj.get(key).unwrap(), value);
        }
        assert!(
            obj.get("reasoning_effort").is_none(),
            "reasoning_effort should be omitted when no explicit suffix is provided"
        );

        Ok(())
    }

    #[test]
    fn test_create_request_o1_medium_effort() -> anyhow::Result<()> {
        let model_config = test_model_config("o1")
            .with_max_tokens(Some(1024))
            .with_thinking_effort(ThinkingEffort::Medium);
        let request = create_request(
            &model_config,
            "system",
            &[],
            &[],
            &ImageFormat::OpenAi,
            false,
        )?;
        let obj = request.as_object().unwrap();

        assert_eq!(obj.get("reasoning_effort"), Some(&json!("medium")));
        assert!(obj.get("thinking_effort").is_none());

        Ok(())
    }

    #[test]
    fn test_create_request_o3_off_effort_preserves_none() -> anyhow::Result<()> {
        let model_config = test_model_config("o3")
            .with_max_tokens(Some(1024))
            .with_thinking_effort(ThinkingEffort::Off);
        let request = create_request(
            &model_config,
            "system",
            &[],
            &[],
            &ImageFormat::OpenAi,
            false,
        )?;
        let obj = request.as_object().unwrap();

        assert_eq!(obj.get("reasoning_effort"), Some(&json!("none")));
        assert!(obj.get("thinking_effort").is_none());

        Ok(())
    }

    #[test]
    fn test_create_request_gpt5_pro_max_effort_uses_supported_level() -> anyhow::Result<()> {
        let model_config = test_model_config("gpt-5.2-pro-2025-12-11")
            .with_max_tokens(Some(1024))
            .with_thinking_effort(ThinkingEffort::Max);
        let request = create_request(
            &model_config,
            "system",
            &[],
            &[],
            &ImageFormat::OpenAi,
            false,
        )?;
        let obj = request.as_object().unwrap();

        assert_eq!(obj.get("reasoning_effort"), Some(&json!("high")));
        assert!(obj.get("thinking_effort").is_none());

        Ok(())
    }

    #[test_case("gpt-5.6-sol", ThinkingEffort::Ultra, Some("max"); "sol falls back to max")]
    #[test_case("gpt-5.6-luna", ThinkingEffort::Ultra, Some("max"); "luna falls back to max")]
    #[test_case("gpt-6-astra", ThinkingEffort::Off, Some("low"); "astra raises off to its minimum")]
    #[test_case("gpt-6.1-sol", ThinkingEffort::Off, Some("low"); "gpt 6.1 sol raises off to its minimum")]
    #[test_case("gpt-6.2-sol", ThinkingEffort::Off, Some("low"); "gpt 6.2 sol raises off to its minimum")]
    #[test_case("gpt-6.2-astra", ThinkingEffort::Off, Some("low"); "gpt 6.2 astra raises off to its minimum")]
    #[test_case("gpt-6.3-astra", ThinkingEffort::Off, Some("low"); "gpt 6.3 astra raises off to its minimum")]
    #[test_case("databricks-gpt-6-1-sol", ThinkingEffort::Off, Some("low"); "hosted spelling raises off to its minimum")]
    #[test_case("gpt-6.1-terra", ThinkingEffort::Off, Some("none"); "gpt 6.1 terra supports off")]
    #[test_case("gpt-6-sol", ThinkingEffort::Off, Some("none"); "gpt 6 sol supports off")]
    #[test_case("gpt-6-luna", ThinkingEffort::Off, Some("none"); "gpt 6 luna supports off")]
    #[test_case("gpt-6-astra", ThinkingEffort::Ultra, Some("max"); "astra lowers ultra to its maximum")]
    #[test_case("gpt-6.1-sol", ThinkingEffort::Ultra, Some("max"); "gpt 6.1 sol lowers ultra to its maximum")]
    fn test_reasoning_effort_uses_supported_level(
        model: &str,
        effort: ThinkingEffort,
        expected: Option<&str>,
    ) {
        assert_eq!(
            openai_reasoning_effort_for_thinking(model, effort).as_deref(),
            expected
        );
    }

    #[test]
    fn test_create_request_o3_custom_reasoning_effort() -> anyhow::Result<()> {
        let model_config = test_model_config("o3-mini")
            .with_max_tokens(Some(1024))
            .with_thinking_effort(ThinkingEffort::High);
        let request = create_request(
            &model_config,
            "system",
            &[],
            &[],
            &ImageFormat::OpenAi,
            false,
        )?;
        let obj = request.as_object().unwrap();
        let expected = json!({
            "model": "o3-mini",
            "messages": [
                {
                    "role": "developer",
                    "content": "system"
                }
            ],
            "reasoning_effort": "high",
            "max_completion_tokens": 1024
        });

        for (key, value) in expected.as_object().unwrap() {
            assert_eq!(obj.get(key).unwrap(), value);
        }
        assert!(obj.get("thinking_effort").is_none());

        Ok(())
    }

    struct StreamingUsageTestResult {
        usage_count: usize,
        usage: Option<ProviderUsage>,
        tool_calls: Vec<String>,
        has_text_content: bool,
    }

    async fn run_streaming_test(response_lines: &str) -> anyhow::Result<StreamingUsageTestResult> {
        let lines: Vec<String> = response_lines.lines().map(|s| s.to_string()).collect();
        let response_stream = tokio_stream::iter(lines.into_iter().map(Ok));
        let messages = response_to_streaming_message(response_stream);
        pin!(messages);

        let mut result = StreamingUsageTestResult {
            usage_count: 0,
            usage: None,
            tool_calls: Vec::new(),
            has_text_content: false,
        };

        while let Some(Ok((message, usage))) = messages.next().await {
            if let Some(u) = usage {
                result.usage_count += 1;
                result.usage = Some(u);
            }
            if let Some(msg) = message {
                for content in &msg.content {
                    match content {
                        MessageContent::ToolRequest(req) => {
                            if let Ok(tool_call) = &req.tool_call {
                                result.tool_calls.push(tool_call.name.to_string());
                            }
                        }
                        MessageContent::Text(text) if !text.text.is_empty() => {
                            result.has_text_content = true;
                        }
                        _ => {}
                    }
                }
            }
        }

        Ok(result)
    }

    fn assert_usage_yielded_once(
        result: &StreamingUsageTestResult,
        expected_input: i32,
        expected_output: i32,
        expected_total: i32,
    ) {
        assert_eq!(
            result.usage_count, 1,
            "Usage should be yielded exactly once, but was yielded {} times",
            result.usage_count
        );

        let usage = result.usage.as_ref().expect("Expected usage to be present");
        assert_eq!(usage.usage.input_tokens, Some(expected_input));
        assert_eq!(usage.usage.output_tokens, Some(expected_output));
        assert_eq!(usage.usage.total_tokens, Some(expected_total));
    }

    #[test]
    fn test_get_usage_preserves_provider_totals_with_cache_fields() {
        let usage = get_usage(&json!({
            "prompt_tokens": 120,
            "completion_tokens": 30,
            "total_tokens": 150,
            "cache_read_input_tokens": 80,
            "cache_creation_input_tokens": 20
        }));

        assert_eq!(usage.input_tokens, Some(120));
        assert_eq!(usage.output_tokens, Some(30));
        assert_eq!(usage.total_tokens, Some(150));
        assert_eq!(usage.cache_read_input_tokens, Some(80));
        assert_eq!(usage.cache_write_input_tokens, Some(20));
    }

    #[test]
    fn test_get_usage_reads_openai_prompt_tokens_details() {
        let usage = get_usage(&json!({
            "prompt_tokens": 120,
            "completion_tokens": 30,
            "total_tokens": 150,
            "prompt_tokens_details": {
                "cached_tokens": 80
            }
        }));

        assert_eq!(usage.input_tokens, Some(120));
        assert_eq!(usage.output_tokens, Some(30));
        assert_eq!(usage.total_tokens, Some(150));
        assert_eq!(usage.cache_read_input_tokens, Some(80));
        assert_eq!(usage.cache_write_input_tokens, None);
    }

    #[test]
    fn test_get_usage_reads_nested_usage_with_cache_fields() {
        let usage = get_usage(&json!({
            "id": "chatcmpl_test",
            "object": "chat.completion",
            "usage": {
                "prompt_tokens": 84,
                "completion_tokens": 21,
                "total_tokens": 105,
                "prompt_tokens_details": {
                    "cached_tokens": 60
                },
                "cache_creation_input_tokens": 10
            }
        }));

        assert_eq!(usage.input_tokens, Some(84));
        assert_eq!(usage.output_tokens, Some(21));
        assert_eq!(usage.total_tokens, Some(105));
        assert_eq!(usage.cache_read_input_tokens, Some(60));
        assert_eq!(usage.cache_write_input_tokens, Some(10));
    }

    #[tokio::test]
    async fn test_streamed_multi_tool_response_to_messages() -> anyhow::Result<()> {
        let response_lines = r#"
data: {"model":"us.anthropic.claude-sonnet-4-20250514-v1:0","choices":[{"delta":{"role":"assistant","content":"I'll run both"},"index":0,"finish_reason":null}],"usage":{"prompt_tokens":4982,"completion_tokens":null,"total_tokens":null},"object":"chat.completion.chunk","id":"msg_bdrk_014pifLTHsNZz6Lmtw1ywgDJ","created":1753288340}
data: {"model":"us.anthropic.claude-sonnet-4-20250514-v1:0","choices":[{"delta":{"role":"assistant","content":" `ls` commands in a"},"index":0,"finish_reason":null}],"usage":{"prompt_tokens":4982,"completion_tokens":null,"total_tokens":null},"object":"chat.completion.chunk","id":"msg_bdrk_014pifLTHsNZz6Lmtw1ywgDJ","created":1753288340}
data: {"model":"us.anthropic.claude-sonnet-4-20250514-v1:0","choices":[{"delta":{"role":"assistant","content":" single turn for you -"},"index":0,"finish_reason":null}],"usage":{"prompt_tokens":4982,"completion_tokens":null,"total_tokens":null},"object":"chat.completion.chunk","id":"msg_bdrk_014pifLTHsNZz6Lmtw1ywgDJ","created":1753288340}
data: {"model":"us.anthropic.claude-sonnet-4-20250514-v1:0","choices":[{"delta":{"role":"assistant","content":" one on the current directory an"},"index":0,"finish_reason":null}],"usage":{"prompt_tokens":4982,"completion_tokens":null,"total_tokens":null},"object":"chat.completion.chunk","id":"msg_bdrk_014pifLTHsNZz6Lmtw1ywgDJ","created":1753288340}
data: {"model":"us.anthropic.claude-sonnet-4-20250514-v1:0","choices":[{"delta":{"role":"assistant","content":"d one on the `working_dir`."},"index":0,"finish_reason":null}],"usage":{"prompt_tokens":4982,"completion_tokens":null,"total_tokens":null},"object":"chat.completion.chunk","id":"msg_bdrk_014pifLTHsNZz6Lmtw1ywgDJ","created":1753288340}
data: {"model":"us.anthropic.claude-sonnet-4-20250514-v1:0","choices":[{"delta":{"role":"assistant","content":null,"tool_calls":[{"index":1,"id":"toolu_bdrk_01RMTd7R9DzQjEEWgDwzcBsU","type":"function","function":{"name":"developer__shell","arguments":""}}]},"index":0,"finish_reason":null}],"usage":{"prompt_tokens":4982,"completion_tokens":null,"total_tokens":null},"object":"chat.completion.chunk","id":"msg_bdrk_014pifLTHsNZz6Lmtw1ywgDJ","created":1753288341}
data: {"model":"us.anthropic.claude-sonnet-4-20250514-v1:0","choices":[{"delta":{"role":"assistant","content":null,"tool_calls":[{"index":1,"function":{"arguments":""}}]},"index":0,"finish_reason":null}],"usage":{"prompt_tokens":4982,"completion_tokens":null,"total_tokens":null},"object":"chat.completion.chunk","id":"msg_bdrk_014pifLTHsNZz6Lmtw1ywgDJ","created":1753288341}
data: {"model":"us.anthropic.claude-sonnet-4-20250514-v1:0","choices":[{"delta":{"role":"assistant","content":null,"tool_calls":[{"index":1,"function":{"arguments":"{\""}}]},"index":0,"finish_reason":null}],"usage":{"prompt_tokens":4982,"completion_tokens":null,"total_tokens":null},"object":"chat.completion.chunk","id":"msg_bdrk_014pifLTHsNZz6Lmtw1ywgDJ","created":1753288341}
data: {"model":"us.anthropic.claude-sonnet-4-20250514-v1:0","choices":[{"delta":{"role":"assistant","content":null,"tool_calls":[{"index":1,"function":{"arguments":"command\": \"l"}}]},"index":0,"finish_reason":null}],"usage":{"prompt_tokens":4982,"completion_tokens":null,"total_tokens":null},"object":"chat.completion.chunk","id":"msg_bdrk_014pifLTHsNZz6Lmtw1ywgDJ","created":1753288341}
data: {"model":"us.anthropic.claude-sonnet-4-20250514-v1:0","choices":[{"delta":{"role":"assistant","content":null,"tool_calls":[{"index":1,"function":{"arguments":"s\"}"}}]},"index":0,"finish_reason":null}],"usage":{"prompt_tokens":4982,"completion_tokens":null,"total_tokens":null},"object":"chat.completion.chunk","id":"msg_bdrk_014pifLTHsNZz6Lmtw1ywgDJ","created":1753288341}
data: {"model":"us.anthropic.claude-sonnet-4-20250514-v1:0","choices":[{"delta":{"role":"assistant","content":null,"tool_calls":[{"index":2,"id":"toolu_bdrk_016bgVTGZdpjP8ehjMWp9cWW","type":"function","function":{"name":"developer__shell","arguments":""}}]},"index":0,"finish_reason":null}],"usage":{"prompt_tokens":4982,"completion_tokens":null,"total_tokens":null},"object":"chat.completion.chunk","id":"msg_bdrk_014pifLTHsNZz6Lmtw1ywgDJ","created":1753288341}
data: {"model":"us.anthropic.claude-sonnet-4-20250514-v1:0","choices":[{"delta":{"role":"assistant","content":null,"tool_calls":[{"index":2,"function":{"arguments":""}}]},"index":0,"finish_reason":null}],"usage":{"prompt_tokens":4982,"completion_tokens":null,"total_tokens":null},"object":"chat.completion.chunk","id":"msg_bdrk_014pifLTHsNZz6Lmtw1ywgDJ","created":1753288341}
data: {"model":"us.anthropic.claude-sonnet-4-20250514-v1:0","choices":[{"delta":{"role":"assistant","content":null,"tool_calls":[{"index":2,"function":{"arguments":"{\""}}]},"index":0,"finish_reason":null}],"usage":{"prompt_tokens":4982,"completion_tokens":null,"total_tokens":null},"object":"chat.completion.chunk","id":"msg_bdrk_014pifLTHsNZz6Lmtw1ywgDJ","created":1753288342}
data: {"model":"us.anthropic.claude-sonnet-4-20250514-v1:0","choices":[{"delta":{"role":"assistant","content":null,"tool_calls":[{"index":2,"function":{"arguments":"command\""}}]},"index":0,"finish_reason":null}],"usage":{"prompt_tokens":4982,"completion_tokens":null,"total_tokens":null},"object":"chat.completion.chunk","id":"msg_bdrk_014pifLTHsNZz6Lmtw1ywgDJ","created":1753288342}
data: {"model":"us.anthropic.claude-sonnet-4-20250514-v1:0","choices":[{"delta":{"role":"assistant","content":null,"tool_calls":[{"index":2,"function":{"arguments":": \"ls wor"}}]},"index":0,"finish_reason":null}],"usage":{"prompt_tokens":4982,"completion_tokens":null,"total_tokens":null},"object":"chat.completion.chunk","id":"msg_bdrk_014pifLTHsNZz6Lmtw1ywgDJ","created":1753288342}
data: {"model":"us.anthropic.claude-sonnet-4-20250514-v1:0","choices":[{"delta":{"role":"assistant","content":null,"tool_calls":[{"index":2,"function":{"arguments":"king_dir"}}]},"index":0,"finish_reason":null}],"usage":{"prompt_tokens":4982,"completion_tokens":null,"total_tokens":null},"object":"chat.completion.chunk","id":"msg_bdrk_014pifLTHsNZz6Lmtw1ywgDJ","created":1753288342}
data: {"model":"us.anthropic.claude-sonnet-4-20250514-v1:0","choices":[{"delta":{"role":"assistant","content":null,"tool_calls":[{"index":2,"function":{"arguments":"\"}"}}]},"index":0,"finish_reason":null}],"usage":{"prompt_tokens":4982,"completion_tokens":null,"total_tokens":null},"object":"chat.completion.chunk","id":"msg_bdrk_014pifLTHsNZz6Lmtw1ywgDJ","created":1753288342}
data: {"model":"us.anthropic.claude-sonnet-4-20250514-v1:0","choices":[{"delta":{"role":"assistant","content":""},"index":0,"finish_reason":"tool_calls"}],"usage":{"prompt_tokens":4982,"completion_tokens":122,"total_tokens":5104},"object":"chat.completion.chunk","id":"msg_bdrk_014pifLTHsNZz6Lmtw1ywgDJ","created":1753288342}
data: [DONE]
"#;

        let result = run_streaming_test(response_lines).await?;
        assert_eq!(
            result.tool_calls.len(),
            2,
            "Expected 2 tool calls, got {}",
            result.tool_calls.len()
        );
        assert!(result
            .tool_calls
            .iter()
            .all(|name| name == "developer__shell"));

        assert_usage_yielded_once(&result, 4982, 122, 5104);

        Ok(())
    }

    #[tokio::test]
    async fn test_openrouter_streaming_usage_yielded_once() -> anyhow::Result<()> {
        let response_lines = r#"
data: {"id":"gen-1768896871-9HgAQqS1Z72C6gApaidi","provider":"OpenInference","model":"openai/gpt-oss-120b:free","object":"chat.completion.chunk","created":1768896871,"choices":[{"index":0,"delta":{"role":"assistant","content":"","reasoning":null,"reasoning_details":[]},"finish_reason":null,"native_finish_reason":null,"logprobs":null}]}
data: {"id":"gen-1768896871-9HgAQqS1Z72C6gApaidi","provider":"OpenInference","model":"openai/gpt-oss-120b:free","object":"chat.completion.chunk","created":1768896871,"choices":[{"index":0,"delta":{"role":"assistant","content":"There","reasoning":"","reasoning_details":[]},"finish_reason":null,"native_finish_reason":null,"logprobs":null}]}
data: {"id":"gen-1768896871-9HgAQqS1Z72C6gApaidi","provider":"OpenInference","model":"openai/gpt-oss-120b:free","object":"chat.completion.chunk","created":1768896871,"choices":[{"index":0,"delta":{"role":"assistant","content":" are","reasoning":null,"reasoning_details":[]},"finish_reason":null,"native_finish_reason":null,"logprobs":null}]}
data: {"id":"gen-1768896871-9HgAQqS1Z72C6gApaidi","provider":"OpenInference","model":"openai/gpt-oss-120b:free","object":"chat.completion.chunk","created":1768896871,"choices":[{"index":0,"delta":{"role":"assistant","content":" **47**","reasoning":null,"reasoning_details":[]},"finish_reason":null,"native_finish_reason":null,"logprobs":null}]}
data: {"id":"gen-1768896871-9HgAQqS1Z72C6gApaidi","provider":"OpenInference","model":"openai/gpt-oss-120b:free","object":"chat.completion.chunk","created":1768896871,"choices":[{"index":0,"delta":{"role":"assistant","content":" files.","reasoning":null,"reasoning_details":[]},"finish_reason":null,"native_finish_reason":null,"logprobs":null}]}
data: {"id":"gen-1768896871-9HgAQqS1Z72C6gApaidi","provider":"OpenInference","model":"openai/gpt-oss-120b:free","object":"chat.completion.chunk","created":1768896871,"choices":[{"index":0,"delta":{"role":"assistant","content":"","reasoning":null,"reasoning_details":[]},"finish_reason":"stop","native_finish_reason":"stop","logprobs":null}]}
data: {"id":"gen-1768896871-9HgAQqS1Z72C6gApaidi","provider":"OpenInference","model":"openai/gpt-oss-120b:free","object":"chat.completion.chunk","created":1768896871,"choices":[{"index":0,"delta":{"role":"assistant","content":""},"finish_reason":null,"native_finish_reason":null,"logprobs":null}],"usage":{"prompt_tokens":7007,"completion_tokens":49,"total_tokens":7056}}
data: [DONE]
"#;

        let result = run_streaming_test(response_lines).await?;

        assert!(result.has_text_content, "Expected text content in response");
        assert_usage_yielded_once(&result, 7007, 49, 7056);

        Ok(())
    }

    #[tokio::test]
    async fn test_openai_gpt5_streaming_usage_yielded_once() -> anyhow::Result<()> {
        let response_lines = r#"
data: {"id":"chatcmpl-Bk9Ye6Y0t9E7bC3DOMxCpW8eJkTKU","object":"chat.completion.chunk","created":1737368310,"model":"gpt-5.2-1106-preview","service_tier":"default","system_fingerprint":"fp_5f325d54e6","choices":[{"index":0,"delta":{"role":"assistant","content":null,"tool_calls":[{"index":0,"id":"call_x4CIvBVfQhYMhyO0T1VEddua","type":"function","function":{"name":"developer__shell","arguments":""}}],"refusal":null},"logprobs":null,"finish_reason":null}],"usage":null}
data: {"id":"chatcmpl-Bk9Ye6Y0t9E7bC3DOMxCpW8eJkTKU","object":"chat.completion.chunk","created":1737368310,"model":"gpt-5.2-1106-preview","service_tier":"default","system_fingerprint":"fp_5f325d54e6","choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"function":{"arguments":"{\"command\":\"ls ~/Desktop | wc -l\"}"}}]},"logprobs":null,"finish_reason":null}],"usage":null}
data: {"id":"chatcmpl-Bk9Ye6Y0t9E7bC3DOMxCpW8eJkTKU","object":"chat.completion.chunk","created":1737368310,"model":"gpt-5.2-1106-preview","service_tier":"default","system_fingerprint":"fp_5f325d54e6","choices":[{"index":0,"delta":{},"logprobs":null,"finish_reason":"tool_calls"}],"usage":null}
data: {"id":"chatcmpl-Bk9Ye6Y0t9E7bC3DOMxCpW8eJkTKU","object":"chat.completion.chunk","created":1737368310,"model":"gpt-5.2-1106-preview","service_tier":"default","system_fingerprint":"fp_5f325d54e6","choices":[],"usage":{"prompt_tokens":8320,"completion_tokens":172,"total_tokens":8492}}
data: [DONE]
"#;

        let result = run_streaming_test(response_lines).await?;

        assert_eq!(result.tool_calls.len(), 1, "Expected 1 tool call");
        assert_eq!(result.tool_calls[0], "developer__shell");
        assert_usage_yielded_once(&result, 8320, 172, 8492);
        assert_eq!(
            result.usage.as_ref().map(|usage| usage.model.as_str()),
            Some("gpt-5.2-1106-preview")
        );

        Ok(())
    }

    #[tokio::test]
    async fn test_tetrate_claude_streaming_usage_yielded_once() -> anyhow::Result<()> {
        let response_lines = r#"
data: {"id":"msg_01BbvMfNhbdm2hmmTbWjaeYt","choices":[{"index":0,"delta":{"role":"assistant"}}],"created":1768898776,"model":"claude-sonnet-4-5-20250929","object":"chat.completion.chunk"}
data: {"id":"msg_01BbvMfNhbdm2hmmTbWjaeYt","choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"toolu_011Yj5pGczhs1597iLXp5XJK","type":"function","function":{"name":"developer__shell","arguments":""}}]}}],"created":1768898776,"model":"claude-sonnet-4-5-20250929","object":"chat.completion.chunk"}
data: {"id":"msg_01BbvMfNhbdm2hmmTbWjaeYt","choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"type":"function","function":{"arguments":"{\"command\": \"find ~/Desktop -type f | wc -l\"}"}}]}}],"created":1768898776,"model":"claude-sonnet-4-5-20250929","object":"chat.completion.chunk"}
data: {"id":"msg_01BbvMfNhbdm2hmmTbWjaeYt","choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}],"created":1768898776,"model":"claude-sonnet-4-5-20250929","object":"chat.completion.chunk","usage":{"completion_tokens":79,"prompt_tokens":12376,"total_tokens":12455}}
data: [DONE]
"#;

        let result = run_streaming_test(response_lines).await?;

        assert_eq!(result.tool_calls.len(), 1, "Expected 1 tool call");
        assert_eq!(result.tool_calls[0], "developer__shell");
        assert_usage_yielded_once(&result, 12376, 79, 12455);

        Ok(())
    }

    #[tokio::test]
    async fn test_azure_annotation_chunk_without_delta_does_not_fail() -> anyhow::Result<()> {
        let response_lines = r#"
data: {"id":"chatcmpl-test","object":"chat.completion.chunk","created":1234567890,"model":"gpt-5.4","choices":[{"index":0,"delta":{"role":"assistant","content":"Hello"},"finish_reason":null}],"usage":null}
data: {"choices":[{"content_filter_offsets":{"check_offset":5,"start_offset":5,"end_offset":5},"content_filter_results":{"hate":{"filtered":false,"severity":"safe"},"self_harm":{"filtered":false,"severity":"safe"},"sexual":{"filtered":false,"severity":"safe"},"violence":{"filtered":false,"severity":"safe"}},"finish_reason":null,"index":0}],"created":0,"id":"","model":"","object":""}
data: {"id":"chatcmpl-test","object":"chat.completion.chunk","created":1234567891,"model":"gpt-5.4","choices":[{"index":0,"delta":{},"finish_reason":"stop"}],"usage":{"prompt_tokens":10,"completion_tokens":1,"total_tokens":11}}
data: [DONE]
"#;

        let result = run_streaming_test(response_lines).await?;

        assert!(result.has_text_content, "Expected text content in response");
        assert_usage_yielded_once(&result, 10, 1, 11);

        Ok(())
    }

    #[test]
    fn test_response_to_message_with_nested_extra_content() -> anyhow::Result<()> {
        let response = json!({
            "choices": [{
                "message": {
                    "role": "assistant",
                    "tool_calls": [{
                        "id": "call_456",
                        "type": "function",
                        "function": {
                            "name": "test_tool",
                            "arguments": "{}"
                        },
                        "extra_content": {
                            "google": {
                                "thought_signature": "nested_sig_xyz789"
                            }
                        }
                    }]
                }
            }]
        });

        let message = response_to_message(&response)?;
        assert_eq!(message.content.len(), 1);

        if let MessageContent::ToolRequest(request) = &message.content[0] {
            assert!(request.tool_call.is_ok());
            assert!(request.metadata.is_some());
            let metadata = request.metadata.as_ref().unwrap();
            let extra_content = metadata.get("extra_content").unwrap();
            assert_eq!(
                extra_content["google"]["thought_signature"],
                "nested_sig_xyz789"
            );
        } else {
            panic!("Expected ToolRequest content");
        }

        Ok(())
    }

    #[test]
    fn test_response_to_message_with_multiple_extra_fields() -> anyhow::Result<()> {
        let response = json!({
            "choices": [{
                "message": {
                    "role": "assistant",
                    "tool_calls": [{
                        "id": "call_789",
                        "type": "function",
                        "function": {
                            "name": "test_tool",
                            "arguments": "{}"
                        },
                        "thoughtSignature": "sig_top_level",
                        "extra_content": {
                            "google": {
                                "thought_signature": "sig_nested"
                            }
                        },
                        "custom_field": "custom_value"
                    }]
                }
            }]
        });

        let message = response_to_message(&response)?;

        if let MessageContent::ToolRequest(request) = &message.content[0] {
            let metadata = request.metadata.as_ref().unwrap();
            assert_eq!(metadata.get("thoughtSignature").unwrap(), "sig_top_level");
            assert_eq!(
                metadata.get("extra_content").unwrap()["google"]["thought_signature"],
                "sig_nested"
            );
            assert_eq!(metadata.get("custom_field").unwrap(), "custom_value");
        } else {
            panic!("Expected ToolRequest content");
        }

        Ok(())
    }

    #[tokio::test]
    async fn test_streaming_response_with_nested_extra_content() -> anyhow::Result<()> {
        let response_lines = r#"data: {"model":"test-model","choices":[{"delta":{"role":"assistant","tool_calls":[{"extra_content":{"google":{"thought_signature":"nested_stream_sig"}},"id":"call_nested","function":{"name":"test_tool","arguments":"{}"},"type":"function","index":0}]},"index":0,"finish_reason":"tool_calls"}],"usage":{"prompt_tokens":100,"completion_tokens":10,"total_tokens":110},"object":"chat.completion.chunk","id":"test-id","created":1234567890}
data: [DONE]"#;

        let response_stream =
            tokio_stream::iter(response_lines.lines().map(|line| Ok(line.to_string())));
        let messages = response_to_streaming_message(response_stream);
        pin!(messages);

        while let Some(Ok((message, _usage))) = messages.next().await {
            if let Some(msg) = message {
                if let MessageContent::ToolRequest(request) = &msg.content[0] {
                    assert!(request.tool_call.is_ok());
                    assert!(request.metadata.is_some());
                    let metadata = request.metadata.as_ref().unwrap();
                    let extra_content = metadata.get("extra_content").unwrap();
                    assert_eq!(
                        extra_content["google"]["thought_signature"],
                        "nested_stream_sig"
                    );
                    return Ok(());
                }
            }
        }

        panic!("Expected tool call message with nested extra_content metadata");
    }

    #[tokio::test]
    async fn test_streaming_non_object_arguments_does_not_panic() -> anyhow::Result<()> {
        // Streamed tool call whose arguments are valid JSON but NOT an object.
        // Must yield an INVALID_PARAMS tool error, not panic via rmcp `object()`.
        let response_lines = r#"data: {"model":"test-model","choices":[{"delta":{"role":"assistant","tool_calls":[{"id":"call_bad","function":{"name":"test_tool","arguments":"[1, 2, 3]"},"type":"function","index":0}]},"index":0,"finish_reason":"tool_calls"}],"usage":{"prompt_tokens":100,"completion_tokens":10,"total_tokens":110},"object":"chat.completion.chunk","id":"test-id","created":1234567890}
data: [DONE]"#;

        let response_stream =
            tokio_stream::iter(response_lines.lines().map(|line| Ok(line.to_string())));
        let messages = response_to_streaming_message(response_stream);
        pin!(messages);

        while let Some(Ok((message, _usage))) = messages.next().await {
            if let Some(msg) = message {
                if let MessageContent::ToolRequest(request) = &msg.content[0] {
                    match &request.tool_call {
                        Err(ErrorData {
                            code: ErrorCode::INVALID_PARAMS,
                            message: m,
                            ..
                        }) => {
                            assert!(m.contains("must be a JSON object"));
                            assert!(
                                m.contains("test_tool"),
                                "error must name the original tool so the model can retry it: {m}"
                            );
                            return Ok(());
                        }
                        _ => panic!("expected INVALID_PARAMS for non-object streamed args"),
                    }
                }
            }
        }
        panic!("expected a tool request message");
    }

    #[tokio::test]
    async fn test_streaming_response_extracts_inline_think_blocks() -> anyhow::Result<()> {
        let response_lines = concat!(
            "data: {\"id\":\"chunk-1\",\"choices\":[{\"delta\":{\"content\":\"<thi\"},\"index\":0,\"finish_reason\":null}]}\n",
            "data: {\"id\":\"chunk-1\",\"choices\":[{\"delta\":{\"content\":\"nk>x</thi\"},\"index\":0,\"finish_reason\":null}]}\n",
            "data: {\"id\":\"chunk-1\",\"choices\":[{\"delta\":{\"content\":\"nk>y\"},\"index\":0,\"finish_reason\":\"stop\"}]}\n",
            "data: [DONE]\n"
        );

        let response_stream =
            tokio_stream::iter(response_lines.lines().map(|line| Ok(line.to_string())));
        let mut messages = std::pin::pin!(response_to_streaming_message(response_stream));

        let mut text = String::new();
        let mut thinking = String::new();

        while let Some(result) = messages.next().await {
            let (message, _) = result?;
            if let Some(message) = message {
                for item in message.content {
                    match item {
                        MessageContent::Text(text_content) => text.push_str(&text_content.text),
                        MessageContent::Thinking(thinking_content) => {
                            thinking.push_str(&thinking_content.thinking)
                        }
                        _ => {}
                    }
                }
            }
        }

        assert_eq!(text, "y");
        assert_eq!(thinking, "x");

        Ok(())
    }

    #[tokio::test]
    async fn test_streaming_suppresses_inline_think_when_structured_reasoning_follows(
    ) -> anyhow::Result<()> {
        // Inline <think>...</think> arrives in an early content chunk, then
        // reasoning_content arrives in a later chunk. The inline thinking
        // should be discarded in favor of the structured reasoning so users
        // do not get duplicated reasoning output.
        let response_lines = concat!(
            "data: {\"id\":\"chunk-1\",\"choices\":[{\"delta\":{\"content\":\"<think>inline reasoning</think>Hi\"},\"index\":0,\"finish_reason\":null}]}\n",
            "data: {\"id\":\"chunk-2\",\"choices\":[{\"delta\":{\"reasoning_content\":\"structured reasoning\"},\"index\":0,\"finish_reason\":null}]}\n",
            "data: {\"id\":\"chunk-3\",\"choices\":[{\"delta\":{\"content\":\" there\"},\"index\":0,\"finish_reason\":\"stop\"}]}\n",
            "data: [DONE]\n"
        );

        let response_stream =
            tokio_stream::iter(response_lines.lines().map(|line| Ok(line.to_string())));
        let mut messages = std::pin::pin!(response_to_streaming_message(response_stream));

        let mut text = String::new();
        let mut thinking = String::new();

        while let Some(result) = messages.next().await {
            let (message, _) = result?;
            if let Some(message) = message {
                for item in message.content {
                    match item {
                        MessageContent::Text(text_content) => text.push_str(&text_content.text),
                        MessageContent::Thinking(thinking_content) => {
                            thinking.push_str(&thinking_content.thinking)
                        }
                        _ => {}
                    }
                }
            }
        }

        assert_eq!(text, "Hi there");
        assert_eq!(thinking, "structured reasoning");

        Ok(())
    }

    #[test]
    fn test_response_to_message_with_reasoning_content() -> anyhow::Result<()> {
        // Test capturing reasoning_content from DeepSeek reasoning models
        let response = json!({
            "choices": [{
                "role": "assistant",
                "message": {
                    "reasoning_content": "Let me think about this step by step...",
                    "content": "The answer is 9.11 is greater than 9.8"
                }
            }],
            "usage": {
                "input_tokens": 10,
                "output_tokens": 25,
                "total_tokens": 35
            }
        });

        let message = response_to_message(&response)?;
        assert_eq!(message.content.len(), 2);

        // First should be thinking content (reasoning is mapped to thinking)
        if let MessageContent::Thinking(thinking) = &message.content[0] {
            assert_eq!(thinking.thinking, "Let me think about this step by step...");
        } else {
            panic!("Expected Thinking content, got {:?}", message.content[0]);
        }

        // Second should be text content
        if let MessageContent::Text(text) = &message.content[1] {
            assert_eq!(text.text, "The answer is 9.11 is greater than 9.8");
        } else {
            panic!("Expected Text content");
        }

        Ok(())
    }

    #[test]
    fn test_response_to_message_extracts_inline_think_blocks() -> anyhow::Result<()> {
        let response = json!({
            "choices": [{
                "role": "assistant",
                "message": {
                    "content": "<think>internal reasoning</think>Visible answer"
                }
            }]
        });

        let message = response_to_message(&response)?;
        assert_eq!(message.content.len(), 2);

        if let MessageContent::Thinking(thinking) = &message.content[0] {
            assert_eq!(thinking.thinking, "internal reasoning");
        } else {
            panic!("Expected Thinking content, got {:?}", message.content[0]);
        }

        if let MessageContent::Text(text) = &message.content[1] {
            assert_eq!(text.text, "Visible answer");
        } else {
            panic!("Expected Text content");
        }

        Ok(())
    }

    #[test]
    fn test_response_to_message_prefers_structured_reasoning_over_inline_think(
    ) -> anyhow::Result<()> {
        let response = json!({
            "choices": [{
                "role": "assistant",
                "message": {
                    "reasoning_content": "structured reasoning",
                    "content": "<think>inline reasoning</think>Visible answer"
                }
            }]
        });

        let message = response_to_message(&response)?;
        assert_eq!(message.content.len(), 2);

        if let MessageContent::Thinking(thinking) = &message.content[0] {
            assert_eq!(thinking.thinking, "structured reasoning");
        } else {
            panic!("Expected Thinking content");
        }

        if let MessageContent::Text(text) = &message.content[1] {
            assert_eq!(text.text, "Visible answer");
        } else {
            panic!("Expected Text content");
        }

        Ok(())
    }

    #[test]
    fn test_format_messages_with_reasoning_content() -> anyhow::Result<()> {
        // Test that reasoning_content is properly included in formatted messages
        let mut message = Message::assistant()
            .with_content(MessageContent::thinking(
                "Thinking through the problem...",
                "",
            ))
            .with_text("The result is 42");

        // Add a tool call to test that reasoning_content works with tool calls
        message = message.with_tool_request(
            "tool1",
            Ok(rmcp::model::CallToolRequestParams::new("test_tool")
                .with_arguments(rmcp::object!({"param": "value"}))),
        );

        let spec = format_messages_with_options(
            &[message],
            &ImageFormat::OpenAi,
            OpenAiFormatOptions {
                preserve_thinking_context: true,
            },
        );

        assert_eq!(spec.len(), 1);
        assert_eq!(spec[0]["role"], "assistant");

        // Should have reasoning_content field
        assert!(spec[0].get("reasoning_content").is_some());
        assert_eq!(
            spec[0]["reasoning_content"],
            "Thinking through the problem..."
        );

        // Should have content
        assert_eq!(spec[0]["content"], "The result is 42");

        // Should have tool_calls
        assert!(spec[0]["tool_calls"].is_array());
        assert_eq!(spec[0]["tool_calls"][0]["function"]["name"], "test_tool");

        Ok(())
    }

    #[test]
    fn test_format_messages_preserves_reasoning_content_for_legacy_compat() -> anyhow::Result<()> {
        let message = Message::assistant()
            .with_content(MessageContent::thinking(
                "Thinking through the problem...",
                "",
            ))
            .with_text("The result is 42");

        let spec = format_messages(&[message], &ImageFormat::OpenAi);

        assert_eq!(spec.len(), 1);
        assert_eq!(spec[0]["content"], "The result is 42");
        assert_eq!(
            spec[0]["reasoning_content"],
            "Thinking through the problem..."
        );

        Ok(())
    }

    #[test]
    fn test_format_messages_with_options_can_omit_reasoning_content() -> anyhow::Result<()> {
        let message = Message::assistant()
            .with_content(MessageContent::thinking(
                "Thinking through the problem...",
                "",
            ))
            .with_text("The result is 42");

        let spec = format_messages_with_options(
            &[message],
            &ImageFormat::OpenAi,
            OpenAiFormatOptions {
                preserve_thinking_context: false,
            },
        );

        assert_eq!(spec.len(), 1);
        assert_eq!(spec[0]["content"], "The result is 42");
        assert!(spec[0].get("reasoning_content").is_none());

        Ok(())
    }

    #[test]
    fn test_create_request_preserves_reasoning_content_for_legacy_compat() -> anyhow::Result<()> {
        let model_config = test_model_config("deepseek-reasoner").with_max_tokens(Some(1024));
        let message = Message::assistant()
            .with_content(MessageContent::thinking("preserve this", ""))
            .with_tool_request(
                "tool1",
                Ok(rmcp::model::CallToolRequestParams::new("test_tool")
                    .with_arguments(rmcp::object!({}))),
            );

        let request = create_request(
            &model_config,
            "system",
            &[message],
            &[],
            &ImageFormat::OpenAi,
            true,
        )?;

        assert_eq!(request["messages"][1]["reasoning_content"], "preserve this");

        Ok(())
    }

    #[test]
    fn test_format_messages_carries_thinking_only_chunks_to_tool_call() -> anyhow::Result<()> {
        let messages = vec![
            Message::assistant().with_content(MessageContent::thinking("think ", "")),
            Message::assistant().with_content(MessageContent::thinking("once", "")),
            Message::assistant().with_tool_request(
                "tool1",
                Ok(CallToolRequestParams::new("test_tool")
                    .with_arguments(object!({"param": "value"}))),
            ),
        ];

        let spec = format_messages_with_options(
            &messages,
            &ImageFormat::OpenAi,
            OpenAiFormatOptions {
                preserve_thinking_context: true,
            },
        );

        assert_eq!(spec.len(), 1);
        assert_eq!(spec[0]["role"], "assistant");
        assert_eq!(spec[0]["reasoning_content"], "think once");
        assert_eq!(spec[0]["content"], json!(null));
        assert_eq!(spec[0]["tool_calls"][0]["function"]["name"], "test_tool");

        Ok(())
    }

    #[test]
    fn test_format_messages_does_not_duplicate_pending_thinking() -> anyhow::Result<()> {
        let messages = vec![
            Message::assistant().with_content(MessageContent::thinking("think once", "")),
            Message::assistant()
                .with_content(MessageContent::thinking("think once", ""))
                .with_tool_request(
                    "tool1",
                    Ok(CallToolRequestParams::new("test_tool")
                        .with_arguments(object!({"param": "value"}))),
                ),
        ];

        let spec = format_messages_with_options(
            &messages,
            &ImageFormat::OpenAi,
            OpenAiFormatOptions {
                preserve_thinking_context: true,
            },
        );

        assert_eq!(spec.len(), 1);
        assert_eq!(spec[0]["reasoning_content"], "think once");
        assert_eq!(spec[0]["tool_calls"][0]["function"]["name"], "test_tool");

        Ok(())
    }

    #[test]
    fn test_format_messages_merges_pending_thinking_with_tool_call_suffix() -> anyhow::Result<()> {
        let messages = vec![
            Message::assistant().with_content(MessageContent::thinking("think ", "")),
            Message::assistant()
                .with_content(MessageContent::thinking("once", ""))
                .with_tool_request(
                    "tool1",
                    Ok(CallToolRequestParams::new("test_tool")
                        .with_arguments(object!({"param": "value"}))),
                ),
        ];

        let spec = format_messages_with_options(
            &messages,
            &ImageFormat::OpenAi,
            OpenAiFormatOptions {
                preserve_thinking_context: true,
            },
        );

        assert_eq!(spec.len(), 1);
        assert_eq!(spec[0]["reasoning_content"], "think once");
        assert_eq!(spec[0]["tool_calls"][0]["function"]["name"], "test_tool");

        Ok(())
    }

    #[test]
    fn test_format_messages_does_not_carry_thinking_across_user_message() -> anyhow::Result<()> {
        let messages = vec![
            Message::assistant().with_content(MessageContent::thinking("stale", "")),
            Message::user().with_text("new turn"),
            Message::assistant()
                .with_tool_request("tool1", Ok(CallToolRequestParams::new("test_tool"))),
        ];

        let spec = format_messages_with_options(
            &messages,
            &ImageFormat::OpenAi,
            OpenAiFormatOptions {
                preserve_thinking_context: true,
            },
        );

        assert_eq!(spec.len(), 2);
        assert_eq!(spec[0]["role"], "user");
        assert_eq!(spec[1]["role"], "assistant");
        assert!(spec[1].get("reasoning_content").is_none());

        Ok(())
    }

    #[test]
    fn test_format_messages_carries_reasoning_through_text_only_chunks() -> anyhow::Result<()> {
        // Scenario B from the streaming bug: thinking arrives first, then multiple
        // text-only assistant messages, then a tool call with thinking re-attached
        // by agent.rs (via the earlier-chunk lookback).
        // Text-only messages set tool_call_turn_reasoning="" (line 453 else-branch),
        // but the TC's own Thinking content must repopulate it.
        let messages = vec![
            Message::assistant().with_content(MessageContent::thinking("reason", "")),
            Message::assistant().with_text("partial answer"),
            Message::assistant().with_text("more text"),
            // agent.rs attaches the earlier thinking to the TC message
            Message::assistant()
                .with_content(MessageContent::thinking("reason", ""))
                .with_tool_request(
                    "tool1",
                    Ok(CallToolRequestParams::new("test_tool").with_arguments(object!({}))),
                ),
        ];

        let spec = format_messages_with_options(
            &messages,
            &ImageFormat::OpenAi,
            OpenAiFormatOptions {
                preserve_thinking_context: true,
            },
        );

        let tool_call_msgs: Vec<_> = spec
            .iter()
            .filter(|m| {
                m.get("tool_calls")
                    .and_then(|tc| tc.as_array())
                    .is_some_and(|a| !a.is_empty())
            })
            .collect();

        assert_eq!(tool_call_msgs.len(), 1);
        assert_eq!(
            tool_call_msgs[0]["reasoning_content"], "reason",
            "reasoning_content must survive text-only chunks between thinking and tool call"
        );

        Ok(())
    }

    #[test]
    fn test_format_messages_carries_reasoning_to_all_split_tool_calls() -> anyhow::Result<()> {
        // Simulates DeepSeek/Kimi streaming: a thinking-only chunk arrives first,
        // then the agent splits two tool calls into separate messages, each with
        // the same reasoning attached (as agent.rs does via response_thinking).
        // The formatter must keep reasoning_content on both so that
        // merge_split_tool_call_messages can reunite them into one assistant message.
        let tool_result1 = Message::user().with_tool_response(
            "tool1",
            Ok(rmcp::model::CallToolResult::success(vec![
                rmcp::model::Content::text("result1"),
            ])),
        );
        let messages = vec![
            // Standalone thinking message (created by agent.rs alongside request_msgs)
            Message::assistant().with_content(MessageContent::thinking("reasoning", "")),
            // Each request_msg has thinking explicitly attached (agent.rs behaviour)
            Message::assistant()
                .with_content(MessageContent::thinking("reasoning", ""))
                .with_tool_request(
                    "tool1",
                    Ok(CallToolRequestParams::new("tool_a").with_arguments(object!({}))),
                ),
            tool_result1,
            Message::assistant()
                .with_content(MessageContent::thinking("reasoning", ""))
                .with_tool_request(
                    "tool2",
                    Ok(CallToolRequestParams::new("tool_b").with_arguments(object!({}))),
                ),
        ];

        let spec = format_messages_with_options(
            &messages,
            &ImageFormat::OpenAi,
            OpenAiFormatOptions {
                preserve_thinking_context: true,
            },
        );

        // After merge: one assistant message with both tool calls
        let assistant_msgs: Vec<_> = spec
            .iter()
            .filter(|m| m.get("role") == Some(&json!("assistant")))
            .collect();
        assert_eq!(assistant_msgs.len(), 1);
        assert_eq!(assistant_msgs[0]["reasoning_content"], "reasoning");
        let tool_calls = assistant_msgs[0]["tool_calls"].as_array().unwrap();
        assert_eq!(tool_calls.len(), 2);

        Ok(())
    }

    #[test]
    fn test_sequential_tool_calls_not_merged() -> anyhow::Result<()> {
        // Verifies that two tool calls from *different* turns are never merged,
        // even when the second call carries no fresh reasoning (the previous
        // turn's reasoning must not leak into it).
        let tool_result1 = Message::user().with_tool_response(
            "tool1",
            Ok(rmcp::model::CallToolResult::success(vec![
                rmcp::model::Content::text("result1"),
            ])),
        );
        let messages = vec![
            // Turn 1: thinking then tool call
            Message::assistant().with_content(MessageContent::thinking("turn1_reasoning", "")),
            Message::assistant().with_tool_request(
                "tool1",
                Ok(CallToolRequestParams::new("tool_a").with_arguments(object!({}))),
            ),
            tool_result1,
            // Turn 2: new tool call, no fresh thinking
            Message::assistant().with_tool_request(
                "tool2",
                Ok(CallToolRequestParams::new("tool_b").with_arguments(object!({}))),
            ),
        ];

        let spec = format_messages_with_options(
            &messages,
            &ImageFormat::OpenAi,
            OpenAiFormatOptions {
                preserve_thinking_context: true,
            },
        );

        let assistant_msgs: Vec<_> = spec
            .iter()
            .filter(|m| m.get("role") == Some(&json!("assistant")))
            .collect();

        // Must remain two separate assistant messages — not merged across turns.
        assert_eq!(
            assistant_msgs.len(),
            2,
            "sequential tool calls must not be merged"
        );

        // Turn 1 carries reasoning; turn 2 must not inherit it.
        assert_eq!(assistant_msgs[0]["reasoning_content"], "turn1_reasoning");
        assert!(
            assistant_msgs[1].get("reasoning_content").is_none()
                || assistant_msgs[1]["reasoning_content"].is_null(),
            "turn 2 must not inherit stale reasoning from turn 1"
        );

        // The tool result must appear between the two assistant messages.
        let tool_idx = spec
            .iter()
            .position(|m| m.get("role") == Some(&json!("tool")))
            .expect("tool result must be present");
        let asst1_idx = spec
            .iter()
            .position(|m| m.get("role") == Some(&json!("assistant")))
            .unwrap();
        let asst2_idx = spec
            .iter()
            .rposition(|m| m.get("role") == Some(&json!("assistant")))
            .unwrap();
        assert!(
            asst1_idx < tool_idx && tool_idx < asst2_idx,
            "tool result must sit between the two assistant messages"
        );

        Ok(())
    }

    #[test_case(
        "data: {\"error\":{\"message\":\"Internal server error\",\"type\":\"server_error\",\"code\":500}}\ndata: [DONE]",
        "Internal server error";
        "openai error format"
    )]
    #[test_case(
        "data: {\"object\":\"error\",\"message\":\"CUDA out of memory\",\"code\":500}\ndata: [DONE]",
        "CUDA out of memory";
        "vllm error format"
    )]
    #[test_case(
        "data: {\"error\":{\"message\":\"Rate limit exceeded\",\"type\":\"rate_limit_error\"}}",
        "Rate limit exceeded";
        "error as first chunk"
    )]
    #[tokio::test]
    async fn test_mid_stream_server_error(response_lines: &str, expected_msg: &str) {
        let lines: Vec<String> = response_lines.lines().map(|s| s.to_string()).collect();
        let response_stream = tokio_stream::iter(lines.into_iter().map(Ok));
        let mut messages = std::pin::pin!(response_to_streaming_message(response_stream));
        let mut found_error = false;
        while let Some(result) = messages.next().await {
            if let Err(e) = result {
                let err_str = e.to_string();
                assert!(
                    err_str.contains(expected_msg),
                    "unexpected error text: {err_str}"
                );
                found_error = true;
                break;
            }
        }
        assert!(
            found_error,
            "expected an error but stream completed successfully"
        );
    }

    #[test]
    fn test_merge_split_tool_calls_with_reasoning() {
        let mut messages = vec![
            json!({"role": "assistant", "tool_calls": [{"id": "tc1", "type": "function", "function": {"name": "read", "arguments": "{}"}}], "reasoning_content": "thinking..."}),
            json!({"role": "tool", "tool_call_id": "tc1", "content": "result1"}),
            json!({"role": "assistant", "tool_calls": [{"id": "tc2", "type": "function", "function": {"name": "write", "arguments": "{}"}}], "reasoning_content": "thinking..."}),
            json!({"role": "tool", "tool_call_id": "tc2", "content": "result2"}),
        ];
        merge_split_tool_call_messages(&mut messages);

        assert_eq!(messages.len(), 3);
        assert_eq!(messages[0]["tool_calls"].as_array().unwrap().len(), 2);
        assert_eq!(messages[1]["role"], "tool");
        assert_eq!(messages[2]["role"], "tool");
    }

    #[test]
    fn test_no_merge_without_reasoning() {
        let mut messages = vec![
            json!({"role": "assistant", "tool_calls": [{"id": "tc1", "type": "function", "function": {"name": "read", "arguments": "{}"}}]}),
            json!({"role": "tool", "tool_call_id": "tc1", "content": "result1"}),
            json!({"role": "assistant", "tool_calls": [{"id": "tc2", "type": "function", "function": {"name": "write", "arguments": "{}"}}]}),
            json!({"role": "tool", "tool_call_id": "tc2", "content": "result2"}),
        ];
        merge_split_tool_call_messages(&mut messages);

        assert_eq!(messages.len(), 4);
        assert_eq!(messages[0]["tool_calls"].as_array().unwrap().len(), 1);
        assert_eq!(messages[2]["tool_calls"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn test_merge_split_tool_calls_with_image_gap() {
        let mut messages = vec![
            json!({"role": "assistant", "tool_calls": [{"id": "tc1", "type": "function", "function": {"name": "screenshot", "arguments": "{}"}}], "reasoning_content": "thinking..."}),
            json!({"role": "tool", "tool_call_id": "tc1", "content": "This tool result included an image that is uploaded in the next message."}),
            json!({"role": "user", "content": [{"type": "image_url", "image_url": {"url": "data:image/png;base64,abc"}}]}),
            json!({"role": "assistant", "tool_calls": [{"id": "tc2", "type": "function", "function": {"name": "click", "arguments": "{}"}}], "reasoning_content": "thinking..."}),
            json!({"role": "tool", "tool_call_id": "tc2", "content": "clicked"}),
        ];
        merge_split_tool_call_messages(&mut messages);

        assert_eq!(messages.len(), 4);
        assert_eq!(messages[0]["tool_calls"].as_array().unwrap().len(), 2);
        assert_eq!(messages[0]["role"], "assistant");
        assert_eq!(messages[1]["role"], "tool");
        assert_eq!(messages[1]["tool_call_id"], "tc1");
        assert_eq!(messages[2]["role"], "user");
        assert_eq!(messages[3]["role"], "tool");
        assert_eq!(messages[3]["tool_call_id"], "tc2");
    }

    #[test]
    fn test_merge_does_not_skip_real_user_message() {
        let mut messages = vec![
            json!({"role": "assistant", "tool_calls": [{"id": "tc1", "type": "function", "function": {"name": "read", "arguments": "{}"}}], "reasoning_content": "thinking..."}),
            json!({"role": "tool", "tool_call_id": "tc1", "content": "result1"}),
            json!({"role": "user", "content": "what happened?"}),
            json!({"role": "assistant", "tool_calls": [{"id": "tc2", "type": "function", "function": {"name": "write", "arguments": "{}"}}], "reasoning_content": "thinking..."}),
            json!({"role": "tool", "tool_call_id": "tc2", "content": "result2"}),
        ];
        merge_split_tool_call_messages(&mut messages);

        assert_eq!(messages.len(), 5);
        assert_eq!(messages[0]["tool_calls"].as_array().unwrap().len(), 1);
        assert_eq!(messages[2]["role"], "user");
        assert_eq!(messages[2]["content"], "what happened?");
        assert_eq!(messages[3]["tool_calls"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn test_get_usage_with_ollama_native_fields() {
        // Ollama-native fields should be picked up as fallback
        let usage = json!({
            "prompt_eval_count": 42,
            "eval_count": 128
        });
        let result = get_usage(&usage);
        assert_eq!(result.input_tokens, Some(42));
        assert_eq!(result.output_tokens, Some(128));
        assert_eq!(result.total_tokens, Some(170));
    }

    #[test]
    fn test_get_usage_prefers_openai_fields_over_ollama() {
        // Standard OpenAI fields should take precedence
        let usage = json!({
            "prompt_tokens": 10,
            "completion_tokens": 20,
            "prompt_eval_count": 42,
            "eval_count": 128
        });
        let result = get_usage(&usage);
        assert_eq!(result.input_tokens, Some(10));
        assert_eq!(result.output_tokens, Some(20));
        assert_eq!(result.total_tokens, Some(30));
    }

    #[test]
    fn test_get_usage_falls_back_when_openai_fields_are_null() {
        // When OpenAI fields exist but are null, should fall back to Ollama-native
        let usage = json!({
            "prompt_tokens": null,
            "completion_tokens": null,
            "prompt_eval_count": 42,
            "eval_count": 128
        });
        let result = get_usage(&usage);
        assert_eq!(result.input_tokens, Some(42));
        assert_eq!(result.output_tokens, Some(128));
        assert_eq!(result.total_tokens, Some(170));
    }

    // vLLM serving gpt-oss emits both `reasoning` and `reasoning_content`
    // in the same payload; the non-streaming path handles it fine today.
    #[test]
    fn test_response_to_message_with_both_reasoning_fields() -> anyhow::Result<()> {
        let response = json!({
            "choices": [{
                "message": {
                    "role": "assistant",
                    "content": "answer",
                    "reasoning": "thinking...",
                    "reasoning_content": "thinking..."
                }
            }]
        });

        let message = response_to_message(&response)?;
        assert_eq!(message.content.len(), 2);
        if let MessageContent::Thinking(t) = &message.content[0] {
            assert_eq!(t.thinking, "thinking...");
        } else {
            panic!("Expected Thinking content, got {:?}", message.content[0]);
        }
        Ok(())
    }

    #[tokio::test]
    async fn output_limit_marks_reasoning_and_partial_answers() -> anyhow::Result<()> {
        for (reason, expected) in [("length", true), ("stop", false)] {
            let message = response_to_message(&json!({
                "choices": [{"finish_reason": reason, "message": {"role": "assistant", "reasoning_content": "work", "content": ""}}]
            }))?;
            assert_eq!(message.metadata.output_token_limit_reached, expected);
            assert!(message.content[0].as_thinking().is_some());
            let lines = [
                r#"data: {"choices":[{"delta":{"reasoning_content":"work"}}]}"#.to_owned(),
                r#"data: {"choices":[{"delta":{"content":"partial"}}]}"#.to_owned(),
                format!(
                    "data: {}",
                    json!({"choices":[{"delta":{},"finish_reason":reason}]})
                ),
                "data: [DONE]".to_owned(),
            ];
            let stream = response_to_streaming_message(tokio_stream::iter(lines.map(Ok)));
            futures::pin_mut!(stream);
            let mut reached_limit = false;
            let mut text = String::new();
            while let Some(item) = stream.next().await {
                if let (Some(message), _) = item? {
                    reached_limit |= message.metadata.output_token_limit_reached;
                    text.push_str(&message.as_concat_text());
                }
            }
            assert_eq!(reached_limit, expected);
            assert_eq!(text, "partial");
        }
        let truncated_tool = json!({"choices":[{"finish_reason":"length","message":{
            "role":"assistant","tool_calls":[{"id":"first","function":{"name":"write","arguments":"{}"}}]
        }}]});
        assert!(response_to_message(&truncated_tool).is_err());
        let filtered = json!({"choices":[{"finish_reason":"content_filter","message":{
            "role":"assistant","reasoning_content":"work","content":""
        }}]});
        assert!(matches!(
            response_to_message(&filtered)
                .unwrap_err()
                .downcast_ref::<ProviderError>(),
            Some(ProviderError::Refusal { .. })
        ));
        Ok(())
    }

    #[tokio::test]
    async fn test_streaming_chunk_with_only_reasoning_content() -> anyhow::Result<()> {
        let response_lines = "data: {\"id\":\"x\",\"object\":\"chat.completion.chunk\",\"model\":\"m\",\"choices\":[{\"index\":0,\"delta\":{\"reasoning_content\":\"hi\"},\"finish_reason\":null}]}\ndata: [DONE]";
        let lines: Vec<String> = response_lines.lines().map(|s| s.to_string()).collect();
        let response_stream = tokio_stream::iter(lines.into_iter().map(Ok));
        let mut messages = std::pin::pin!(response_to_streaming_message(response_stream));
        while let Some(result) = messages.next().await {
            result?;
        }
        Ok(())
    }

    #[tokio::test]
    async fn test_streaming_turn_with_no_content_at_all_is_error() {
        // DEP-002: a stream that runs to completion (role delta, empty
        // content the whole way, finish_reason "stop") without ever
        // producing text, reasoning, or a tool call must surface as an
        // error, not silently complete as an empty turn.
        let response_lines = concat!(
            "data: {\"id\":\"x\",\"object\":\"chat.completion.chunk\",\"model\":\"m\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"\"},\"finish_reason\":null}]}\n",
            "data: {\"id\":\"x\",\"object\":\"chat.completion.chunk\",\"model\":\"m\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"\"},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":10,\"completion_tokens\":0,\"total_tokens\":10}}\n",
            "data: [DONE]"
        );
        let lines: Vec<String> = response_lines.lines().map(|s| s.to_string()).collect();
        let response_stream = tokio_stream::iter(lines.into_iter().map(Ok));
        let mut messages = std::pin::pin!(response_to_streaming_message(response_stream));

        let mut saw_error = false;
        while let Some(result) = messages.next().await {
            match result {
                Ok((message, _usage)) => {
                    assert!(
                        message.is_none_or(|m| !m.content.is_empty()),
                        "must never yield a message with empty content"
                    );
                }
                Err(e) => {
                    assert!(e.to_string().contains("empty response"));
                    saw_error = true;
                }
            }
        }
        assert!(saw_error, "empty turn must surface as an error");
    }

    #[tokio::test]
    async fn test_streaming_connection_drop_without_done_is_error() {
        // A stream that yielded real text content but whose connection ended
        // without ever seeing `[DONE]` (and no terminal `finish_reason`) must
        // surface as an error rather than silently committing the partial
        // text as if it were the complete response.
        let response_lines = concat!(
            "data: {\"id\":\"x\",\"object\":\"chat.completion.chunk\",\"model\":\"m\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"Hello\"},\"finish_reason\":null}]}\n",
            "data: {\"id\":\"x\",\"object\":\"chat.completion.chunk\",\"model\":\"m\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\" wor\"},\"finish_reason\":null}]}"
        );
        let lines: Vec<String> = response_lines.lines().map(|s| s.to_string()).collect();
        let response_stream = tokio_stream::iter(lines.into_iter().map(Ok));
        let mut messages = std::pin::pin!(response_to_streaming_message(response_stream));

        let mut saw_error = false;
        while let Some(result) = messages.next().await {
            if let Err(e) = result {
                assert!(
                    e.to_string().contains("truncated"),
                    "unexpected error text: {e}"
                );
                saw_error = true;
            }
        }
        assert!(
            saw_error,
            "a connection drop mid-stream (no [DONE]) must surface as an error"
        );
    }

    #[tokio::test]
    async fn streaming_does_not_yield_tool_requests_before_the_tool_call_finishes() {
        let request = r#"data: {"model":"m","choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"call_1","type":"function","function":{"name":"test_tool","arguments":"{}"}}]},"finish_reason":null}]}"#;
        let usage_only = r#"data: {"model":"m","choices":[],"usage":{"prompt_tokens":1,"completion_tokens":1,"total_tokens":2}}"#;
        let length_limited =
            r#"data: {"model":"m","choices":[{"index":0,"delta":{},"finish_reason":"length"}]}"#;
        for tail in [
            vec![],
            vec![usage_only],
            vec!["data: [DONE]"],
            vec![length_limited, "data: [DONE]"],
        ] {
            let lines: Vec<_> = std::iter::once(request)
                .chain(tail)
                .map(str::to_owned)
                .map(Ok)
                .collect();
            let messages = response_to_streaming_message(tokio_stream::iter(lines));
            let mut messages = std::pin::pin!(messages);
            let error = messages.next().await.unwrap().unwrap_err();
            assert!(error
                .to_string()
                .contains("before completing its tool calls"));
            assert!(messages.next().await.is_none());
        }
    }

    #[tokio::test]
    async fn test_streaming_tool_call_does_not_duplicate_yielded_reasoning() -> anyhow::Result<()> {
        let response_lines = concat!(
            "data: {\"id\":\"x\",\"object\":\"chat.completion.chunk\",\"model\":\"m\",\"choices\":[{\"index\":0,\"delta\":{\"reasoning_content\":\"think \"},\"finish_reason\":null}]}\n",
            "data: {\"id\":\"x\",\"object\":\"chat.completion.chunk\",\"model\":\"m\",\"choices\":[{\"index\":0,\"delta\":{\"reasoning_content\":\"once\"},\"finish_reason\":null}]}\n",
            "data: {\"id\":\"x\",\"object\":\"chat.completion.chunk\",\"model\":\"m\",\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",\"type\":\"function\",\"function\":{\"name\":\"test_tool\",\"arguments\":\"\"}}]},\"finish_reason\":null}]}\n",
            "data: {\"id\":\"x\",\"object\":\"chat.completion.chunk\",\"model\":\"m\",\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"{}\"}}]},\"finish_reason\":\"tool_calls\"}]}\n",
            "data: [DONE]"
        );
        let lines: Vec<String> = response_lines.lines().map(|s| s.to_string()).collect();
        let response_stream = tokio_stream::iter(lines.into_iter().map(Ok));
        let mut messages = std::pin::pin!(response_to_streaming_message(response_stream));

        let mut thinking = String::new();
        let mut tool_calls = 0;
        let mut history = Vec::new();
        while let Some(result) = messages.next().await {
            let (message, _usage) = result?;
            if let Some(msg) = message {
                for content in &msg.content {
                    match content {
                        MessageContent::Thinking(t) => thinking.push_str(&t.thinking),
                        MessageContent::ToolRequest(_) => tool_calls += 1,
                        _ => {}
                    }
                }
                history.push(msg);
            }
        }

        assert_eq!(thinking, "think once");
        assert_eq!(tool_calls, 1);

        let spec = format_messages_with_options(
            &history,
            &ImageFormat::OpenAi,
            OpenAiFormatOptions {
                preserve_thinking_context: true,
            },
        );
        assert_eq!(spec.len(), 1);
        assert_eq!(spec[0]["reasoning_content"], "think once");
        assert_eq!(spec[0]["tool_calls"][0]["function"]["name"], "test_tool");

        Ok(())
    }

    #[tokio::test]
    async fn test_streaming_tool_call_merges_yielded_reasoning_with_suffix() -> anyhow::Result<()> {
        let response_lines = concat!(
            "data: {\"id\":\"x\",\"object\":\"chat.completion.chunk\",\"model\":\"m\",\"choices\":[{\"index\":0,\"delta\":{\"reasoning_content\":\"think \"},\"finish_reason\":null}]}\n",
            "data: {\"id\":\"x\",\"object\":\"chat.completion.chunk\",\"model\":\"m\",\"choices\":[{\"index\":0,\"delta\":{\"reasoning_content\":\"once\",\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",\"type\":\"function\",\"function\":{\"name\":\"test_tool\",\"arguments\":\"\"}}]},\"finish_reason\":null}]}\n",
            "data: {\"id\":\"x\",\"object\":\"chat.completion.chunk\",\"model\":\"m\",\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"{}\"}}]},\"finish_reason\":\"tool_calls\"}]}\n",
            "data: [DONE]"
        );
        let lines: Vec<String> = response_lines.lines().map(|s| s.to_string()).collect();
        let response_stream = tokio_stream::iter(lines.into_iter().map(Ok));
        let mut messages = std::pin::pin!(response_to_streaming_message(response_stream));

        let mut history = Vec::new();
        while let Some(result) = messages.next().await {
            let (message, _usage) = result?;
            if let Some(msg) = message {
                history.push(msg);
            }
        }

        let spec = format_messages_with_options(
            &history,
            &ImageFormat::OpenAi,
            OpenAiFormatOptions {
                preserve_thinking_context: true,
            },
        );
        assert_eq!(spec.len(), 1);
        assert_eq!(spec[0]["reasoning_content"], "think once");
        assert_eq!(spec[0]["tool_calls"][0]["function"]["name"], "test_tool");

        Ok(())
    }

    #[tokio::test]
    async fn test_streaming_tool_call_preserves_unyielded_reasoning() -> anyhow::Result<()> {
        let response_lines = concat!(
            "data: {\"id\":\"x\",\"object\":\"chat.completion.chunk\",\"model\":\"m\",\"choices\":[{\"index\":0,\"delta\":{\"reasoning_content\":\"tool thought\",\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",\"type\":\"function\",\"function\":{\"name\":\"test_tool\",\"arguments\":\"{}\"}}]},\"finish_reason\":\"tool_calls\"}]}\n",
            "data: [DONE]"
        );
        let lines: Vec<String> = response_lines.lines().map(|s| s.to_string()).collect();
        let response_stream = tokio_stream::iter(lines.into_iter().map(Ok));
        let mut messages = std::pin::pin!(response_to_streaming_message(response_stream));

        let mut thinking = String::new();
        let mut tool_calls = 0;
        while let Some(result) = messages.next().await {
            let (message, _usage) = result?;
            if let Some(msg) = message {
                for content in &msg.content {
                    match content {
                        MessageContent::Thinking(t) => thinking.push_str(&t.thinking),
                        MessageContent::ToolRequest(_) => tool_calls += 1,
                        _ => {}
                    }
                }
            }
        }

        assert_eq!(thinking, "tool thought");
        assert_eq!(tool_calls, 1);
        Ok(())
    }

    async fn stream_text_and_tool_names(
        response_lines: &str,
    ) -> anyhow::Result<(Vec<String>, Vec<Message>)> {
        let lines: Vec<String> = response_lines.lines().map(|s| s.to_string()).collect();
        let response_stream = tokio_stream::iter(lines.into_iter().map(Ok));
        let mut messages = std::pin::pin!(response_to_streaming_message(response_stream));

        let mut sequence = Vec::new();
        let mut history = Vec::new();
        while let Some(result) = messages.next().await {
            let (message, _usage) = result?;
            if let Some(msg) = message {
                for content in &msg.content {
                    match content {
                        MessageContent::Text(t) => sequence.push(format!("text:{}", t.text)),
                        MessageContent::ToolRequest(request) => {
                            let call = request.tool_call.as_ref().expect("tool call should parse");
                            sequence.push(format!("tool:{}", call.name));
                        }
                        _ => {}
                    }
                }
                history.push(msg);
            }
        }
        Ok((sequence, history))
    }

    #[tokio::test]
    async fn test_streaming_keeps_text_sent_in_the_same_chunk_as_a_tool_call_start(
    ) -> anyhow::Result<()> {
        let response_lines = concat!(
            "data: {\"id\":\"x\",\"object\":\"chat.completion.chunk\",\"model\":\"m\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"Let me check.\",\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",\"type\":\"function\",\"function\":{\"name\":\"get_weather\",\"arguments\":\"\"}}]},\"finish_reason\":null}]}\n",
            "data: {\"id\":\"x\",\"object\":\"chat.completion.chunk\",\"model\":\"m\",\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"{\\\"city\\\":\"}}]},\"finish_reason\":null}]}\n",
            "data: {\"id\":\"x\",\"object\":\"chat.completion.chunk\",\"model\":\"m\",\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"\\\"Paris\\\"}\"}}]},\"finish_reason\":\"tool_calls\"}]}\n",
            "data: [DONE]"
        );
        let (sequence, history) = stream_text_and_tool_names(response_lines).await?;

        assert_eq!(sequence, vec!["text:Let me check.", "tool:get_weather"]);

        assert!(history
            .iter()
            .all(|m| m.id.is_some() && m.id == history[0].id));
        let tool_call = history
            .iter()
            .flat_map(|m| &m.content)
            .find_map(|c| match c {
                MessageContent::ToolRequest(r) => r.tool_call.as_ref().ok(),
                _ => None,
            })
            .expect("tool request should be present");
        assert_eq!(tool_call.arguments, Some(object!({"city": "Paris"})));
        Ok(())
    }

    #[tokio::test]
    async fn test_streaming_keeps_text_sent_after_tool_call_deltas() -> anyhow::Result<()> {
        let response_lines = concat!(
            "data: {\"id\":\"x\",\"object\":\"chat.completion.chunk\",\"model\":\"m\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",\"type\":\"function\",\"function\":{\"name\":\"get_weather\",\"arguments\":\"{\\\"city\\\":\"}}]},\"finish_reason\":null}]}\n",
            "data: {\"id\":\"x\",\"object\":\"chat.completion.chunk\",\"model\":\"m\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"Checking now.\",\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"\\\"Paris\\\"}\"}}]},\"finish_reason\":null}]}\n",
            "data: {\"id\":\"x\",\"object\":\"chat.completion.chunk\",\"model\":\"m\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n",
            "data: [DONE]"
        );
        let (sequence, _history) = stream_text_and_tool_names(response_lines).await?;

        assert_eq!(sequence, vec!["text:Checking now.", "tool:get_weather"]);
        Ok(())
    }

    #[tokio::test]
    async fn streamed_arguments_without_an_index_complete_the_call() -> anyhow::Result<()> {
        let lines = [
            r#"data: {"id":"x","object":"chat.completion.chunk","model":"m","choices":[{"index":0,"delta":{"tool_calls":[{"id":"call1","function":{"name":"weather","arguments":"{\"city\":"}}]}}]}"#,
            r#"data: {"id":"x","object":"chat.completion.chunk","model":"m","choices":[{"index":0,"delta":{"tool_calls":[{"function":{"arguments":"\"Paris\"}"}}]},"finish_reason":"tool_calls"}]}"#,
            "data: [DONE]",
        ];
        let stream = tokio_stream::iter(lines.map(|line| Ok(line.to_owned())));
        let mut messages = std::pin::pin!(response_to_streaming_message(stream));
        let message = messages.next().await.unwrap()?.0.unwrap();
        let call = message.content[0]
            .as_tool_request()
            .unwrap()
            .tool_call
            .as_ref()
            .unwrap();
        assert_eq!(call.arguments, Some(object!({"city":"Paris"})));
        Ok(())
    }

    #[test]
    fn unindexed_parallel_tool_deltas_require_an_unambiguous_match() {
        let mut calls = StreamingToolCalls::default();
        let deltas = |value| serde_json::from_value::<Vec<DeltaToolCall>>(value).unwrap();
        calls
            .merge(&deltas(json!([
                {"id":"a","function":{"name":"read"}},
                {"id":"b","function":{"name":"write"}}
            ])))
            .unwrap();
        let anonymous = deltas(json!([
            {"function":{"arguments":"A"}}, {"function":{"arguments":"B"}}
        ]));
        calls.merge(&anonymous).unwrap();
        calls
            .merge(&deltas(json!([{"id":"b","function":{"arguments":"!"}}])))
            .unwrap();
        assert_eq!(calls.calls[&0].2, "A");
        assert_eq!(calls.calls[&1].2, "B!");
        assert!(calls
            .merge(&deltas(json!([{"function":{"arguments":"?"}}])))
            .is_err());

        let mut indexed = StreamingToolCalls::default();
        indexed
            .merge(&deltas(json!([
                {"id":"a","index":1,"function":{"name":"read"}},
                {"id":"b","index":0,"function":{"name":"write"}}
            ])))
            .unwrap();
        assert!(indexed.merge(&anonymous).is_err());
        for conflict in [
            json!({"id":"a", "index":0, "function":{"arguments":"?"}}),
            json!({"id":"b", "function":{"name":"read"}}),
        ] {
            assert!(indexed.merge(&deltas(json!([conflict]))).is_err());
        }
        assert!(StreamingToolCalls::default()
            .merge(&deltas(json!([
                {"id":"a","index":0,"function":{"name":"read"}},
                {"id":"b","index":0,"function":{"name":"write"}}
            ])))
            .is_err());
    }

    #[tokio::test]
    async fn test_streaming_tool_call_without_tool_call_index() -> anyhow::Result<()> {
        let response_lines = concat!(
            "data: {\"id\":\"x\",\"object\":\"chat.completion.chunk\",\"model\":\"m\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"tool_calls\":[{\"id\":\"functions.get_weather:0\",\"type\":\"function\",\"function\":{\"name\":\"get_weather\",\"arguments\":\"{\\\"city\\\": \\\"Paris\\\"}\"}}]},\"finish_reason\":\"tool_calls\"}]}\n",
            "data: [DONE]"
        );
        let lines: Vec<String> = response_lines.lines().map(|s| s.to_string()).collect();
        let response_stream = tokio_stream::iter(lines.into_iter().map(Ok));
        let mut messages = std::pin::pin!(response_to_streaming_message(response_stream));

        let mut tool_calls = Vec::new();
        while let Some(result) = messages.next().await {
            let (message, _usage) = result?;
            if let Some(msg) = message {
                for content in &msg.content {
                    if let MessageContent::ToolRequest(request) = content {
                        let tool_call = request.tool_call.as_ref().expect("tool call should parse");
                        tool_calls.push((tool_call.name.to_string(), tool_call.arguments.clone()));
                    }
                }
            }
        }

        assert_eq!(tool_calls.len(), 1);
        assert_eq!(tool_calls[0].0, "get_weather");
        assert_eq!(tool_calls[0].1, Some(object!({"city": "Paris"})));
        Ok(())
    }

    #[tokio::test]
    async fn test_streaming_tool_call_keeps_a_name_arriving_after_the_id() -> anyhow::Result<()> {
        let initial = json!({
            "id": "x",
            "object": "chat.completion.chunk",
            "model": "m",
            "choices": [{
                "index": 0,
                "delta": {"tool_calls": [{
                    "index": 0,
                    "id": "call_1",
                    "type": "function",
                    "function": {"arguments": "{\"city\": \""}
                }]},
                "finish_reason": null
            }]
        });
        let named = json!({
            "id": "x",
            "object": "chat.completion.chunk",
            "model": "m",
            "choices": [{
                "index": 0,
                "delta": {"tool_calls": [{
                    "index": 0,
                    "function": {"name": "get_weather", "arguments": "Paris\"}"}
                }]},
                "finish_reason": "tool_calls"
            }]
        });
        let lines = vec![
            format!("data: {initial}"),
            format!("data: {named}"),
            "data: [DONE]".to_string(),
        ];
        let response_stream = tokio_stream::iter(lines.into_iter().map(Ok));
        let mut messages = std::pin::pin!(response_to_streaming_message(response_stream));

        let mut tool_calls = Vec::new();
        while let Some(result) = messages.next().await {
            let (message, _usage) = result?;
            if let Some(message) = message {
                for content in &message.content {
                    if let MessageContent::ToolRequest(request) = content {
                        let call = request.tool_call.as_ref().expect("tool call should parse");
                        tool_calls.push((call.name.to_string(), call.arguments.clone()));
                    }
                }
            }
        }

        assert_eq!(
            tool_calls,
            vec![("get_weather".to_string(), Some(object!({"city": "Paris"})))]
        );
        Ok(())
    }

    #[tokio::test]
    async fn test_streaming_multiple_tool_calls_without_tool_call_index() -> anyhow::Result<()> {
        let response_lines = concat!(
            "data: {\"id\":\"x\",\"object\":\"chat.completion.chunk\",\"model\":\"m\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"tool_calls\":[{\"id\":\"functions.get_weather:0\",\"type\":\"function\",\"function\":{\"name\":\"get_weather\",\"arguments\":\"{\\\"city\\\": \\\"Paris\\\"}\"}},{\"id\":\"functions.get_weather:1\",\"type\":\"function\",\"function\":{\"name\":\"get_weather\",\"arguments\":\"{\\\"city\\\": \\\"Tokyo\\\"}\"}}]},\"finish_reason\":\"tool_calls\"}]}\n",
            "data: [DONE]"
        );
        let lines: Vec<String> = response_lines.lines().map(|s| s.to_string()).collect();
        let response_stream = tokio_stream::iter(lines.into_iter().map(Ok));
        let mut messages = std::pin::pin!(response_to_streaming_message(response_stream));

        let mut tool_calls = Vec::new();
        while let Some(result) = messages.next().await {
            let (message, _usage) = result?;
            if let Some(msg) = message {
                for content in &msg.content {
                    if let MessageContent::ToolRequest(request) = content {
                        let tool_call = request.tool_call.as_ref().expect("tool call should parse");
                        tool_calls.push((tool_call.name.to_string(), tool_call.arguments.clone()));
                    }
                }
            }
        }

        assert_eq!(tool_calls.len(), 2);
        assert_eq!(tool_calls[0].0, "get_weather");
        assert_eq!(tool_calls[0].1, Some(object!({"city": "Paris"})));
        assert_eq!(tool_calls[1].0, "get_weather");
        assert_eq!(tool_calls[1].1, Some(object!({"city": "Tokyo"})));
        Ok(())
    }

    // Streaming counterpart: both fields in one delta must parse and yield
    // thinking content, not fail with "duplicate field `reasoning_content`".
    #[tokio::test]
    async fn test_streaming_chunk_with_both_reasoning_fields() -> anyhow::Result<()> {
        let response_lines = "data: {\"id\":\"x\",\"object\":\"chat.completion.chunk\",\"model\":\"m\",\"choices\":[{\"index\":0,\"delta\":{\"reasoning\":\"thinking...\",\"reasoning_content\":\"thinking...\"},\"finish_reason\":null}]}\ndata: [DONE]";
        let lines: Vec<String> = response_lines.lines().map(|s| s.to_string()).collect();
        let response_stream = tokio_stream::iter(lines.into_iter().map(Ok));
        let mut messages = std::pin::pin!(response_to_streaming_message(response_stream));

        let mut saw_thinking = false;
        while let Some(result) = messages.next().await {
            let (message, _usage) = result?;
            if let Some(msg) = message {
                for c in &msg.content {
                    if let MessageContent::Thinking(t) = c {
                        assert_eq!(t.thinking, "thinking...");
                        saw_thinking = true;
                    }
                }
            }
        }
        assert!(
            saw_thinking,
            "expected thinking content from merged reasoning fields"
        );
        Ok(())
    }

    #[test]
    fn test_delta_tool_call_function_accepts_null_arguments() {
        let raw = r#"{"arguments":null}"#;
        let parsed: DeltaToolCallFunction =
            serde_json::from_str(raw).expect("null arguments must deserialize");
        assert_eq!(parsed.arguments, "");

        let raw = r#"{}"#;
        let parsed: DeltaToolCallFunction =
            serde_json::from_str(raw).expect("missing arguments must deserialize");
        assert_eq!(parsed.arguments, "");

        let raw = r#"{"arguments":"{\"k\":1}"}"#;
        let parsed: DeltaToolCallFunction = serde_json::from_str(raw).unwrap();
        assert_eq!(parsed.arguments, "{\"k\":1}");
    }

    #[test]
    fn test_is_openai_responses_model_matches_reasoning_families() {
        for model in [
            "o3",
            "o3-mini",
            "o4-mini",
            "gpt-5",
            "gpt-5-pro",
            "gpt-5.4",
            "gpt-5.4-mini",
            "gpt-5-4",
            "gpt-5-2-pro",
            "gpt-6-astra",
            "gpt-6.1-sol",
            "openai/gpt-6-astra",
            "databricks-gpt-6-astra-high",
            "databricks-gpt-5.4",
            "gosling-gpt-5.4-high",
            "headless-gosling-o3-mini",
        ] {
            assert!(is_openai_responses_model(model), "{model} should match");
        }
    }

    #[test]
    fn test_is_openai_responses_model_rejects_other_families() {
        for model in [
            "gpt-4o",
            "claude-sonnet-4",
            "databricks-claude-sonnet-4",
            "llama-3-70b",
        ] {
            assert!(
                !is_openai_responses_model(model),
                "{model} should not match"
            );
        }
    }

    #[test]
    fn test_extract_reasoning_effort_for_responses_models() {
        for (model, expected_name, expected_effort) in [
            ("o3-none", "o3", Some("none")),
            ("o3-xhigh", "o3", Some("xhigh")),
            ("gpt-5.6-sol-ultra", "gpt-5.6-sol", Some("ultra")),
            ("gpt-6-astra-max", "gpt-6-astra", Some("max")),
            ("gpt-6.1-sol-max", "gpt-6.1-sol", Some("max")),
            ("gpt-5-low", "gpt-5", Some("low")),
            ("gpt-5.4", "gpt-5.4", None),
            (
                "databricks-gpt-5.4-high",
                "databricks-gpt-5.4",
                Some("high"),
            ),
            ("databricks-o3-low", "databricks-o3", Some("low")),
            ("gosling-gpt-5-high", "gosling-gpt-5", Some("high")),
            ("gpt-4o", "gpt-4o", None),
        ] {
            let (name, effort) = extract_reasoning_effort(model);
            assert_eq!(name, expected_name, "unexpected base model for {model}");
            assert_eq!(
                effort.as_deref(),
                expected_effort,
                "unexpected effort for {model}"
            );
        }
    }

    #[test]
    fn test_sanitize_function_name() {
        assert_eq!(sanitize_function_name("hello-world"), "hello-world");
        assert_eq!(sanitize_function_name("hello world"), "hello_world");
        assert_eq!(sanitize_function_name("hello@world"), "hello_world");
    }

    #[test]
    fn test_is_valid_function_name() {
        assert!(is_valid_function_name("hello-world"));
        assert!(is_valid_function_name("hello_world"));
        assert!(!is_valid_function_name("hello world"));
        assert!(!is_valid_function_name("hello@world"));
    }

    #[test]
    fn formatter_post_parse_error_history_is_wellformed() {
        use rmcp::model::{ErrorCode, ErrorData};
        let err = ErrorData::new(
            ErrorCode::INVALID_PARAMS,
            "Tool arguments for id call_bad must be a JSON object".to_string(),
            None,
        );
        // Shape the agent loop builds today for a failed parse:
        let request_msg = Message::assistant().with_tool_request("call_bad", Err(err.clone()));
        let mut final_resp = Message::user();
        final_resp.add_tool_response_with_metadata("call_bad", Err(err), None);
        let messages = vec![
            Message::user().with_text("do the thing"),
            request_msg,
            final_resp,
        ];

        let spec = format_messages(&messages, &ImageFormat::OpenAi);

        let mut open = std::collections::HashSet::new();
        for m in &spec {
            match m.get("role").and_then(|v| v.as_str()) {
                Some("assistant") => {
                    for tc in m
                        .get("tool_calls")
                        .and_then(|v| v.as_array())
                        .into_iter()
                        .flatten()
                    {
                        if let Some(id) = tc.get("id").and_then(|v| v.as_str()) {
                            open.insert(id.to_string());
                        }
                    }
                }
                Some("tool") => {
                    let id = m.get("tool_call_id").and_then(|v| v.as_str()).unwrap_or("");
                    assert!(open.contains(id), "orphan role:tool message for id {id:?}");
                }
                _ => {}
            }
        }
    }

    async fn streamed_message_ids(response_lines: &str) -> Vec<Option<String>> {
        let lines: Vec<String> = response_lines.lines().map(|s| s.to_string()).collect();
        let messages = response_to_streaming_message(tokio_stream::iter(lines.into_iter().map(Ok)));
        pin!(messages);
        let mut ids = Vec::new();
        while let Some(item) = messages.next().await {
            if let (Some(message), _) = item.unwrap() {
                ids.push(message.id);
            }
        }
        ids
    }

    const REUSED_ID_STREAM: &str = r#"
data: {"id":"chatcmpl-fx","object":"chat.completion.chunk","created":1,"model":"m","choices":[{"index":0,"delta":{"role":"assistant","content":"Hel"},"finish_reason":null}]}
data: {"id":"chatcmpl-fx","object":"chat.completion.chunk","created":1,"model":"m","choices":[{"index":0,"delta":{"content":"lo"},"finish_reason":null}]}
data: {"id":"chatcmpl-fx","object":"chat.completion.chunk","created":1,"model":"m","choices":[{"index":0,"delta":{},"finish_reason":"stop"}],"usage":{"prompt_tokens":1,"completion_tokens":1,"total_tokens":2}}
data: [DONE]
"#;

    #[tokio::test]
    async fn streamed_chunks_share_one_message_id_that_is_not_the_provider_id() {
        let ids = streamed_message_ids(REUSED_ID_STREAM).await;

        assert!(ids.len() >= 2);
        assert!(ids.iter().all(|id| id == &ids[0]));
        let id = ids[0]
            .as_deref()
            .expect("streamed message should carry an id");
        assert_ne!(id, "chatcmpl-fx");
    }

    #[tokio::test]
    async fn separate_streams_with_a_reused_provider_id_get_distinct_message_ids() {
        let first = streamed_message_ids(REUSED_ID_STREAM).await;
        let second = streamed_message_ids(REUSED_ID_STREAM).await;

        assert_ne!(first[0], second[0]);
    }

    #[tokio::test]
    async fn distinct_provider_ids_within_one_stream_stay_distinct() {
        let response_lines = r#"
data: {"id":"chunk-a","object":"chat.completion.chunk","created":1,"model":"m","choices":[{"index":0,"delta":{"content":"one"},"finish_reason":null}]}
data: {"id":"chunk-b","object":"chat.completion.chunk","created":1,"model":"m","choices":[{"index":0,"delta":{"content":"two"},"finish_reason":null}]}
data: {"id":"chunk-a","object":"chat.completion.chunk","created":1,"model":"m","choices":[{"index":0,"delta":{"content":"three"},"finish_reason":null}]}
data: [DONE]
"#;
        let ids = streamed_message_ids(response_lines).await;

        assert_eq!(ids.len(), 3);
        assert_ne!(ids[0], ids[1]);
        assert_eq!(ids[0], ids[2]);
    }

    #[tokio::test]
    async fn chunks_without_a_provider_id_keep_no_message_id() {
        let response_lines = r#"
data: {"object":"chat.completion.chunk","created":1,"model":"m","choices":[{"index":0,"delta":{"content":"anon"},"finish_reason":null}]}
data: [DONE]
"#;
        assert_eq!(streamed_message_ids(response_lines).await, vec![None]);
    }
}
