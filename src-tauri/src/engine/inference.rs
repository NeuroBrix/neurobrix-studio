//! Typed HTTP/SSE inference client proxying Studio requests to `neurobrix serve --http`.
//!
//! Routing inference through Rust avoids webview CORS restrictions across macOS, Linux,
//! and Windows while supporting explicit cancellation and direct disk saving of media outputs.

use base64::Engine as _;
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::json;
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
/// A cold image or video generation on a CPU or Metal plan can take most of an hour.
pub const STANDARD_MEDIA_TIMEOUT: Duration = Duration::from_secs(3600);

/// Return the total HTTP request timeout for a media route.
///
/// Standard requests keep a one-hour upper bound. Consented slow requests
/// (`accept_slow = true`) omit the total request deadline because execution
/// may legitimately exceed an hour; connection establishment still uses
/// [`CONNECT_TIMEOUT`] and cancellation is handled via [`InferenceManager::cancel`].
pub fn media_request_timeout(accept_slow: bool) -> Option<Duration> {
    if accept_slow {
        None
    } else {
        Some(STANDARD_MEDIA_TIMEOUT)
    }
}

fn build_media_client(accept_slow: bool) -> Result<reqwest::Client, reqwest::Error> {
    let mut builder = reqwest::Client::builder().connect_timeout(CONNECT_TIMEOUT);
    if let Some(timeout) = media_request_timeout(accept_slow) {
        builder = builder.timeout(timeout);
    }
    builder.build()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatMessagePayload {
    pub role: String,
    pub content: String,
    #[serde(default)]
    pub attachments: Vec<Attachment>,
}

/// What a file sent with a message is, as the engine's chat route names its parts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AttachmentKind {
    Image,
    Audio,
    Video,
}

/// A file the user sent with a message, whole, as a data URL.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Attachment {
    pub kind: AttachmentKind,
    pub name: String,
    pub data_url: String,
}

/// The media type and the base64 text of a `data:<type>;base64,<text>` URL.
fn split_data_url(url: &str) -> Result<(&str, &str), String> {
    url.strip_prefix("data:")
        .and_then(|rest| rest.split_once(";base64,"))
        .ok_or_else(|| "The attached file is not a base64 data URL.".to_owned())
}

/// The `format` the chat route takes beside a sound: the name of its container.
fn audio_format(mime: &str) -> &str {
    match mime.split(';').next().unwrap_or(mime) {
        "audio/mpeg" => "mp3",
        "audio/mp4" | "audio/x-m4a" => "m4a",
        other => other
            .trim_start_matches("audio/")
            .trim_start_matches("x-")
            .trim_start_matches("vnd."),
    }
}

fn attachment_part(attachment: &Attachment) -> Result<serde_json::Value, String> {
    let url = &attachment.data_url;
    let (mime, data) = split_data_url(url).map_err(|e| format!("{}: {e}", attachment.name))?;
    Ok(match attachment.kind {
        AttachmentKind::Image => json!({ "type": "image_url", "image_url": { "url": url } }),
        AttachmentKind::Video => json!({ "type": "video_url", "video_url": { "url": url } }),
        AttachmentKind::Audio => json!({
            "type": "input_audio",
            "input_audio": { "data": data, "format": audio_format(mime) },
        }),
    })
}

/// A message as `/v1/chat/completions` reads it: its text alone, or its files then its text.
fn wire_message(message: &ChatMessagePayload) -> Result<serde_json::Value, String> {
    if message.attachments.is_empty() {
        return Ok(json!({ "role": message.role, "content": message.content }));
    }
    let mut parts = message
        .attachments
        .iter()
        .map(attachment_part)
        .collect::<Result<Vec<_>, _>>()?;
    if !message.content.is_empty() {
        parts.push(json!({ "type": "text", "text": message.content }));
    }
    Ok(json!({ "role": message.role, "content": parts }))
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
    /// The options of a spoken reply (`modalities`, `audio`, `reference_audio`...), named and
    /// sent as the engine reads them.
    #[serde(default)]
    pub fields: serde_json::Map<String, serde_json::Value>,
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
    pub messages: Vec<serde_json::Value>,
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
    #[serde(flatten)]
    pub fields: &'a serde_json::Map<String, serde_json::Value>,
}

/// Build the serialized `/v1/chat/completions` body for a chat stream request.
///
/// Omits `max_tokens` when unset (or `Some(0)`) so the engine applies the
/// container's own default generation budget, and forwards any explicit
/// positive user limit verbatim.
pub fn build_chat_completion_body(
    req: &ChatStreamRequest,
) -> Result<ChatCompletionBody<'_>, String> {
    Ok(ChatCompletionBody {
        model: &req.model,
        messages: req
            .messages
            .iter()
            .map(wire_message)
            .collect::<Result<_, _>>()?,
        stream: true,
        temperature: req.temperature,
        max_tokens: req.max_tokens.filter(|&n| n > 0),
        top_p: req.top_p,
        top_k: req.top_k,
        repetition_penalty: req.repetition_penalty,
        seed: req.seed,
        enable_thinking: req.enable_thinking,
        fields: &req.fields,
    })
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
    /// The answer said aloud, saved like any other file the engine makes.
    Audio(GeneratedMedia),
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
    /// The answer said aloud: one whole sound file, in base64.
    pub audio: Option<String>,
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

