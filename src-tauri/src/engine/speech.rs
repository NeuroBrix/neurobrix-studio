//! Speech client for `neurobrix serve --http`: the served model's voice list
//! (`GET /v1/audio/voices`) and speech generation (`POST /v1/audio/speech`).
//!
//! The voice list is read on loopback only, with the configured bearer key. Its JSON is
//! returned as the engine wrote it; the frontend service validates it. A 404 (a model
//! that ships no voices, or an engine without the route) means "no voice list".
//! Speech mirrors image generation: cancellable, saved to disk, returned as a data URL.

use super::inference::{
    build_image_client, GeneratedMedia, ACCEPT_SLOW_HEADER, ACCEPT_SLOW_HEADER_VALUE,
};
use super::plan::is_loopback_host;
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::oneshot;

/// Upper bound for reading the voice list (a small JSON document).
pub const VOICES_TIMEOUT: Duration = Duration::from_secs(30);
/// The only audio format Studio requests and accepts.
pub const SPEECH_FORMAT: &str = "wav";
pub const SPEECH_MIME: &str = "audio/wav";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpeechGenRequest {
    pub base_url: String,
    pub model: String,
    pub input: String,
    #[serde(default)]
    pub voice: Option<String>,
    #[serde(default)]
    pub seed: Option<i64>,
    #[serde(default)]
    pub accept_slow: bool,
}

/// What the engine answered to `GET /v1/audio/voices`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum VoicesOutcome {
    /// HTTP 200: the engine's JSON, unchanged (validated by the frontend service).
    Listed { list: serde_json::Value },
    /// HTTP 404: the model offers no voice list (`no_voices`), or the engine has no such
    /// route (`unknown_route`). `code` is the engine's error code when its body carries one.
    None { code: Option<String> },
}

/// `<base>/audio/voices`, refused unless the base URL is an http(s) loopback address.
pub fn build_voices_url(base_url: &str) -> Result<reqwest::Url, String> {
    let trimmed = base_url.trim().trim_end_matches('/');
    let url = reqwest::Url::parse(&format!("{trimmed}/audio/voices"))
        .map_err(|e| format!("Invalid serving HTTP base URL '{base_url}': {e}"))?;
    let host_ok = url.host_str().is_some_and(is_loopback_host);
    if !matches!(url.scheme(), "http" | "https") || !host_ok {
        return Err(format!(
            "Refused non-loopback serving HTTP URL '{base_url}'."
        ));
    }
    Ok(url)
}

/// `<base>/audio/speech`, the same way image generation builds its endpoint.
pub fn build_speech_url(base_url: &str) -> String {
    format!("{}/audio/speech", base_url.trim_end_matches('/'))
}

/// Map the engine's answer to the voice list request.
pub fn voices_outcome(status: reqwest::StatusCode, body: &str) -> Result<VoicesOutcome, String> {
    if status.is_success() {
        return serde_json::from_str::<serde_json::Value>(body)
            .map(|list| VoicesOutcome::Listed { list })
            .map_err(|e| format!("The engine's voice list is not JSON: {e}"));
    }
    if status == reqwest::StatusCode::NOT_FOUND {
        let code = serde_json::from_str::<serde_json::Value>(body)
            .ok()
            .and_then(|v| {
                v.get("error")
                    .and_then(|e| e.get("code"))
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_owned)
            });
        return Ok(VoicesOutcome::None { code });
    }
    Err(format!("Engine returned HTTP {status}: {body}"))
}

/// Read the served model's voices on loopback, with the bearer key when one is configured.
pub async fn fetch_voices(base_url: &str, api_key: Option<&str>) -> Result<VoicesOutcome, String> {
    let url = build_voices_url(base_url)?;
    let client = reqwest::Client::builder()
        .connect_timeout(super::inference::CONNECT_TIMEOUT)
        .timeout(VOICES_TIMEOUT)
        .build()
        .map_err(|e| e.to_string())?;
    let mut req = client.get(url);
    if let Some(key) = api_key.map(str::trim).filter(|s| !s.is_empty()) {
        req = req.bearer_auth(key);
    }
    let resp = req
        .send()
        .await
        .map_err(|e| format!("Voice list request failed: {e}"))?;
    let status = resp.status();
    let body = resp
        .text()
        .await
        .map_err(|e| format!("Could not read the engine's voice list: {e}"))?;
    voices_outcome(status, &body)
}

/// The `/v1/audio/speech` body: `voice` and `seed` only when set, WAV always.
pub fn build_speech_body(req: &SpeechGenRequest) -> Result<serde_json::Value, String> {
    if req.input.trim().is_empty() {
        return Err("Speech generation needs a non-empty text.".to_owned());
    }
    let mut body = serde_json::json!({
        "model": req.model,
        "input": req.input,
        "response_format": SPEECH_FORMAT,
    });
    if let Some(voice) = req.voice.as_deref().filter(|v| !v.trim().is_empty()) {
        body["voice"] = serde_json::json!(voice);
    }
    if let Some(seed) = req.seed {
        body["seed"] = serde_json::json!(seed);
    }
    Ok(body)
}

