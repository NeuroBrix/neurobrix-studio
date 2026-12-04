//! Enterprise RFC 8252 Desktop Authentication (System Browser + Loopback + PKCE S256).
//!
//! Flow:
//! 1. Generate cryptographically random `state` and PKCE `code_verifier` / `code_challenge`.
//! 2. Bind an ephemeral loopback listener on `127.0.0.1:0`.
//! 3. Open the user's real system browser to `https://neurobrix.org/auth/desktop?...`
//!    so Google, GitHub, X/Twitter, and Email & Password work natively without WebView blocks.
//! 4. Receive the one-time authorization `code` on `http://127.0.0.1:<port>/callback`,
//!    verify `state`, exchange `code + code_verifier` at `/api/auth/desktop/exchange`
//!    for a real Hub `ApiToken` (`nbx_...`), and store it locally with restricted file permissions.

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use rand::rngs::OsRng;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::oneshot;

const HUB_BASE_URL: &str = "https://neurobrix.org";
const SIGN_IN_TIMEOUT: Duration = Duration::from_secs(300);

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct HubUser {
    pub id: String,
    pub name: Option<String>,
    pub username: Option<String>,
    pub email: Option<String>,
    pub image: Option<String>,
    pub role: String,
    /// The hub's own copy of the account's picture (`/api/avatar/<id>`), which the app
    /// may load; set by Studio, never read from the hub's reply.
    #[serde(default, skip_deserializing)]
    pub avatar_url: Option<String>,
}

/// The URL of the account's picture as the hub serves it, for an id the hub accepts.
fn hub_avatar_url(id: &str) -> Option<String> {
    let accepted = (1..=64).contains(&id.len())
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
    accepted.then(|| format!("{HUB_BASE_URL}/api/avatar/{id}"))
}

