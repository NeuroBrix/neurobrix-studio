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
    pub max_tokens: Option<u32>,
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

        let mut body = serde_json::json!({
            "model": req.model,
            "messages": req.messages,
            "stream": true,
        });
        if let Some(temp) = req.temperature {
            body["temperature"] = serde_json::json!(temp);
        }
        if let Some(max_t) = req.max_tokens {
            body["max_tokens"] = serde_json::json!(max_t);
        }
        if let Some(top_p) = req.top_p {
            body["top_p"] = serde_json::json!(top_p);
        }
        if let Some(top_k) = req.top_k {
            body["top_k"] = serde_json::json!(top_k);
        }
        if let Some(rep) = req.repetition_penalty {
            body["repetition_penalty"] = serde_json::json!(rep);
        }
        if let Some(seed) = req.seed {
            body["seed"] = serde_json::json!(seed);
        }

        let client = reqwest::Client::builder()
            .connect_timeout(CONNECT_TIMEOUT)
            .build()
            .map_err(|e| e.to_string())?;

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
}