/// The engine's media routes. Which one a served model answers on is what it announces.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MediaRoute {
    Images,
    Videos,
    Speech,
    Transcriptions,
}

impl MediaRoute {
    fn path(self) -> &'static str {
        match self {
            Self::Images => "images/generations",
            Self::Videos => "videos/generations",
            Self::Speech => "audio/speech",
            Self::Transcriptions => "audio/transcriptions",
        }
    }

    /// How the saved files of this route are named.
    fn file_stem(self) -> &'static str {
        match self {
            Self::Images => "image",
            Self::Videos => "video",
            Self::Speech | Self::Transcriptions => "speech",
        }
    }
}

/// The sound file of a transcription.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UploadedFile {
    pub name: String,
    pub data_url: String,
}

/// One request to a media route. `fields` are the route's own options under the engine's
/// names; an option the user left empty is absent, so the model's own value applies.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaRequest {
    pub base_url: String,
    pub model: String,
    pub route: MediaRoute,
    #[serde(default)]
    pub fields: serde_json::Map<String, serde_json::Value>,
    #[serde(default)]
    pub file: Option<UploadedFile>,
    #[serde(default)]
    pub accept_slow: bool,
}

/// What a media route answered: the files it made, its text, or both.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaReply {
    pub media: Vec<GeneratedMedia>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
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
        output_dir: &Path,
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

        let body = build_chat_completion_body(&req)?;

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
        // Bytes, not text: a chunk may end inside a character. A spoken reply is one line of
        // several megabytes, so what was already searched for its end is not searched again.
        let mut buffer: Vec<u8> = Vec::new();
        let mut searched = 0;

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
                            buffer.extend_from_slice(&bytes);
                            while let Some(found) = buffer[searched..].iter().position(|&b| b == b'\n') {
                                let rest = buffer.split_off(searched + found + 1);
                                let whole = std::mem::replace(&mut buffer, rest);
                                searched = 0;
                                let text = String::from_utf8_lossy(&whole);
                                let line = text.trim();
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
                                    if let Some(audio) = chunk.audio {
                                        let _ = on_event.send(spoken_reply(&audio, output_dir));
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
                            searched = buffer.len();
                        }
                    }
                }
            }
        }
    }

    /// Call a media route with explicit cancellation via [`Self::cancel`] and write the
    /// files it made into `output_dir`.
    pub async fn generate_media(
        &self,
        req: MediaRequest,
        access: &EngineAccess,
        output_dir: &Path,
    ) -> Result<MediaReply, String> {
        let _ = self.cancel();
        let (tx, rx) = oneshot::channel::<()>();
        {
            let mut guard = self.cancel_tx.lock().expect("inference cancel lock");
            *guard = Some(tx);
        }
        tokio::select! {
            _ = rx => Err("Generation cancelled.".to_owned()),
            reply = request_media(req, access, output_dir) => reply,
        }
    }
}

/// Saves the sound of a spoken reply; the text of the answer stands even when it cannot be.
fn spoken_reply(audio: &str, output_dir: &Path) -> StreamEvent {
    let saved = decode_base64(audio)
        .and_then(|bytes| save_media(MediaRoute::Speech, &[bytes], output_dir))
        .map(|mut files| files.remove(0));
    match saved {
        Ok(media) => StreamEvent::Audio(media),
        Err(message) => StreamEvent::Error { message },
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
    let audio = val
        .pointer("/choices/0/delta/audio/data")
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned);
    SseChunk {
        delta,
        compaction,
        compaction_error,
        finish_reason,
        audio,
    }
}

/// The JSON body of an image, video or speech request.
fn media_body(req: &MediaRequest) -> serde_json::Value {
    let mut body = req.fields.clone();
    body.insert("model".into(), json!(req.model));
    if matches!(req.route, MediaRoute::Images | MediaRoute::Videos) {
        body.insert("response_format".into(), json!("b64_json"));
    }
    serde_json::Value::Object(body)
}

