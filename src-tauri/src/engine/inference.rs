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

use super::access::EngineAccess;

pub const ACCEPT_SLOW_HEADER: &str = "X-NeuroBrix-Accept-Slow";
pub const ACCEPT_SLOW_HEADER_VALUE: &str = "1";
/// The engine's informational note on a reply (a max_tokens trimmed to the context end).
pub const NOTE_HEADER: &str = "X-NeuroBrix-Note";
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
    pub top_p: Option<f32>,
    #[serde(default)]
    pub top_k: Option<u32>,
    #[serde(default)]
    pub repetition_penalty: Option<f32>,
    #[serde(default)]
    pub seed: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enable_thinking: Option<bool>,
    #[serde(default)]
    pub accept_slow: bool,
}

/// Wire payload sent to `/v1/chat/completions`.
///
/// Optional sampling fields - notably `max_tokens` - are omitted when `None` so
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
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enable_thinking: Option<bool>,
}

/// Build the serialized `/v1/chat/completions` body for a chat stream request.
///
/// Omits `max_tokens` when unset (or `Some(0)`) so the engine applies the
/// container's own default generation budget, and forwards any explicit
/// positive user limit verbatim.
pub fn build_chat_completion_body(req: &ChatStreamRequest) -> ChatCompletionBody<'_> {
    ChatCompletionBody {
        model: &req.model,
        messages: &req.messages,
        stream: true,
        temperature: req.temperature,
        max_tokens: req.max_tokens.filter(|&n| n > 0),
        top_p: req.top_p,
        top_k: req.top_k,
        repetition_penalty: req.repetition_penalty,
        seed: req.seed,
        enable_thinking: req.enable_thinking,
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
    /// The engine compacted the history before this turn (its last chunk says so): the
    /// conversation shows it and resends the summary instead of the compacted messages.
    Compaction(Compaction),
    /// The engine's informational note on this reply (its `X-NeuroBrix-Note` header).
    Note {
        text: String,
    },
    /// Why the answer ended, as the engine says it (`length`: it reached its bound or the context end).
    Finish {
        reason: String,
    },
    Done,
    Cancelled,
    Error {
        message: String,
    },
}

/// The engine's announcement that it replaced the oldest messages of the history it was
/// sent by its own summary. `messages` is the head it built, ready to send: it stands for
/// the request's first `replaces` non-system messages. `compacted_messages`, `summary` and
/// `header` are for display; Studio composes nothing from them.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Compaction {
    #[serde(alias = "compacted_messages")]
    pub compacted_messages: u32,
    pub summary: String,
    pub header: String,
    pub replaces: u32,
    pub messages: Vec<HeadMessage>,
}

/// One message of a compaction's head, sent as the engine wrote it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HeadMessage {
    pub role: String,
    pub content: String,
}

/// What one streamed chunk carries.
#[derive(Debug, Default)]
pub struct SseChunk {
    /// Generated text and reasoning, when the chunk carries any.
    pub delta: Option<(String, Option<String>)>,
    /// The engine's compaction, on the last chunk of a compacted turn.
    pub compaction: Option<Compaction>,
    /// A `compaction` field that does not hold the contract, said by name.
    pub compaction_error: Option<String>,
    /// Why the answer ended, on the chunk that ends it.
    pub finish_reason: Option<String>,
}