/// The signed-in user as the app shows it: with the hub's own avatar URL.
fn shown(mut user: HubUser) -> HubUser {
    user.avatar_url = hub_avatar_url(&user.id);
    user
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StoredAuth {
    token: String,
    expires_at: Option<String>,
    user: HubUser,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum AuthStatus {
    SignedOut,
    SignedIn { user: HubUser },
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ExchangeResponse {
    token: String,
    expires_at: Option<String>,
    user: HubUser,
}

#[derive(Deserialize)]
struct MeResponse {
    user: HubUser,
}

#[derive(Default)]
pub struct AuthManager {
    cancel_tx: Mutex<Option<oneshot::Sender<()>>>,
}

impl AuthManager {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel_sign_in(&self) -> bool {
        let mut guard = self.cancel_tx.lock().expect("auth cancel lock");
        if let Some(tx) = guard.take() {
            let _ = tx.send(());
            true
        } else {
            false
        }
    }

    /// Check stored session against `/api/auth/desktop/me`.
    /// Clears local credentials on 401/403; preserves cached session if offline.
    pub async fn status(&self, app_data_dir: &Path) -> AuthStatus {
        let Some(mut stored) = load_stored_auth(app_data_dir) else {
            return AuthStatus::SignedOut;
        };

        let Ok(client) = reqwest::Client::builder()
            .user_agent("neurobrix-studio/0.0.5")
            .timeout(Duration::from_secs(10))
            .build()
        else {
            return AuthStatus::SignedIn {
                user: shown(stored.user),
            };
        };

        let url = format!("{HUB_BASE_URL}/api/auth/desktop/me");
        match client.get(&url).bearer_auth(&stored.token).send().await {
            Ok(resp) if resp.status().is_success() => {
                if let Ok(me) = resp.json::<MeResponse>().await {
                    stored.user = me.user;
                    let _ = save_stored_auth(app_data_dir, &stored);
                }
                AuthStatus::SignedIn {
                    user: shown(stored.user),
                }
            }
            Ok(resp)
                if resp.status() == reqwest::StatusCode::UNAUTHORIZED
                    || resp.status() == reqwest::StatusCode::FORBIDDEN =>
            {
                clear_stored_auth(app_data_dir);
                AuthStatus::SignedOut
            }
            // Offline or transient Hub issue: keep existing signed-in session usable.
            _ => AuthStatus::SignedIn {
                user: shown(stored.user),
            },
        }
    }

    /// Execute the RFC 8252 loopback + PKCE browser sign-in flow.
    pub async fn sign_in<F>(
        &self,
        app_data_dir: &Path,
        mode: &str,
        open_browser: F,
    ) -> Result<AuthStatus, String>
    where
        F: FnOnce(&str) -> Result<(), String>,
    {
        let _ = self.cancel_sign_in();
        let (tx, mut rx) = oneshot::channel::<()>();
        {
            let mut guard = self.cancel_tx.lock().expect("auth cancel lock");
            *guard = Some(tx);
        }

        let state = random_base64url(24);
        let code_verifier = random_base64url(48);
        let code_challenge = pkce_s256_challenge(&code_verifier);

        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .map_err(|e| format!("Could not start local sign-in callback listener: {e}"))?;
        let port = listener
            .local_addr()
            .map_err(|e| format!("Could not resolve loopback port: {e}"))?
            .port();

        let normalized_mode = if mode == "register" {
            "register"
        } else {
            "login"
        };
        let auth_url = format!(
            "{HUB_BASE_URL}/auth/desktop?port={port}&state={state}&code_challenge={code_challenge}&mode={normalized_mode}&client=NeuroBrix%20Studio"
        );

        open_browser(&auth_url)?;

        let code = tokio::select! {
            _ = &mut rx => {
                return Err("Sign-in cancelled.".into());
            }
            res = tokio::time::timeout(SIGN_IN_TIMEOUT, wait_for_callback(listener, &state)) => {
                match res {
                    Ok(Ok(code)) => code,
                    Ok(Err(err)) => return Err(err),
                    Err(_) => return Err("Sign-in timed out. Please try again.".into()),
                }
            }
        };

        let client = reqwest::Client::builder()
            .user_agent("neurobrix-studio/0.0.5")
            .timeout(Duration::from_secs(15))
            .build()
            .map_err(|e| format!("HTTP client error: {e}"))?;

        let exchange_url = format!("{HUB_BASE_URL}/api/auth/desktop/exchange");
        let resp = client
            .post(&exchange_url)
            .json(&serde_json::json!({
                "code": code,
                "code_verifier": code_verifier,
            }))
            .send()
            .await
            .map_err(|e| format!("Could not reach NeuroBrix Hub to complete sign-in: {e}"))?;

        if !resp.status().is_success() {
            let status = resp.status();
            let detail = resp.text().await.unwrap_or_default();
            return Err(format!(
                "Hub rejected sign-in exchange (HTTP {status}): {detail}"
            ));
        }

        let exchanged: ExchangeResponse = resp
            .json()
            .await
            .map_err(|e| format!("Invalid sign-in response from Hub: {e}"))?;

        let stored = StoredAuth {
            token: exchanged.token,
            expires_at: exchanged.expires_at,
            user: exchanged.user.clone(),
        };
        save_stored_auth(app_data_dir, &stored)?;

        Ok(AuthStatus::SignedIn {
            user: shown(exchanged.user),
        })
    }

    /// Revoke the API token on the Hub and clear local session state.
    pub async fn sign_out(&self, app_data_dir: &Path) -> AuthStatus {
        let _ = self.cancel_sign_in();
        if let Some(stored) = load_stored_auth(app_data_dir) {
            if let Ok(client) = reqwest::Client::builder()
                .user_agent("neurobrix-studio/0.0.5")
                .timeout(Duration::from_secs(8))
                .build()
            {
                let url = format!("{HUB_BASE_URL}/api/auth/desktop/logout");
                let _ = client.post(&url).bearer_auth(&stored.token).send().await;
            }
        }
        clear_stored_auth(app_data_dir);
        AuthStatus::SignedOut
    }
}

fn auth_file_path(app_data_dir: &Path) -> PathBuf {
    app_data_dir.join("auth.json")
}

fn load_stored_auth(app_data_dir: &Path) -> Option<StoredAuth> {
    let text = fs::read_to_string(auth_file_path(app_data_dir)).ok()?;
    serde_json::from_str::<StoredAuth>(&text).ok()
}

fn save_stored_auth(app_data_dir: &Path, auth: &StoredAuth) -> Result<(), String> {
    fs::create_dir_all(app_data_dir).map_err(|e| format!("Could not create app data dir: {e}"))?;
    let path = auth_file_path(app_data_dir);
    let json = serde_json::to_string_pretty(auth).map_err(|e| e.to_string())?;
    fs::write(&path, json).map_err(|e| format!("Could not save session: {e}"))?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o600));
    }

    Ok(())
}

fn clear_stored_auth(app_data_dir: &Path) {
    let path = auth_file_path(app_data_dir);
    if path.exists() {
        let _ = fs::remove_file(path);
    }
}

pub fn random_base64url(num_bytes: usize) -> String {
    let mut bytes = vec![0u8; num_bytes];
    OsRng.fill_bytes(&mut bytes);
    URL_SAFE_NO_PAD.encode(bytes)
}

pub fn pkce_s256_challenge(code_verifier: &str) -> String {
    let digest = Sha256::digest(code_verifier.as_bytes());
    URL_SAFE_NO_PAD.encode(digest)
}