/// The form of a transcription: its sound file, and each option as text.
fn transcription_form(req: &MediaRequest) -> Result<reqwest::multipart::Form, String> {
    let file = req
        .file
        .as_ref()
        .ok_or_else(|| "A transcription needs a sound file.".to_owned())?;
    let (mime, data) = split_data_url(&file.data_url).map_err(|e| format!("{}: {e}", file.name))?;
    let bytes = decode_base64(data)?;
    let mut part = reqwest::multipart::Part::bytes(bytes).file_name(file.name.clone());
    if !mime.is_empty() {
        part = part
            .mime_str(mime)
            .map_err(|e| format!("{}: {e}", file.name))?;
    }
    let mut form = reqwest::multipart::Form::new()
        .text("model", req.model.clone())
        .part("file", part);
    for (name, value) in &req.fields {
        let text = value
            .as_str()
            .map_or_else(|| value.to_string(), str::to_owned);
        form = form.text(name.clone(), text);
    }
    Ok(form)
}

fn decode_base64(data: &str) -> Result<Vec<u8>, String> {
    base64::engine::general_purpose::STANDARD
        .decode(data)
        .map_err(|e| format!("Invalid base64 media payload: {e}"))
}

/// The media type and file extension of what the engine made, read from its first bytes.
fn media_type_of(bytes: &[u8]) -> Result<(&'static str, &'static str), String> {
    match bytes {
        [0x89, b'P', b'N', b'G', ..] => Ok(("image/png", "png")),
        [0xFF, 0xD8, 0xFF, ..] => Ok(("image/jpeg", "jpg")),
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'A', b'V', b'E', ..] => {
            Ok(("audio/wav", "wav"))
        }
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => {
            Ok(("image/webp", "webp"))
        }
        [_, _, _, _, b'f', b't', b'y', b'p', ..] => Ok(("video/mp4", "mp4")),
        _ => Err("The engine answered with media in a format Studio does not know.".to_owned()),
    }
}

/// Write each file the engine made into `output_dir`, named by its route, time and rank.
fn save_media(
    route: MediaRoute,
    files: &[Vec<u8>],
    output_dir: &Path,
) -> Result<Vec<GeneratedMedia>, String> {
    std::fs::create_dir_all(output_dir)
        .map_err(|e| format!("Could not create outputs dir: {e}"))?;
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis());
    files
        .iter()
        .enumerate()
        .map(|(rank, bytes)| {
            let (mime, ext) = media_type_of(bytes)?;
            let suffix = if files.len() > 1 {
                format!("_{}", rank + 1)
            } else {
                String::new()
            };
            let path = output_dir.join(format!("{}_{ts}{suffix}.{ext}", route.file_stem()));
            std::fs::write(&path, bytes)
                .map_err(|e| format!("Could not write {}: {e}", path.display()))?;
            let b64 = base64::engine::general_purpose::STANDARD.encode(bytes);
            Ok(GeneratedMedia {
                data_url: format!("data:{mime};base64,{b64}"),
                saved_path: path.to_string_lossy().into_owned(),
                mime_type: mime.to_owned(),
            })
        })
        .collect()
}

/// Read the answer of a media route: its files, and its text when it has one.
fn read_media_answer(
    route: MediaRoute,
    is_json: bool,
    body: Vec<u8>,
) -> Result<(Vec<Vec<u8>>, Option<String>), String> {
    let as_text = |body: Vec<u8>| {
        String::from_utf8(body).map_err(|e| format!("The engine's answer is not text: {e}"))
    };
    if !is_json {
        return match route {
            MediaRoute::Transcriptions => Ok((Vec::new(), Some(as_text(body)?))),
            _ => Ok((vec![body], None)),
        };
    }
    let mut answer: serde_json::Value = serde_json::from_slice(&body)
        .map_err(|e| format!("Failed to decode the engine's answer: {e}"))?;
    match route {
        MediaRoute::Images | MediaRoute::Videos => {
            let files = answer
                .get("data")
                .and_then(serde_json::Value::as_array)
                .filter(|items| !items.is_empty())
                .ok_or_else(|| "The engine's answer holds no media.".to_owned())?
                .iter()
                .map(|item| {
                    item.get("b64_json")
                        .and_then(serde_json::Value::as_str)
                        .ok_or_else(|| "The engine's answer holds no base64 media.".to_owned())
                        .and_then(decode_base64)
                })
                .collect::<Result<Vec<_>, _>>()?;
            Ok((files, None))
        }
        MediaRoute::Speech | MediaRoute::Transcriptions => {
            let fields = answer
                .as_object_mut()
                .ok_or_else(|| "The engine's answer is not a JSON object.".to_owned())?;
            let files = match fields.remove("audio") {
                Some(serde_json::Value::String(audio)) => {
                    fields.remove("format");
                    vec![decode_base64(&audio)?]
                }
                Some(other) => {
                    fields.insert("audio".into(), other);
                    Vec::new()
                }
                None => Vec::new(),
            };
            // a plain transcription is its text; every other answer is shown whole
            let text = match fields.get("text").and_then(serde_json::Value::as_str) {
                Some(text) if fields.len() == 1 => text.to_owned(),
                _ => serde_json::to_string_pretty(&answer).map_err(|e| e.to_string())?,
            };
            Ok((files, Some(text)))
        }
    }
}

