//! Typed HTTP/SSE inference client proxying Studio requests to `neurobrix serve --http`.
//!
//! Routing inference through Rust avoids webview CORS restrictions across macOS, Linux,
//! and Windows while supporting explicit cancellation and direct disk saving of media outputs.

use base64::Engine as _;
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tauri::ipc::Channel;
use tokio::sync::oneshot;

pub const ACCEPT_SLOW_HEADER: &str = "X-NeuroBrix-Accept-Slow";
pub const ACCEPT_SLOW_HEADER_VALUE: &str = "1";
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
pub const STANDARD_IMAGE_TIMEOUT: Duration = Duration::from_secs(600);

/// Return the total HTTP request timeout for `/v1/images/generations`.
///
/// Standard requests keep a 10-minute upper bound. Consented slow requests
/// (`accept_slow = true`) omit the total request deadline because execution
/// may legitimately exceed an hour; connection establishment still uses
/// [`CONNECT_TIMEOUT`] and cancellation is handled via [`InferenceManager::cancel`].
pub fn image_request_timeout(accept_slow: bool) -> Option<Duration> {
    if accept_slow {
        None
    } else {
        Some(STANDARD_IMAGE_TIMEOUT)
    }
}

fn build_image_client(accept_slow: bool) -> Result<reqwest::Client, reqwest::Error> {
    let mut builder = reqwest::Client::builder().connect_timeout(CONNECT_TIMEOUT);
    if let Some(timeout) = image_request_timeout(accept_slow) {
        builder = builder.timeout(timeout);
    }
    builder.build()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatMessagePayload {
    pub role: String,
    pub content: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatStreamRequest {
    pub base_url: String,
    pub model: String,
    pub messages: Vec<ChatMessagePayload>,
    pub temperature: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_length: Option<u32>,
    pub top_p: Option<f32>,
    #[serde(default)]
    pub top_k: Option<u32>,
    #[serde(default)]
    pub repetition_penalty: Option<f32>,
    #[serde(default)]
    pub seed: Option<i64>,
    #[serde(default)]
    pub accept_slow: bool,
}

/// Wire payload sent to `/v1/chat/completions`.
///
/// Optional sampling fields — notably `max_tokens` — are omitted when `None` so
/// the engine applies the container's own default generation budget.
#[derive(Debug, Clone, Serialize)]
pub struct ChatCompletionBody<'a> {
    pub model: &'a str,
    pub messages: &'a [ChatMessagePayload],
    pub stream: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub temperature: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub top_p: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub top_k: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repetition_penalty: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seed: Option<i64>,
}

/// Conservatively estimate prompt token count for context-budget clamping.
pub fn estimate_prompt_tokens(messages: &[ChatMessagePayload]) -> u32 {
    if messages.is_empty() {
        return 0;
    }
    let per_msg_total: u32 = messages
        .iter()
        .map(|msg| {
            let char_count = u32::try_from(msg.content.chars().count()).unwrap_or(u32::MAX);
            char_count.div_ceil(4).saturating_add(4)
        })
        .fold(0u32, u32::saturating_add);
    per_msg_total.saturating_add(2)
}

/// Resolve the `max_tokens` field for `/v1/chat/completions`.
///
/// - When `requested` is `None` or `Some(0)`, returns `None` so `"max_tokens"` is omitted.
/// - When `context_length` is known (`Some(ctx)` with `ctx > 0`), clamps `requested`
///   to `ctx - estimated_prompt_tokens` (or omits if no positive budget remains).
/// - When `context_length` is unknown (`None`), forwards `requested` verbatim without
///   applying any hardcoded fallback context length.
pub fn clamp_max_tokens(
    requested: Option<u32>,
    context_length: Option<u32>,
    estimated_prompt_tokens: u32,
) -> Option<u32> {
    let req = requested.filter(|&n| n > 0)?;
    let Some(ctx) = context_length.filter(|&n| n > 0) else {
        return Some(req);
    };
    let budget = ctx.saturating_sub(estimated_prompt_tokens);
    if budget == 0 {
        None
    } else {
        Some(req.min(budget))
    }
}

fn positive_u32(val: Option<&serde_json::Value>) -> Option<u32> {
    val.and_then(serde_json::Value::as_u64)
        .and_then(|n| u32::try_from(n).ok())
        .filter(|&n| n > 0)
}

fn context_length_from_model_obj(obj: &serde_json::Value) -> Option<u32> {
    const DIRECT_KEYS: [&str; 5] = [
        "context_length",
        "session_reach",
        "max_model_len",
        "max_context_length",
        "context_window",
    ];
    for key in DIRECT_KEYS {
        if let Some(n) = positive_u32(obj.get(key)) {
            return Some(n);
        }
    }
    if let Some(nbx) = obj.get("neurobrix") {
        for key in ["context_length", "session_reach", "max_context"] {
            if let Some(n) = positive_u32(nbx.get(key)) {
                return Some(n);
            }
        }
    }
    None
}

/// Extract a model's reported context length from an engine `/v1/models` JSON payload.
pub fn extract_model_context_length(models_json: &serde_json::Value, model_id: &str) -> Option<u32> {
    if let Some(items) = models_json.get("data").and_then(serde_json::Value::as_array) {
        if let Some(matched) = items
            .iter()
            .find(|item| item.get("id").and_then(serde_json::Value::as_str) == Some(model_id))
        {
            return context_length_from_model_obj(matched);
        }
        if items.len() == 1 {
            return context_length_from_model_obj(&items[0]);
        }
        return None;
    }
    context_length_from_model_obj(models_json)
}

async fn probe_model_context_length(
    client: &reqwest::Client,
    base_url: &str,
    model_id: &str,
) -> Option<u32> {
    let url = format!("{}/models", base_url.trim_end_matches('/'));
    let resp = client
        .get(&url)
        .timeout(Duration::from_secs(2))
        .send()
        .await
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let json = resp.json::<serde_json::Value>().await.ok()?;
    extract_model_context_length(&json, model_id)
}

/// Build the serialized `/v1/chat/completions` body for a chat stream request.
pub fn build_chat_completion_body(
    req: &ChatStreamRequest,
    resolved_context_length: Option<u32>,
) -> ChatCompletionBody<'_> {
    let effective_context = match (req.context_length, resolved_context_length) {
        (Some(a), Some(b)) if a > 0 && b > 0 => Some(a.min(b)),
        (Some(a), _) if a > 0 => Some(a),
        (_, Some(b)) if b > 0 => Some(b),
        _ => None,
    };
    let estimated_prompt = estimate_prompt_tokens(&req.messages);
    let max_tokens = clamp_max_tokens(req.max_tokens, effective_context, estimated_prompt);

    ChatCompletionBody {
        model: &req.model,
        messages: &req.messages,
        stream: true,
        temperature: req.temperature,
        max_tokens,
        top_p: req.top_p,
        top_k: req.top_k,
        repetition_penalty: req.repetition_penalty,
        seed: req.seed,
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum StreamEvent {
    Delta {
        content: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        reasoning: Option<String>,
    },
    Done,
    Cancelled,
    Error {
        message: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImageGenRequest {
    pub base_url: String,
    pub model: String,
    pub prompt: String,
    pub size: Option<String>,
    pub steps: Option<u32>,
    #[serde(default)]
    pub guidance_scale: Option<f32>,
    pub seed: Option<i64>,
    #[serde(default)]
    pub accept_slow: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GeneratedMedia {
    pub data_url: String,
    pub saved_path: String,
    pub mime_type: String,
}

#[derive(Default)]
pub struct InferenceManager {
    cancel_tx: Mutex<Option<oneshot::Sender<()>>>,
}

impl InferenceManager {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) -> bool {
        let mut guard = self.cancel_tx.lock().expect("inference cancel lock");
        if let Some(tx) = guard.take() {
            let _ = tx.send(());
            true
        } else {
            false
        }
    }

    pub async fn chat_stream(
        &self,
        req: ChatStreamRequest,
        on_event: Channel<StreamEvent>,
    ) -> Result<(), String> {
        // Cancel any previous stream cleanly before starting a new one.
        let _ = self.cancel();
        let (tx, mut rx) = oneshot::channel::<()>();
        {
            let mut guard = self.cancel_tx.lock().expect("inference cancel lock");
            *guard = Some(tx);
        }

        let client = reqwest::Client::builder()
            .connect_timeout(CONNECT_TIMEOUT)
            .build()
            .map_err(|e| e.to_string())?;

        // Only probe `/v1/models` when the user explicitly requested `max_tokens`
        // so default requests incur zero extra round trips.
        let probed_context_length = if req.max_tokens.filter(|&n| n > 0).is_some() {
            probe_model_context_length(&client, &req.base_url, &req.model).await
        } else {
            None
        };
        let body = build_chat_completion_body(&req, probed_context_length);

        let endpoint = format!("{}/chat/completions", req.base_url.trim_end_matches('/'));
        let mut request_builder = client.post(&endpoint).json(&body);
        if req.accept_slow {
            request_builder = request_builder.header(ACCEPT_SLOW_HEADER, ACCEPT_SLOW_HEADER_VALUE);
        }
        let resp = tokio::select! {
            _ = &mut rx => {
                let _ = on_event.send(StreamEvent::Cancelled);
                return Ok(());
            }
            sent = request_builder.send() => match sent {
                Ok(r) => r,
                Err(err) => {
                    let msg = format!("Could not reach inference endpoint: {err}");
                    let _ = on_event.send(StreamEvent::Error {
                        message: msg.clone(),
                    });
                    return Err(msg);
                }
            }
        };

        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            let msg = format!("Engine returned HTTP {status}: {text}");
            let _ = on_event.send(StreamEvent::Error {
                message: msg.clone(),
            });
            return Err(msg);
        }

        let mut stream = resp.bytes_stream();
        let mut buffer = String::new();

        loop {
            tokio::select! {
                _ = &mut rx => {
                    let _ = on_event.send(StreamEvent::Cancelled);
                    return Ok(());
                }
                maybe_chunk = stream.next() => {
                    match maybe_chunk {
                        None => {
                            let _ = on_event.send(StreamEvent::Done);
                            return Ok(());
                        }
                        Some(Err(err)) => {
                            let msg = format!("Stream interrupted: {err}");
                            let _ = on_event.send(StreamEvent::Error { message: msg.clone() });
                            return Err(msg);
                        }
                        Some(Ok(bytes)) => {
                            buffer.push_str(&String::from_utf8_lossy(&bytes));
                            while let Some(pos) = buffer.find('\n') {
                                let line = buffer[..pos].trim().to_owned();
                                buffer.drain(..=pos);
                                if line.is_empty() || line.starts_with(':') {
                                    continue;
                                }
                                if let Some(data) = line.strip_prefix("data:") {
                                    let payload = data.trim();
                                    if payload == "[DONE]" {
                                        let _ = on_event.send(StreamEvent::Done);
                                        return Ok(());
                                    }
                                    if let Some((content, reasoning)) = parse_sse_delta(payload) {
                                        let _ = on_event.send(StreamEvent::Delta { content, reasoning });
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    /// Call `/v1/images/generations` with explicit cancellation via [`Self::cancel`]
    /// and persist the resulting PNG into `output_dir`.
    pub async fn generate_image(
        &self,
        req: ImageGenRequest,
        output_dir: &Path,
    ) -> Result<GeneratedMedia, String> {
        let _ = self.cancel();
        let (tx, rx) = oneshot::channel::<()>();
        {
            let mut guard = self.cancel_tx.lock().expect("inference cancel lock");
            *guard = Some(tx);
        }
        generate_image_with_cancel(req, output_dir, Some(rx)).await
    }
}

pub fn parse_sse_delta(payload: &str) -> Option<(String, Option<String>)> {
    let val: serde_json::Value = serde_json::from_str(payload).ok()?;
    let delta = val.get("choices")?.get(0)?.get("delta")?;
    let content = delta
        .get("content")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("")
        .to_owned();
    let reasoning = delta
        .get("reasoning_content")
        .and_then(serde_json::Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    if content.is_empty() && reasoning.is_none() {
        None
    } else {
        Some((content, reasoning))
    }
}

async fn generate_image_with_cancel(
    req: ImageGenRequest,
    output_dir: &Path,
    mut cancel_rx: Option<oneshot::Receiver<()>>,
) -> Result<GeneratedMedia, String> {
    let mut body = serde_json::json!({
        "model": req.model,
        "prompt": req.prompt,
        "response_format": "b64_json",
    });
    if let Some(size) = req.size {
        body["size"] = serde_json::json!(size);
    }
    if let Some(steps) = req.steps {
        body["steps"] = serde_json::json!(steps);
    }
    if let Some(guidance) = req.guidance_scale {
        body["guidance_scale"] = serde_json::json!(guidance);
    }
    if let Some(seed) = req.seed {
        body["seed"] = serde_json::json!(seed);
    }

    let client = build_image_client(req.accept_slow).map_err(|e| e.to_string())?;

    let endpoint = format!("{}/images/generations", req.base_url.trim_end_matches('/'));
    let mut request_builder = client.post(&endpoint).json(&body);
    if req.accept_slow {
        request_builder = request_builder.header(ACCEPT_SLOW_HEADER, ACCEPT_SLOW_HEADER_VALUE);
    }
    let resp = match cancel_rx.as_mut() {
        Some(rx) => tokio::select! {
            _ = rx => return Err("Image generation cancelled.".to_owned()),
            sent = request_builder.send() => sent.map_err(|e| format!("Image generation request failed: {e}"))?,
        },
        None => request_builder
            .send()
            .await
            .map_err(|e| format!("Image generation request failed: {e}"))?,
    };

    if !resp.status().is_success() {
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        return Err(format!("Engine returned HTTP {status}: {text}"));
    }

    let val: serde_json::Value = match cancel_rx.as_mut() {
        Some(rx) => tokio::select! {
            _ = rx => return Err("Image generation cancelled.".to_owned()),
            decoded = resp.json() => decoded.map_err(|e| format!("Failed to decode image response: {e}"))?,
        },
        None => resp
            .json()
            .await
            .map_err(|e| format!("Failed to decode image response: {e}"))?,
    };
    let b64 = val
        .get("data")
        .and_then(|d| d.get(0))
        .and_then(|item| item.get("b64_json"))
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| "Engine response did not include base64 image data.".to_owned())?;

    let raw_bytes = base64::engine::general_purpose::STANDARD
        .decode(b64)
        .map_err(|e| format!("Invalid base64 image payload: {e}"))?;

    std::fs::create_dir_all(output_dir)
        .map_err(|e| format!("Could not create outputs dir: {e}"))?;
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis());
    let file_path = output_dir.join(format!("image_{ts}.png"));
    std::fs::write(&file_path, &raw_bytes)
        .map_err(|e| format!("Could not write generated image: {e}"))?;

    Ok(GeneratedMedia {
        data_url: format!("data:image/png;base64,{b64}"),
        saved_path: file_path.to_string_lossy().into_owned(),
        mime_type: "image/png".to_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_openai_sse_content_and_reasoning() {
        let chunk = r#"{"choices":[{"delta":{"content":"Hello","reasoning_content":"Thinking"}}]}"#;
        let parsed = parse_sse_delta(chunk).expect("valid delta");
        assert_eq!(parsed.0, "Hello");
        assert_eq!(parsed.1.as_deref(), Some("Thinking"));
    }

    #[test]
    fn ignores_empty_deltas() {
        let chunk = r#"{"choices":[{"delta":{}}]}"#;
        assert!(parse_sse_delta(chunk).is_none());
    }

    #[test]
    fn accept_slow_defaults_false_and_deserializes_true() {
        let default_chat: ChatStreamRequest = serde_json::from_str(
            r#"{"baseUrl":"http://127.0.0.1:8765/v1","model":"m","messages":[]}"#,
        )
        .expect("default chat request");
        assert!(!default_chat.accept_slow);

        let consented_chat: ChatStreamRequest = serde_json::from_str(
            r#"{"baseUrl":"http://127.0.0.1:8765/v1","model":"m","messages":[],"acceptSlow":true}"#,
        )
        .expect("consented chat request");
        assert!(consented_chat.accept_slow);

        let consented_image: ImageGenRequest = serde_json::from_str(
            r#"{"baseUrl":"http://127.0.0.1:8765/v1","model":"m","prompt":"cat","acceptSlow":true}"#,
        )
        .expect("consented image request");
        assert!(consented_image.accept_slow);
    }

    #[test]
    fn image_timeout_policy_disables_total_deadline_only_when_accept_slow() {
        assert_eq!(image_request_timeout(false), Some(STANDARD_IMAGE_TIMEOUT));
        assert_eq!(image_request_timeout(true), None);
        assert!(build_image_client(false).is_ok());
        assert!(build_image_client(true).is_ok());
    }

    fn sample_chat_request(max_tokens: Option<u32>, context_length: Option<u32>) -> ChatStreamRequest {
        ChatStreamRequest {
            base_url: "http://127.0.0.1:8765/v1".into(),
            model: "TinyLlama/TinyLlama-1.1B-Chat-v1.0".into(),
            messages: vec![ChatMessagePayload {
                role: "user".into(),
                content: "What is the capital of France?".into(),
            }],
            temperature: Some(0.7),
            max_tokens,
            context_length,
            top_p: Some(0.95),
            top_k: None,
            repetition_penalty: None,
            seed: None,
            accept_slow: false,
        }
    }

    #[test]
    fn default_chat_request_omits_max_tokens_from_serialized_body() {
        let req = sample_chat_request(None, Some(2048));
        let body = build_chat_completion_body(&req, None);
        let json = serde_json::to_value(&body).expect("serialize chat body");
        let obj = json.as_object().expect("json object");
        assert!(
            !obj.contains_key("max_tokens"),
            "default chat payload must omit max_tokens, got: {json}"
        );
    }

    #[test]
    fn explicit_max_tokens_within_context_is_serialized() {
        let req = sample_chat_request(Some(256), Some(2048));
        let body = build_chat_completion_body(&req, None);
        let json = serde_json::to_value(&body).expect("serialize chat body");
        assert_eq!(json.get("max_tokens"), Some(&serde_json::json!(256)));
    }

    #[test]
    fn explicit_max_tokens_clamped_to_engine_reported_context_budget() {
        let models_payload = serde_json::json!({
            "object": "list",
            "data": [{
                "id": "TinyLlama/TinyLlama-1.1B-Chat-v1.0",
                "neurobrix": { "session_reach": 2048 }
            }]
        });
        let reported_ctx = extract_model_context_length(
            &models_payload,
            "TinyLlama/TinyLlama-1.1B-Chat-v1.0",
        );
        assert_eq!(reported_ctx, Some(2048));

        let req = sample_chat_request(Some(4096), None);
        let estimated_prompt = estimate_prompt_tokens(&req.messages);
        let body = build_chat_completion_body(&req, reported_ctx);
        let json = serde_json::to_value(&body).expect("serialize chat body");
        let sent_max_tokens = json
            .get("max_tokens")
            .and_then(serde_json::Value::as_u64)
            .expect("clamped max_tokens present") as u32;
        assert_eq!(sent_max_tokens, 2048 - estimated_prompt);
        assert!(sent_max_tokens + estimated_prompt <= 2048);
    }

    #[test]
    fn explicit_max_tokens_uses_no_hardcoded_fallback_when_context_length_unknown() {
        let models_without_ctx = serde_json::json!({
            "object": "list",
            "data": [{
                "id": "TinyLlama/TinyLlama-1.1B-Chat-v1.0",
                "neurobrix": { "family": "llm" }
            }]
        });
        assert_eq!(
            extract_model_context_length(
                &models_without_ctx,
                "TinyLlama/TinyLlama-1.1B-Chat-v1.0",
            ),
            None
        );

        let req = sample_chat_request(Some(8192), None);
        let body = build_chat_completion_body(&req, None);
        let json = serde_json::to_value(&body).expect("serialize chat body");
        assert_eq!(json.get("max_tokens"), Some(&serde_json::json!(8192)));
    }
}