/// A RIFF/WAVE header: the engine's reply is checked before it is saved as `.wav`.
pub fn is_wav(bytes: &[u8]) -> bool {
    bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WAVE"
}

pub async fn generate_speech_with_cancel(
    req: SpeechGenRequest,
    api_key: Option<&str>,
    output_dir: &Path,
    mut cancel_rx: Option<oneshot::Receiver<()>>,
) -> Result<GeneratedMedia, String> {
    let body = build_speech_body(&req)?;
    let client = build_image_client(req.accept_slow).map_err(|e| e.to_string())?;
    let endpoint = build_speech_url(&req.base_url);
    let mut request_builder = client.post(&endpoint).json(&body);
    if req.accept_slow {
        request_builder = request_builder.header(ACCEPT_SLOW_HEADER, ACCEPT_SLOW_HEADER_VALUE);
    }
    // The key goes to a loopback engine only, never to another host.
    let loopback = reqwest::Url::parse(&endpoint)
        .ok()
        .and_then(|u| u.host_str().map(is_loopback_host))
        .unwrap_or(false);
    if let Some(key) = api_key.map(str::trim).filter(|s| !s.is_empty() && loopback) {
        request_builder = request_builder.bearer_auth(key);
    }

    let resp = match cancel_rx.as_mut() {
        Some(rx) => tokio::select! {
            _ = rx => return Err("Speech generation cancelled.".to_owned()),
            sent = request_builder.send() => sent.map_err(|e| format!("Speech generation request failed: {e}"))?,
        },
        None => request_builder
            .send()
            .await
            .map_err(|e| format!("Speech generation request failed: {e}"))?,
    };

    if !resp.status().is_success() {
        let status = resp.status();
        // The error body is read under the same cancel as the success body: an engine that
        // sends error headers and then stalls must not hold Stop.
        let text = match cancel_rx.as_mut() {
            Some(rx) => tokio::select! {
                _ = rx => return Err("Speech generation cancelled.".to_owned()),
                read = resp.text() => read.unwrap_or_default(),
            },
            None => resp.text().await.unwrap_or_default(),
        };
        return Err(format!("Engine returned HTTP {status}: {text}"));
    }

    let bytes = match cancel_rx.as_mut() {
        Some(rx) => tokio::select! {
            _ = rx => return Err("Speech generation cancelled.".to_owned()),
            read = resp.bytes() => read.map_err(|e| format!("Failed to read speech response: {e}"))?,
        },
        None => resp
            .bytes()
            .await
            .map_err(|e| format!("Failed to read speech response: {e}"))?,
    };
    if !is_wav(&bytes) {
        return Err("Engine response is not a WAV file.".to_owned());
    }

    std::fs::create_dir_all(output_dir)
        .map_err(|e| format!("Could not create outputs dir: {e}"))?;
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis());
    let file_path = output_dir.join(format!("speech_{ts}.wav"));
    std::fs::write(&file_path, &bytes)
        .map_err(|e| format!("Could not write generated speech: {e}"))?;

    let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
    Ok(GeneratedMedia {
        data_url: format!("data:{SPEECH_MIME};base64,{b64}"),
        saved_path: file_path.to_string_lossy().into_owned(),
        mime_type: SPEECH_MIME.to_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    const WAV: &[u8] = b"RIFF\x24\x00\x00\x00WAVEfmt ";

    fn request(voice: Option<&str>, seed: Option<i64>) -> SpeechGenRequest {
        SpeechGenRequest {
            base_url: "http://127.0.0.1:8765/v1/".into(),
            model: "org/speech-model".into(),
            input: "Hello there".into(),
            voice: voice.map(str::to_owned),
            seed,
            accept_slow: false,
        }
    }

    /// Accept one connection, return the raw request (headers and body) and answer `response`.
    async fn serve_once(listener: TcpListener, response: Vec<u8>) -> String {
        let (mut stream, _) = listener.accept().await.expect("accept");
        let mut raw = Vec::new();
        let mut buf = [0u8; 4096];
        loop {
            let n = stream.read(&mut buf).await.expect("read");
            raw.extend_from_slice(&buf[..n]);
            let text = String::from_utf8_lossy(&raw).to_string();
            if let Some(end) = text.find("\r\n\r\n") {
                let length = text[..end]
                    .lines()
                    .find_map(|l| {
                        l.to_ascii_lowercase()
                            .strip_prefix("content-length:")
                            .map(|v| v.trim().parse::<usize>().unwrap_or(0))
                    })
                    .unwrap_or(0);
                if raw.len() >= end + 4 + length {
                    break;
                }
            }
            if n == 0 {
                break;
            }
        }
        stream.write_all(&response).await.expect("write");
        String::from_utf8_lossy(&raw).to_string()
    }

    fn http_response(status: &str, content_type: &str, body: &[u8]) -> Vec<u8> {
        let mut out = format!(
            "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        )
        .into_bytes();
        out.extend_from_slice(body);
        out
    }

    #[test]
    fn speech_body_sends_wav_and_only_the_fields_that_are_set() {
        let body = build_speech_body(&request(None, None)).expect("body");
        assert_eq!(
            body,
            serde_json::json!({"model": "org/speech-model", "input": "Hello there", "response_format": "wav"})
        );
        let body = build_speech_body(&request(Some("voice_a"), Some(7))).expect("body");
        assert_eq!(body["voice"], "voice_a");
        assert_eq!(body["seed"], 7);
        let blank_voice = build_speech_body(&request(Some("  "), None)).expect("body");
        assert!(blank_voice.get("voice").is_none());
    }

    #[test]
    fn speech_body_refuses_an_empty_text() {
        let mut req = request(None, None);
        req.input = "   ".into();
        assert!(build_speech_body(&req).is_err());
    }

    #[test]
    fn endpoints_are_built_from_the_base_url() {
        assert_eq!(
            build_speech_url("http://127.0.0.1:8765/v1/"),
            "http://127.0.0.1:8765/v1/audio/speech"
        );
        assert_eq!(
            build_voices_url("http://localhost:8765/v1")
                .expect("url")
                .as_str(),
            "http://localhost:8765/v1/audio/voices"
        );
        assert!(build_voices_url("http://192.0.2.10:8765/v1").is_err());
        assert!(build_voices_url("ftp://127.0.0.1/v1").is_err());
    }

    #[test]
    fn a_404_means_no_voice_list_and_other_errors_are_said_as_the_engine_says_them() {
        let none = voices_outcome(
            reqwest::StatusCode::NOT_FOUND,
            r#"{"error":{"message":"no voices","type":"invalid_request_error","param":null,"code":"no_voices"}}"#,
        )
        .expect("outcome");
        assert_eq!(
            none,
            VoicesOutcome::None {
                code: Some("no_voices".into())
            }
        );
        let old_engine = voices_outcome(
            reqwest::StatusCode::NOT_FOUND,
            r#"{"error":{"message":"no route","code":"unknown_route"}}"#,
        )
        .expect("outcome");
        assert_eq!(
            old_engine,
            VoicesOutcome::None {
                code: Some("unknown_route".into())
            }
        );
        let err = voices_outcome(reqwest::StatusCode::INTERNAL_SERVER_ERROR, "boom")
            .expect_err("an error");
        assert!(err.contains("500") && err.contains("boom"), "{err}");
        assert!(voices_outcome(reqwest::StatusCode::OK, "not json").is_err());
        let event = serde_json::to_value(VoicesOutcome::None { code: None }).expect("json");
        assert_eq!(event, serde_json::json!({"state": "none", "code": null}));
    }

    #[test]
    fn tauri_conf_csp_lets_speech_results_and_captions_play() {
        let conf: serde_json::Value =
            serde_json::from_str(include_str!("../../tauri.conf.json")).expect("tauri.conf.json");
        let csp = conf["app"]["security"]["csp"]
            .as_str()
            .expect("app.security.csp string");
        let media_src = csp
            .split(';')
            .map(str::trim)
            .find(|d| d.starts_with("media-src "))
            .expect("media-src directive");
        let sources: Vec<&str> = media_src.split_whitespace().skip(1).collect();
        assert_eq!(sources, ["'self'", "data:"], "{media_src}");
    }

    #[test]
    fn wav_header_is_checked() {
        assert!(is_wav(WAV));
        assert!(!is_wav(b"{\"error\":1}"));
        assert!(!is_wav(b"RIFF"));
    }

    #[tokio::test]
    async fn fetches_voices_with_the_bearer_key_and_returns_the_engine_json() {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let list =
            br#"{"object":"list","default":"voice_a","data":[{"object":"voice","id":"voice_a"}]}"#;
        let server = tokio::spawn(serve_once(
            listener,
            http_response("200 OK", "application/json", list),
        ));
        let outcome = fetch_voices(&format!("http://{addr}/v1"), Some("secret-key"))
            .await
            .expect("voices");
        let raw = server.await.expect("server");
        assert!(raw.starts_with("GET /v1/audio/voices "), "{raw}");
        assert!(raw.contains("authorization: Bearer secret-key"), "{raw}");
        let VoicesOutcome::Listed { list } = outcome else {
            panic!("expected Listed, got {outcome:?}");
        };
        assert_eq!(list["default"], "voice_a");
    }

    #[tokio::test]
    async fn posts_speech_saves_the_wav_and_returns_a_data_url() {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let server = tokio::spawn(serve_once(
            listener,
            http_response("200 OK", SPEECH_MIME, WAV),
        ));
        let dir =
            std::env::temp_dir().join(format!("nbx-studio-speech-test-{}", std::process::id()));
        let mut req = request(Some("voice_a"), Some(3));
        req.base_url = format!("http://{addr}/v1");
        let media = generate_speech_with_cancel(req, Some("secret-key"), &dir, None)
            .await
            .expect("speech");
        let raw = server.await.expect("server");
        let saved = std::fs::read(&media.saved_path).expect("saved file");
        let _ = std::fs::remove_dir_all(&dir);

        assert!(raw.starts_with("POST /v1/audio/speech "), "{raw}");
        assert!(raw.contains("authorization: Bearer secret-key"), "{raw}");
        let body_start = raw.find("\r\n\r\n").expect("body") + 4;
        let sent: serde_json::Value = serde_json::from_str(&raw[body_start..]).expect("json body");
        assert_eq!(
            sent,
            serde_json::json!({"model": "org/speech-model", "input": "Hello there", "voice": "voice_a", "response_format": "wav", "seed": 3})
        );
        assert_eq!(saved, WAV);
        assert!(media.saved_path.ends_with(".wav"));
        assert_eq!(media.mime_type, SPEECH_MIME);
        assert_eq!(
            media.data_url,
            format!(
                "data:audio/wav;base64,{}",
                base64::engine::general_purpose::STANDARD.encode(WAV)
            )
        );
    }

    #[tokio::test]
    async fn an_engine_refusal_is_returned_as_the_engine_wrote_it() {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let refusal = br#"{"error":{"message":"choose a voice","type":"invalid_request_error","param":"voice","code":null}}"#;
        let server = tokio::spawn(serve_once(
            listener,
            http_response("400 Bad Request", "application/json", refusal),
        ));
        let mut req = request(None, None);
        req.base_url = format!("http://{addr}/v1");
        let dir = std::env::temp_dir().join("nbx-studio-speech-refusal-unused");
        let err = generate_speech_with_cancel(req, None, &dir, None)
            .await
            .expect_err("refused");
        let raw = server.await.expect("server");
        assert!(
            !raw.to_ascii_lowercase().contains("authorization:"),
            "{raw}"
        );
        assert!(err.contains("HTTP 400"), "{err}");
        assert!(err.contains("choose a voice"), "{err}");
    }

    #[tokio::test]
    async fn cancelling_stops_a_stalled_error_body() {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let (headers_sent_tx, headers_sent_rx) = oneshot::channel::<()>();
        // Error headers announce a body that never comes: the read would wait forever.
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.expect("accept");
            let mut buf = [0u8; 4096];
            let _ = stream.read(&mut buf).await.expect("read");
            stream
                .write_all(
                    b"HTTP/1.1 500 Internal Server Error\r\nContent-Type: text/plain\r\nContent-Length: 64\r\n\r\npartial",
                )
                .await
                .expect("write");
            let _ = headers_sent_tx.send(());
            tokio::time::sleep(Duration::from_secs(60)).await;
            drop(stream);
        });
        let (cancel_tx, cancel_rx) = oneshot::channel::<()>();
        let mut req = request(None, None);
        req.base_url = format!("http://{addr}/v1");
        let dir = std::env::temp_dir().join("nbx-studio-speech-stalled-error-unused");
        let call = tokio::spawn(async move {
            generate_speech_with_cancel(req, None, &dir, Some(cancel_rx)).await
        });
        headers_sent_rx.await.expect("headers sent");
        cancel_tx.send(()).expect("cancel");
        let err = tokio::time::timeout(Duration::from_secs(5), call)
            .await
            .expect("cancel resolves the stalled error read")
            .expect("join")
            .expect_err("cancelled");
        server.abort();
        assert_eq!(err, "Speech generation cancelled.");
    }

    #[tokio::test]
    async fn cancelling_stops_the_request() {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let (tx, rx) = oneshot::channel::<()>();
        tx.send(()).expect("cancel");
        let mut req = request(None, None);
        req.base_url = format!("http://{addr}/v1");
        let dir = std::env::temp_dir().join("nbx-studio-speech-cancel-unused");
        let err = generate_speech_with_cancel(req, None, &dir, Some(rx))
            .await
            .expect_err("cancelled");
        drop(listener);
        assert_eq!(err, "Speech generation cancelled.");
    }
}