async fn wait_for_callback(listener: TcpListener, expected_state: &str) -> Result<String, String> {
    loop {
        let (mut stream, _) = listener
            .accept()
            .await
            .map_err(|e| format!("Callback accept error: {e}"))?;

        let mut buf = [0u8; 4096];
        let n = stream
            .read(&mut buf)
            .await
            .map_err(|e| format!("Callback read error: {e}"))?;
        let req = String::from_utf8_lossy(&buf[..n]);
        let first_line = req.lines().next().unwrap_or("");

        // Ignore browser favicon probes; wait for /callback.
        let Some(path) = first_line.split_whitespace().nth(1) else {
            let _ = write_http_response(&mut stream, "400 Bad Request", "Invalid request.").await;
            continue;
        };
        if !path.starts_with("/callback") {
            let _ = write_http_response(&mut stream, "404 Not Found", "Not found.").await;
            continue;
        }

        match parse_callback_query(path, expected_state) {
            Ok(code) => {
                let html = r#"<!doctype html><html><head><meta charset="utf-8"><title>NeuroBrix Studio</title><style>body{font-family:system-ui,-apple-system,sans-serif;background:#1e2024;color:#eceef2;display:grid;place-items:center;min-height:100vh;margin:0}main{max-width:420px;text-align:center;padding:2rem;border:1px solid #353942;border-radius:14px;background:#272a30}h1{font-size:1.25rem;margin:0 0 .5rem}p{font-size:.9rem;color:#b2b7c2;margin:0}</style></head><body><main><h1>Signed in to NeuroBrix Studio</h1><p>You can close this browser tab and return to NeuroBrix Studio.</p></main></body></html>"#;
                let _ = write_http_response(&mut stream, "200 OK", html).await;
                return Ok(code);
            }
            Err(err) => {
                let _ = write_http_response(
                    &mut stream,
                    "400 Bad Request",
                    "Sign-in verification failed. Please return to NeuroBrix Studio and try again.",
                )
                .await;
                return Err(err);
            }
        }
    }
}

async fn write_http_response(
    stream: &mut tokio::net::TcpStream,
    status: &str,
    body: &str,
) -> std::io::Result<()> {
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(response.as_bytes()).await?;
    stream.flush().await
}

pub fn parse_callback_query(path: &str, expected_state: &str) -> Result<String, String> {
    let query = path.split_once('?').map(|(_, q)| q).unwrap_or("");
    let mut code: Option<String> = None;
    let mut state: Option<String> = None;

    for pair in query.split('&') {
        if let Some((k, v)) = pair.split_once('=') {
            let decoded = percent_decode(v);
            match k {
                "code" => code = Some(decoded),
                "state" => state = Some(decoded),
                _ => {}
            }
        }
    }

    let got_state = state.ok_or_else(|| "Missing state parameter in callback.".to_owned())?;
    if got_state != expected_state {
        return Err("State mismatch in sign-in callback (CSRF check failed).".into());
    }
    let got_code = code
        .filter(|c| !c.is_empty())
        .ok_or_else(|| "Missing authorization code in sign-in callback.".to_owned())?;
    Ok(got_code)
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                if let Ok(val) = u8::from_str_radix(hex, 16) {
                    out.push(val);
                    i += 3;
                    continue;
                }
            }
        } else if bytes[i] == b'+' {
            out.push(b' ');
            i += 1;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn user(id: &str) -> HubUser {
        HubUser {
            id: id.into(),
            name: Some("Ada Lovelace".into()),
            username: None,
            email: None,
            image: Some("https://lh3.googleusercontent.com/a/photo".into()),
            role: "USER".into(),
            avatar_url: None,
        }
    }

    #[test]
    fn the_shown_picture_is_the_hubs_own_copy_never_the_providers() {
        let shown_user = shown(user("cmabc123_XYZ-9"));
        assert_eq!(
            shown_user.avatar_url.as_deref(),
            Some("https://neurobrix.org/api/avatar/cmabc123_XYZ-9")
        );
        for bad in ["", "../me", "a b", &"x".repeat(65)] {
            assert_eq!(shown(user(bad)).avatar_url, None, "id {bad:?}");
        }
    }

    #[test]
    fn a_hub_reply_cannot_set_the_avatar_url() {
        let json = r#"{"id":"u1","name":null,"username":null,"email":null,"image":null,"role":"USER","avatarUrl":"https://evil.example/x.png"}"#;
        let user: HubUser = serde_json::from_str(json).expect("hub user");
        assert_eq!(user.avatar_url, None);
    }

    #[test]
    fn pkce_s256_matches_rfc7636_test_vector() {
        // RFC 7636 Appendix B test vector
        let verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
        let expected = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM";
        assert_eq!(pkce_s256_challenge(verifier), expected);
    }

    #[test]
    fn parses_valid_callback_and_rejects_state_mismatch() {
        let ok = parse_callback_query("/callback?code=abc.123&state=xyz999", "xyz999")
            .expect("valid callback");
        assert_eq!(ok, "abc.123");

        assert!(parse_callback_query("/callback?code=abc.123&state=wrong", "xyz999").is_err());
        assert!(parse_callback_query("/callback?state=xyz999", "xyz999").is_err());
    }
}