/// The engine's note on a reply, when its headers carry one.
pub fn engine_note(headers: &reqwest::header::HeaderMap) -> Option<String> {
    headers
        .get(NOTE_HEADER)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(str::to_owned)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImageGenRequest {
    pub base_url: String,
    pub model: String,
    pub prompt: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub negative_prompt: Option<String>,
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
        access: &EngineAccess,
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

        let body = build_chat_completion_body(&req);

        let endpoint = format!("{}/chat/completions", req.base_url.trim_end_matches('/'));
        let mut request_builder = access.post(&client, &endpoint).json(&body);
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

        if let Some(text) = engine_note(resp.headers()) {
            let _ = on_event.send(StreamEvent::Note { text });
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
                                    let chunk = parse_sse_chunk(payload);
                                    if let Some((content, reasoning)) = chunk.delta {
                                        let _ = on_event.send(StreamEvent::Delta { content, reasoning });
                                    }
                                    if let Some(reason) = chunk.finish_reason {
                                        let _ = on_event.send(StreamEvent::Finish { reason });
                                    }
                                    if let Some(compaction) = chunk.compaction {
                                        let _ = on_event.send(StreamEvent::Compaction(compaction));
                                    }
                                    if let Some(message) = chunk.compaction_error {
                                        let _ = on_event.send(StreamEvent::Error { message });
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
        access: &EngineAccess,
        output_dir: &Path,
    ) -> Result<GeneratedMedia, String> {
        let _ = self.cancel();
        let (tx, rx) = oneshot::channel::<()>();
        {
            let mut guard = self.cancel_tx.lock().expect("inference cancel lock");
            *guard = Some(tx);
        }
        generate_image_with_cancel(req, access, output_dir, Some(rx)).await
    }
}

pub fn parse_sse_chunk(payload: &str) -> SseChunk {
    let Ok(val) = serde_json::from_str::<serde_json::Value>(payload) else {
        return SseChunk::default();
    };
    let delta = val
        .get("choices")
        .and_then(|c| c.get(0))
        .and_then(|c| c.get("delta"))
        .and_then(|delta| {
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
            (!content.is_empty() || reasoning.is_some()).then_some((content, reasoning))
        });
    let (compaction, compaction_error) = match val.get("compaction") {
        None | Some(serde_json::Value::Null) => (None, None),
        Some(raw) => match serde_json::from_value::<Compaction>(raw.clone()) {
            Ok(c) => (Some(c), None),
            Err(err) => (
                None,
                Some(format!(
                    "The engine compacted this conversation, but its announcement does not hold \
                     compacted_messages, summary, header, replaces and messages ({err}); Studio cannot \
                     resend its summary."
                )),
            ),
        },
    };
    let finish_reason = val
        .get("choices")
        .and_then(|c| c.get(0))
        .and_then(|c| c.get("finish_reason"))
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned);
    SseChunk {
        delta,
        compaction,
        compaction_error,
        finish_reason,
    }
}

/// Build the JSON payload sent to `/v1/images/generations`.
pub fn build_image_generation_body(req: &ImageGenRequest) -> serde_json::Value {
    let mut body = serde_json::json!({
        "model": req.model,
        "prompt": req.prompt,
        "response_format": "b64_json",
    });
    if let Some(neg) = req
        .negative_prompt
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        body["negative_prompt"] = serde_json::json!(neg);
    }
    if let Some(size) = &req.size {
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
    body
}

async fn generate_image_with_cancel(
    req: ImageGenRequest,
    access: &EngineAccess,
    output_dir: &Path,
    mut cancel_rx: Option<oneshot::Receiver<()>>,
) -> Result<GeneratedMedia, String> {
    let body = build_image_generation_body(&req);

    let client = build_image_client(req.accept_slow).map_err(|e| e.to_string())?;

    let endpoint = format!("{}/images/generations", req.base_url.trim_end_matches('/'));
    let mut request_builder = access.post(&client, &endpoint).json(&body);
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
        let parsed = parse_sse_chunk(chunk);
        let (content, reasoning) = parsed.delta.expect("valid delta");
        assert_eq!(content, "Hello");
        assert_eq!(reasoning.as_deref(), Some("Thinking"));
        assert!(parsed.compaction.is_none());
    }

    #[test]
    fn ignores_empty_deltas() {
        let chunk = r#"{"choices":[{"delta":{}}]}"#;
        let parsed = parse_sse_chunk(chunk);
        assert!(parsed.delta.is_none());
        assert!(parsed.compaction.is_none());
    }

    #[test]
    fn the_last_chunk_announces_a_compaction_the_engine_made() {
        let chunk = r#"{"choices":[{"delta":{},"finish_reason":"stop"}],"compaction":{"compacted_messages":4,"summary":"We spoke of Paris.","header":"[Compacted:]","replaces":5,"messages":[{"role":"user","content":"[Compacted:]\nWe spoke of Paris.\n\nAnd Rome?"}]}}"#;
        let parsed = parse_sse_chunk(chunk);
        assert!(parsed.delta.is_none());
        let c = parsed.compaction.expect("the compaction is read");
        assert_eq!(c.compacted_messages, 4);
        assert_eq!(c.replaces, 5);
        assert_eq!(
            c.messages,
            vec![HeadMessage {
                role: "user".into(),
                content: "[Compacted:]\nWe spoke of Paris.\n\nAnd Rome?".into()
            }]
        );
        let event = serde_json::to_value(StreamEvent::Compaction(c)).expect("event");
        assert_eq!(event["event"], "compaction");
        assert_eq!(event["compactedMessages"], 4);
        assert_eq!(event["messages"][0]["role"], "user");
    }

    #[test]
    fn the_chunk_that_ends_the_answer_says_why() {
        let chunk = r#"{"choices":[{"delta":{},"finish_reason":"length"}]}"#;
        assert_eq!(
            parse_sse_chunk(chunk).finish_reason.as_deref(),
            Some("length")
        );
        let mid = r#"{"choices":[{"delta":{"content":"a"},"finish_reason":null}]}"#;
        assert!(parse_sse_chunk(mid).finish_reason.is_none());
        let event = serde_json::to_value(StreamEvent::Finish {
            reason: "length".into(),
        })
        .expect("event");
        assert_eq!(
            event,
            serde_json::json!({"event": "finish", "reason": "length"})
        );
    }

    #[test]
    fn the_engine_note_header_is_read_and_an_empty_one_is_none() {
        let mut headers = reqwest::header::HeaderMap::new();
        assert!(engine_note(&headers).is_none());
        headers.insert(NOTE_HEADER, "  ".parse().expect("value"));
        assert!(engine_note(&headers).is_none());
        headers.insert(
            NOTE_HEADER,
            "max_tokens 9000 is past the context"
                .parse()
                .expect("value"),
        );
        assert_eq!(
            engine_note(&headers).as_deref(),
            Some("max_tokens 9000 is past the context")
        );
        let event = serde_json::to_value(StreamEvent::Note { text: "n".into() }).expect("event");
        assert_eq!(event, serde_json::json!({"event": "note", "text": "n"}));
    }

    #[test]
    fn a_compaction_without_its_head_is_a_named_contract_error() {
        let chunk =
            r#"{"choices":[],"compaction":{"compacted_messages":4,"summary":"s","header":"h"}}"#;
        let err = parse_sse_chunk(chunk)
            .compaction_error
            .expect("refused by name");
        assert!(err.contains("replaces and messages"), "{err}");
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

    fn sample_chat_request(max_tokens: Option<u32>) -> ChatStreamRequest {
        ChatStreamRequest {
            base_url: "http://127.0.0.1:8765/v1".into(),
            model: "TinyLlama/TinyLlama-1.1B-Chat-v1.0".into(),
            messages: vec![ChatMessagePayload {
                role: "user".into(),
                content: "What is the capital of France?".into(),
            }],
            temperature: Some(0.7),
            max_tokens,
            top_p: Some(0.95),
            top_k: None,
            repetition_penalty: None,
            seed: None,
            enable_thinking: None,
            accept_slow: false,
        }
    }

    #[test]
    fn default_chat_request_omits_max_tokens_from_serialized_body() {
        let req = sample_chat_request(None);
        let body = build_chat_completion_body(&req);
        let json = serde_json::to_value(&body).expect("serialize chat body");
        let obj = json.as_object().expect("json object");
        assert!(
            !obj.contains_key("max_tokens"),
            "default chat payload must omit max_tokens, got: {json}"
        );
    }

    #[test]
    fn explicit_max_tokens_is_forwarded_verbatim() {
        let req = sample_chat_request(Some(512));
        let body = build_chat_completion_body(&req);
        let json = serde_json::to_value(&body).expect("serialize chat body");
        assert_eq!(json.get("max_tokens"), Some(&serde_json::json!(512)));
    }

    #[test]
    fn zero_max_tokens_is_omitted_from_serialized_body() {
        let req = sample_chat_request(Some(0));
        let body = build_chat_completion_body(&req);
        let json = serde_json::to_value(&body).expect("serialize chat body");
        assert!(!json.as_object().expect("object").contains_key("max_tokens"));
    }

    #[test]
    fn enable_thinking_is_omitted_when_none_and_forwarded_when_set() {
        let mut req = sample_chat_request(None);
        let omitted = serde_json::to_value(build_chat_completion_body(&req)).expect("serialize");
        assert!(!omitted
            .as_object()
            .expect("obj")
            .contains_key("enable_thinking"));

        req.enable_thinking = Some(true);
        let on = serde_json::to_value(build_chat_completion_body(&req)).expect("serialize");
        assert_eq!(on.get("enable_thinking"), Some(&serde_json::json!(true)));

        req.enable_thinking = Some(false);
        let off = serde_json::to_value(build_chat_completion_body(&req)).expect("serialize");
        assert_eq!(off.get("enable_thinking"), Some(&serde_json::json!(false)));
    }

    #[test]
    fn image_generation_body_forwards_non_empty_negative_prompt() {
        let base = ImageGenRequest {
            base_url: "http://127.0.0.1:8765/v1".into(),
            model: "PixArt-XL-2-1024-MS".into(),
            prompt: "a red apple".into(),
            negative_prompt: Some("   ".into()),
            size: Some("1024x1024".into()),
            steps: Some(20),
            guidance_scale: Some(7.5),
            seed: Some(42),
            accept_slow: false,
        };
        let blank = build_image_generation_body(&base);
        assert!(!blank
            .as_object()
            .expect("obj")
            .contains_key("negative_prompt"));

        let mut with_neg = base;
        with_neg.negative_prompt = Some("blurry, artifacts".into());
        let body = build_image_generation_body(&with_neg);
        assert_eq!(
            body.get("negative_prompt"),
            Some(&serde_json::json!("blurry, artifacts"))
        );
    }
}