async fn request_media(
    req: MediaRequest,
    access: &EngineAccess,
    output_dir: &Path,
) -> Result<MediaReply, String> {
    let client = build_media_client(req.accept_slow).map_err(|e| e.to_string())?;
    let endpoint = format!(
        "{}/{}",
        req.base_url.trim_end_matches('/'),
        req.route.path()
    );
    let mut request_builder = access.post(&client, &endpoint);
    request_builder = match req.route {
        MediaRoute::Transcriptions => request_builder.multipart(transcription_form(&req)?),
        _ => request_builder.json(&media_body(&req)),
    };
    if req.accept_slow {
        request_builder = request_builder.header(ACCEPT_SLOW_HEADER, ACCEPT_SLOW_HEADER_VALUE);
    }
    let resp = request_builder
        .send()
        .await
        .map_err(|e| format!("Generation request failed: {e}"))?;

    if !resp.status().is_success() {
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        return Err(format!("Engine returned HTTP {status}: {text}"));
    }
    let is_json = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.starts_with("application/json"));
    let body = resp
        .bytes()
        .await
        .map_err(|e| format!("Failed to read the engine's answer: {e}"))?;
    let (files, text) = read_media_answer(req.route, is_json, body.to_vec())?;
    let media = if files.is_empty() {
        Vec::new()
    } else {
        save_media(req.route, &files, output_dir)?
    };
    Ok(MediaReply { media, text })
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

        let consented_image: MediaRequest = serde_json::from_str(
            r#"{"baseUrl":"http://127.0.0.1:8765/v1","model":"m","route":"images","fields":{"prompt":"cat"},"acceptSlow":true}"#,
        )
        .expect("consented image request");
        assert!(consented_image.accept_slow);
    }

    #[test]
    fn media_timeout_policy_disables_total_deadline_only_when_accept_slow() {
        assert_eq!(media_request_timeout(false), Some(STANDARD_MEDIA_TIMEOUT));
        assert_eq!(STANDARD_MEDIA_TIMEOUT, Duration::from_secs(3600));
        assert_eq!(media_request_timeout(true), None);
        assert!(build_media_client(false).is_ok());
        assert!(build_media_client(true).is_ok());
    }

    fn sample_chat_request(max_tokens: Option<u32>) -> ChatStreamRequest {
        ChatStreamRequest {
            base_url: "http://127.0.0.1:8765/v1".into(),
            model: "TinyLlama/TinyLlama-1.1B-Chat-v1.0".into(),
            messages: vec![ChatMessagePayload {
                role: "user".into(),
                content: "What is the capital of France?".into(),
                attachments: Vec::new(),
            }],
            temperature: Some(0.7),
            max_tokens,
            top_p: Some(0.95),
            top_k: None,
            repetition_penalty: None,
            seed: None,
            enable_thinking: None,
            fields: serde_json::Map::new(),
            accept_slow: false,
        }
    }

    #[test]
    fn default_chat_request_omits_max_tokens_from_serialized_body() {
        let req = sample_chat_request(None);
        let body = build_chat_completion_body(&req).expect("chat body");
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
        let body = build_chat_completion_body(&req).expect("chat body");
        let json = serde_json::to_value(&body).expect("serialize chat body");
        assert_eq!(json.get("max_tokens"), Some(&serde_json::json!(512)));
    }

    #[test]
    fn zero_max_tokens_is_omitted_from_serialized_body() {
        let req = sample_chat_request(Some(0));
        let body = build_chat_completion_body(&req).expect("chat body");
        let json = serde_json::to_value(&body).expect("serialize chat body");
        assert!(!json.as_object().expect("object").contains_key("max_tokens"));
    }

    #[test]
    fn enable_thinking_is_omitted_when_none_and_forwarded_when_set() {
        let mut req = sample_chat_request(None);
        let omitted = serde_json::to_value(build_chat_completion_body(&req).expect("chat body"))
            .expect("serialize");
        assert!(!omitted
            .as_object()
            .expect("obj")
            .contains_key("enable_thinking"));

        req.enable_thinking = Some(true);
        let on = serde_json::to_value(build_chat_completion_body(&req).expect("chat body"))
            .expect("serialize");
        assert_eq!(on.get("enable_thinking"), Some(&serde_json::json!(true)));

        req.enable_thinking = Some(false);
        let off = serde_json::to_value(build_chat_completion_body(&req).expect("chat body"))
            .expect("serialize");
        assert_eq!(off.get("enable_thinking"), Some(&serde_json::json!(false)));
    }

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\nrest";
    const WAV: &[u8] = b"RIFF\x04\0\0\0WAVEfmt ";
    const MP4: &[u8] = b"\0\0\0\x20ftypisom";

    /// A folder of its own for the files of one test, removed with it.
    struct OutputDir(std::path::PathBuf);

    impl OutputDir {
        fn new() -> Self {
            static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
            let id = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let name = format!("nbx-studio-outputs-{}-{id}", std::process::id());
            Self(std::env::temp_dir().join(name))
        }
    }

    impl Drop for OutputDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn b64(bytes: &[u8]) -> String {
        base64::engine::general_purpose::STANDARD.encode(bytes)
    }

    fn sent_message(content: &str, attachments: Vec<Attachment>) -> serde_json::Value {
        let mut req = sample_chat_request(None);
        req.messages = vec![ChatMessagePayload {
            role: "user".into(),
            content: content.into(),
            attachments,
        }];
        let body = build_chat_completion_body(&req).expect("chat body");
        serde_json::to_value(body).expect("serialize")["messages"][0].clone()
    }

    fn attached(kind: AttachmentKind, data_url: &str) -> Attachment {
        Attachment {
            kind,
            name: "file".into(),
            data_url: data_url.into(),
        }
    }

    #[test]
    fn a_message_without_a_file_stays_plain_text() {
        assert_eq!(
            sent_message("hello", Vec::new()),
            json!({ "role": "user", "content": "hello" })
        );
    }

    #[test]
    fn the_files_of_a_message_become_the_parts_the_chat_route_reads() {
        let sent = sent_message(
            "what is this?",
            vec![
                attached(AttachmentKind::Image, "data:image/png;base64,AAAA"),
                attached(AttachmentKind::Audio, "data:audio/x-wav;base64,BBBB"),
                attached(AttachmentKind::Audio, "data:audio/mpeg;base64,CCCC"),
                attached(AttachmentKind::Video, "data:video/mp4;base64,DDDD"),
            ],
        );
        assert_eq!(
            sent["content"],
            json!([
                { "type": "image_url", "image_url": { "url": "data:image/png;base64,AAAA" } },
                { "type": "input_audio", "input_audio": { "data": "BBBB", "format": "wav" } },
                { "type": "input_audio", "input_audio": { "data": "CCCC", "format": "mp3" } },
                { "type": "video_url", "video_url": { "url": "data:video/mp4;base64,DDDD" } },
                { "type": "text", "text": "what is this?" },
            ])
        );
        let alone = sent_message(
            "",
            vec![attached(
                AttachmentKind::Image,
                "data:image/png;base64,AAAA",
            )],
        );
        assert_eq!(alone["content"].as_array().map(Vec::len), Some(1));
    }

    #[test]
    fn a_file_that_is_not_a_data_url_is_refused_by_its_name() {
        let mut req = sample_chat_request(None);
        req.messages[0].attachments =
            vec![attached(AttachmentKind::Image, "https://example.org/a.png")];
        let err = build_chat_completion_body(&req).expect_err("not a data URL");
        assert!(err.starts_with("file: "), "{err}");
    }

    /// An engine on a real socket: it reads one whole request, answers `body`, and gives
    /// back what it received.
    async fn fake_engine(
        status: &'static str,
        content_type: &'static str,
        body: Vec<u8>,
    ) -> (String, tokio::task::JoinHandle<String>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .expect("bind");
        let base_url = format!("http://{}/v1/", listener.local_addr().expect("address"));
        let served = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.expect("accept");
            let mut received = Vec::new();
            let mut chunk = [0u8; 4096];
            loop {
                let n = socket.read(&mut chunk).await.expect("read");
                received.extend_from_slice(&chunk[..n]);
                let text = String::from_utf8_lossy(&received).to_lowercase();
                let Some(end) = text.find("\r\n\r\n") else {
                    continue;
                };
                let length: usize = text
                    .split("content-length: ")
                    .nth(1)
                    .and_then(|rest| rest.split("\r\n").next())
                    .and_then(|n| n.parse().ok())
                    .expect("a request with a length");
                if received.len() >= end + 4 + length {
                    break;
                }
            }
            let head = format!(
                "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            socket.write_all(head.as_bytes()).await.expect("head");
            socket.write_all(&body).await.expect("body");
            socket.shutdown().await.expect("shutdown");
            String::from_utf8_lossy(&received).into_owned()
        });
        (base_url, served)
    }

    fn media_request(
        base_url: String,
        route: MediaRoute,
        fields: serde_json::Value,
    ) -> MediaRequest {
        MediaRequest {
            base_url,
            model: "served".into(),
            route,
            fields: fields.as_object().expect("fields").clone(),
            file: None,
            accept_slow: false,
        }
    }

    async fn ask(req: MediaRequest, dir: &Path) -> Result<MediaReply, String> {
        InferenceManager::new()
            .generate_media(req, &EngineAccess::default(), dir)
            .await
    }

    fn sent_json(received: &str) -> serde_json::Value {
        let (_, body) = received.split_once("\r\n\r\n").expect("a body");
        serde_json::from_str(body).expect("a JSON body")
    }

    #[tokio::test]
    async fn every_picture_of_an_image_answer_is_saved_as_what_it_is() {
        let dir = OutputDir::new();
        let answer =
            json!({ "data": [{ "b64_json": b64(PNG) }, { "b64_json": b64(b"\xFF\xD8\xFFx") }] });
        let (url, served) =
            fake_engine("200 OK", "application/json", answer.to_string().into()).await;
        let fields = json!({ "prompt": "a cat", "n": 2, "negative_prompt": "blurry" });
        let reply = ask(media_request(url, MediaRoute::Images, fields), &dir.0)
            .await
            .expect("two pictures");
        let received = served.await.expect("served");
        assert!(
            received.starts_with("POST /v1/images/generations "),
            "{received}"
        );
        assert!(!received.to_lowercase().contains("accept-slow"));
        assert_eq!(
            sent_json(&received),
            json!({ "model": "served", "prompt": "a cat", "n": 2, "negative_prompt": "blurry",
                    "response_format": "b64_json" })
        );
        let kinds: Vec<_> = reply.media.iter().map(|m| m.mime_type.as_str()).collect();
        assert_eq!(kinds, ["image/png", "image/jpeg"]);
        assert!(reply.media[1].saved_path.ends_with("_2.jpg"));
        assert_ne!(reply.media[0].saved_path, reply.media[1].saved_path);
        assert_eq!(
            std::fs::read(&reply.media[0].saved_path).expect("saved"),
            PNG
        );
        assert_eq!(
            reply.media[0].data_url,
            format!("data:image/png;base64,{}", b64(PNG))
        );
        assert_eq!(reply.text, None);
    }

    /// The body Studio sent, and every event of the answer, for a chat served by `chunks`.
    async fn chat(
        fields: serde_json::Value,
        chunks: &[serde_json::Value],
        dir: &Path,
    ) -> (serde_json::Value, Vec<serde_json::Value>) {
        let mut body: String = chunks.iter().map(|c| format!("data: {c}\n\n")).collect();
        body.push_str("data: [DONE]\n\n");
        let (url, served) = fake_engine("200 OK", "text/event-stream", body.into()).await;
        let mut req = sample_chat_request(None);
        req.base_url = url;
        req.fields = fields.as_object().expect("fields").clone();
        let events = std::sync::Arc::new(Mutex::new(Vec::new()));
        let seen = events.clone();
        let channel = Channel::new(move |event| {
            let tauri::ipc::InvokeResponseBody::Json(text) = event else {
                panic!("an event is JSON");
            };
            let event = serde_json::from_str(&text).expect("event");
            seen.lock().expect("events").push(event);
            Ok(())
        });
        InferenceManager::new()
            .chat_stream(req, &EngineAccess::default(), dir, channel)
            .await
            .expect("answered");
        let sent = sent_json(&served.await.expect("served"));
        let events = events.lock().expect("events").clone();
        (sent, events)
    }

    #[tokio::test]
    async fn a_spoken_reply_is_asked_for_and_saved_beside_its_text() {
        let dir = OutputDir::new();
        // longer than one read of the socket, so its line comes in several pieces
        let mut sound = WAV.to_vec();
        sound.resize(600_000, 7);
        let fields = json!({ "modalities": ["text", "audio"], "audio": { "voice": "Ethan" } });
        let chunks = [
            json!({ "choices": [{ "delta": { "content": "\u{c9}t\u{e9}." } }] }),
            json!({ "choices": [{ "delta": { "audio": { "id": "a", "data": b64(&sound) } } }] }),
            json!({ "choices": [{ "delta": {}, "finish_reason": "stop" }] }),
        ];
        let (sent, events) = chat(fields, &chunks, &dir.0).await;
        assert_eq!(sent["modalities"], json!(["text", "audio"]));
        assert_eq!(sent["audio"], json!({ "voice": "Ethan" }));
        assert!(sent.get("fields").is_none());
        let kinds: Vec<_> = events.iter().map(|e| e["event"].clone()).collect();
        assert_eq!(kinds, ["delta", "audio", "finish", "done"]);
        assert_eq!(events[0]["content"], "\u{c9}t\u{e9}.");
        assert_eq!(events[1]["mimeType"], "audio/wav");
        let path = events[1]["savedPath"].as_str().expect("path");
        assert_eq!(std::fs::read(path).expect("saved"), sound);
        assert_eq!(
            events[1]["dataUrl"],
            format!("data:audio/wav;base64,{}", b64(&sound))
        );
    }

    #[tokio::test]
    async fn a_sound_that_cannot_be_read_is_said_and_the_text_stands() {
        let dir = OutputDir::new();
        let chunks = [
            json!({ "choices": [{ "delta": { "content": "Hi" } }] }),
            json!({ "choices": [{ "delta": { "audio": { "data": "%%%" } } }] }),
        ];
        let (sent, events) = chat(json!({}), &chunks, &dir.0).await;
        assert!(sent.get("modalities").is_none());
        let kinds: Vec<_> = events.iter().map(|e| e["event"].clone()).collect();
        assert_eq!(kinds, ["delta", "error", "done"]);
        let said = events[1]["message"].as_str().expect("message");
        assert!(said.starts_with("Invalid base64"), "{said}");
    }

    /// The engine's bytes reach Studio cut anywhere, a character included.
    #[tokio::test]
    async fn a_character_cut_between_two_reads_stays_whole() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .expect("bind");
        let mut req = sample_chat_request(None);
        req.base_url = format!("http://{}/v1", listener.local_addr().expect("address"));
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.expect("accept");
            let mut received = [0u8; 65536];
            let _ = socket.read(&mut received).await.expect("read");
            let line = "data: {\"choices\":[{\"delta\":{\"content\":\"\u{e9}\"}}]}\n\n";
            let cut = line.find('\u{e9}').expect("the letter") + 1;
            let head = "HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n";
            socket.write_all(head.as_bytes()).await.expect("head");
            for part in [&line.as_bytes()[..cut], &line.as_bytes()[cut..]] {
                socket.write_all(part).await.expect("part");
                socket.flush().await.expect("flush");
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        });
        let events = std::sync::Arc::new(Mutex::new(String::new()));
        let seen = events.clone();
        let channel = Channel::new(move |event| {
            if let tauri::ipc::InvokeResponseBody::Json(text) = event {
                seen.lock().expect("events").push_str(&text);
            }
            Ok(())
        });
        InferenceManager::new()
            .chat_stream(
                req,
                &EngineAccess::default(),
                &std::env::temp_dir(),
                channel,
            )
            .await
            .expect("answered");
        let said = events.lock().expect("events").clone();
        assert!(said.contains("\"content\":\"\u{e9}\""), "{said}");
    }

    #[test]
    fn a_file_is_named_by_its_first_bytes_and_an_unknown_one_is_refused() {
        for (bytes, known) in [
            (PNG, ("image/png", "png")),
            (b"\xFF\xD8\xFF", ("image/jpeg", "jpg")),
            (b"RIFF\0\0\0\0WEBPVP8 ", ("image/webp", "webp")),
            (WAV, ("audio/wav", "wav")),
            (MP4, ("video/mp4", "mp4")),
        ] {
            assert_eq!(media_type_of(bytes), Ok(known));
        }
        assert!(media_type_of(b"RIFF\0\0\0\0AVI LIST").is_err());
        assert!(media_type_of(b"").is_err());
    }

    #[tokio::test]
    async fn a_video_is_asked_with_its_start_image_and_the_slow_consent() {
        let dir = OutputDir::new();
        let answer = json!({ "data": [{ "b64_json": b64(MP4), "mime_type": "video/mp4" }] });
        let (url, served) =
            fake_engine("200 OK", "application/json", answer.to_string().into()).await;
        let fields = json!({ "prompt": "it moves", "input_image": "data:image/png;base64,AAAA" });
        let mut req = media_request(url, MediaRoute::Videos, fields);
        req.accept_slow = true;
        let reply = ask(req, &dir.0).await.expect("a video");
        let received = served.await.expect("served");
        assert!(received.starts_with("POST /v1/videos/generations "));
        assert!(received
            .to_lowercase()
            .contains("x-neurobrix-accept-slow: 1"));
        assert_eq!(
            sent_json(&received)["input_image"],
            "data:image/png;base64,AAAA"
        );
        assert_eq!(sent_json(&received)["response_format"], "b64_json");
        assert_eq!(reply.media[0].mime_type, "video/mp4");
        assert!(reply.media[0].saved_path.ends_with(".mp4"));
    }

    #[tokio::test]
    async fn speech_is_the_sound_alone_or_with_what_was_said_of_it() {
        let dir = OutputDir::new();
        let (url, served) = fake_engine("200 OK", "audio/wav", WAV.to_vec()).await;
        let fields = json!({ "input": "hello", "voice": "af_heart" });
        let reply = ask(
            media_request(url, MediaRoute::Speech, fields.clone()),
            &dir.0,
        )
        .await
        .expect("a sound");
        let received = served.await.expect("served");
        assert!(received.starts_with("POST /v1/audio/speech "));
        assert_eq!(
            sent_json(&received),
            json!({ "model": "served", "input": "hello", "voice": "af_heart" })
        );
        assert_eq!(reply.media[0].mime_type, "audio/wav");
        assert_eq!(reply.text, None);

        let timed = json!({ "audio": b64(WAV), "format": "wav", "words": [{ "word": "hello" }] });
        let (url, _) = fake_engine("200 OK", "application/json", timed.to_string().into()).await;
        let reply = ask(
            media_request(url, MediaRoute::Speech, fields.clone()),
            &dir.0,
        )
        .await
        .expect("a sound and its words");
        assert_eq!(reply.media.len(), 1);
        let text: serde_json::Value =
            serde_json::from_str(reply.text.as_deref().expect("words")).expect("JSON");
        assert_eq!(text, json!({ "words": [{ "word": "hello" }] }));

        let phonemes = json!({ "phonemes": ["h@loU"] });
        let (url, _) = fake_engine("200 OK", "application/json", phonemes.to_string().into()).await;
        let reply = ask(media_request(url, MediaRoute::Speech, fields), &dir.0)
            .await
            .expect("phonemes");
        assert!(reply.media.is_empty());
        assert!(reply.text.expect("phonemes").contains("h@loU"));
    }

    #[tokio::test]
    async fn a_transcription_sends_the_file_and_its_options_as_a_form() {
        let dir = OutputDir::new();
        let answer = json!({ "text": "hello there" }).to_string();
        let (url, served) = fake_engine("200 OK", "application/json", answer.into()).await;
        let fields = json!({ "language": "fr", "beam_size": 5, "word_timestamps": true });
        let mut req = media_request(url, MediaRoute::Transcriptions, fields);
        req.file = Some(UploadedFile {
            name: "talk.wav".into(),
            data_url: format!("data:audio/wav;base64,{}", b64(b"SOUNDBYTES")),
        });
        let reply = ask(req.clone(), &dir.0).await.expect("a text");
        assert_eq!(reply.text.as_deref(), Some("hello there"));
        assert!(reply.media.is_empty());
        let received = served.await.expect("served");
        assert!(received.starts_with("POST /v1/audio/transcriptions "));
        for expected in [
            "name=\"file\"; filename=\"talk.wav\"",
            "SOUNDBYTES",
            "name=\"model\"\r\n\r\nserved\r\n",
            "name=\"language\"\r\n\r\nfr\r\n",
            "name=\"beam_size\"\r\n\r\n5\r\n",
            "name=\"word_timestamps\"\r\n\r\ntrue\r\n",
        ] {
            assert!(received.contains(expected), "{expected} in {received}");
        }

        let (url, _) =
            fake_engine("200 OK", "text/plain; charset=utf-8", b"1\nhello".to_vec()).await;
        req.base_url = url;
        let reply = ask(req.clone(), &dir.0).await.expect("subtitles");
        assert_eq!(reply.text.as_deref(), Some("1\nhello"));

        let detailed = json!({ "text": "hello", "segments": [] }).to_string();
        let (url, _) = fake_engine("200 OK", "application/json", detailed.into()).await;
        req.base_url = url;
        let reply = ask(req.clone(), &dir.0).await.expect("a detailed answer");
        assert!(reply.text.expect("detail").contains("segments"));

        req.file = None;
        let err = ask(req, &dir.0).await.expect_err("no sound");
        assert_eq!(err, "A transcription needs a sound file.");
    }

    #[tokio::test]
    async fn a_refusal_of_the_engine_and_an_unknown_format_are_said() {
        let dir = OutputDir::new();
        let refusal = json!({ "error": { "message": "prompt is required" } }).to_string();
        let (url, _) = fake_engine("400 Bad Request", "application/json", refusal.into()).await;
        let err = ask(media_request(url, MediaRoute::Images, json!({})), &dir.0)
            .await
            .expect_err("refused");
        assert!(err.starts_with("Engine returned HTTP 400"), "{err}");
        assert!(err.contains("prompt is required"), "{err}");

        let (url, _) = fake_engine("200 OK", "audio/wav", b"not a sound".to_vec()).await;
        let err = ask(media_request(url, MediaRoute::Speech, json!({})), &dir.0)
            .await
            .expect_err("unknown");
        assert!(err.contains("does not know"), "{err}");
        let saved = std::fs::read_dir(&dir.0).expect("dir").count();
        assert_eq!(saved, 0, "nothing unknown is written");
    }

    #[tokio::test]
    async fn cancelling_ends_a_generation_the_engine_has_not_answered() {
        let dir = OutputDir::new();
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .expect("bind");
        let url = format!("http://{}/v1", listener.local_addr().expect("address"));
        let manager = std::sync::Arc::new(InferenceManager::new());
        let running = {
            let manager = std::sync::Arc::clone(&manager);
            let path = dir.0.clone();
            tokio::spawn(async move {
                let req = media_request(url, MediaRoute::Videos, json!({ "prompt": "x" }));
                manager
                    .generate_media(req, &EngineAccess::default(), &path)
                    .await
            })
        };
        let _held = listener.accept().await.expect("the request arrived");
        assert!(manager.cancel());
        let err = running.await.expect("joined").expect_err("cancelled");
        assert_eq!(err, "Generation cancelled.");
    }
}
