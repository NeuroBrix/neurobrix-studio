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

use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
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
const USER_AGENT: &str = concat!("neurobrix-studio/", env!("CARGO_PKG_VERSION"));
const SIGN_IN_TIMEOUT: Duration = Duration::from_secs(300);
const MAX_AVATAR_BYTES: usize = 2 * 1024 * 1024;
const OAUTH_AVATAR_HOSTS: &[&str] = &[
    "lh3.googleusercontent.com",
    "avatars.githubusercontent.com",
    "pbs.twimg.com",
];

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct HubUser {
    pub id: String,
    pub name: Option<String>,
    pub username: Option<String>,
    pub email: Option<String>,
    pub image: Option<String>,
    pub role: String,
    /// Hub-hosted avatar URL (`account.avatar_url` / `avatarUrl`), strictly scoped to the Hub origin.
    #[serde(default, alias = "avatar_url", skip_serializing_if = "Option::is_none")]
    pub avatar_url: Option<String>,
}

/// Check whether a string is a validated base64 image data URI produced by Studio's avatar cache.
pub fn is_safe_image_data_uri(raw: &str) -> bool {
    const MAX_B64_LEN: usize = MAX_AVATAR_BYTES.div_ceil(3) * 4;
    let Some(rest) = raw.strip_prefix("data:image/") else {
        return false;
    };
    let Some((mime, b64)) = rest.split_once(";base64,") else {
        return false;
    };
    let expected_mime = match mime {
        "png" => "image/png",
        "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "gif" => "image/gif",
        _ => return false,
    };
    if b64.is_empty() || b64.len() > MAX_B64_LEN {
        return false;
    }
    let Ok(decoded) = STANDARD.decode(b64) else {
        return false;
    };
    if decoded.is_empty() || decoded.len() > MAX_AVATAR_BYTES {
        return false;
    }
    matches!(detect_image_mime(&decoded), Some((detected, _)) if detected == expected_mime)
}

/// Accept relative Hub paths (resolved against `hub_base_url`), URLs on the configured Hub origin,
/// HTTPS URLs on trusted OAuth avatar hosts (`lh3.googleusercontent.com`,
/// `avatars.githubusercontent.com`, `pbs.twimg.com`), or already-validated `data:image/*;base64,...`
/// URIs from Studio's local cache. Rejects arbitrary third-party hosts, userinfo, and untrusted schemes.
///
/// Frontend defense-in-depth mirror: `safeAvatarUrl` in `src/lib/services/studio.ts`.
pub fn sanitize_avatar_url(raw: Option<&str>, hub_base_url: &str) -> Option<String> {
    let trimmed = raw?.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.starts_with("data:") {
        return is_safe_image_data_uri(trimmed).then(|| trimmed.to_owned());
    }
    let hub = reqwest::Url::parse(hub_base_url).ok()?;
    let parsed = if trimmed.starts_with('/') && !trimmed.starts_with("//") {
        let base = hub_base_url.trim_end_matches('/');
        reqwest::Url::parse(&format!("{base}{trimmed}")).ok()?
    } else {
        reqwest::Url::parse(trimmed).ok()?
    };
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return None;
    }
    match parsed.scheme() {
        "https" => {
            let same_hub = parsed.scheme() == hub.scheme()
                && parsed.origin().is_tuple()
                && parsed.origin() == hub.origin();
            let trusted_oauth = parsed
                .host_str()
                .map(|host| {
                    OAUTH_AVATAR_HOSTS
                        .iter()
                        .any(|allowed| host.eq_ignore_ascii_case(allowed))
                })
                .unwrap_or(false);
            (same_hub || trusted_oauth).then(|| parsed.to_string())
        }
        "http" => (parsed.scheme() == hub.scheme()
            && parsed.origin().is_tuple()
            && parsed.origin() == hub.origin())
        .then(|| parsed.to_string()),
        _ => None,
    }
}

/// Normalize the signed-in user for display and persistence, stripping any untrusted avatar URL.
/// Keeps `user.avatar_url` separate from `user.image` so `enrich_avatar_from_whoami` can still
/// fetch the Hub's own avatar before falling back to `user.image`.
fn normalize_user(mut user: HubUser, hub_base_url: &str) -> HubUser {
    user.avatar_url = sanitize_avatar_url(user.avatar_url.as_deref(), hub_base_url);
    user
}

fn detect_image_mime(bytes: &[u8]) -> Option<(&'static str, &'static str)> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some(("image/png", "png"))
    } else if bytes.len() >= 3 && bytes[0] == 0xFF && bytes[1] == 0xD8 && bytes[2] == 0xFF {
        Some(("image/jpeg", "jpg"))
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some(("image/gif", "gif"))
    } else if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some(("image/webp", "webp"))
    } else {
        None
    }
}

fn clear_cached_avatar(app_data_dir: &Path) -> Result<(), String> {
    let mut errors = Vec::new();
    for ext in ["png", "jpg", "gif", "webp"] {
        let p = app_data_dir.join(format!("avatar_cache.{ext}"));
        if p.exists() {
            if let Err(err) = fs::remove_file(&p) {
                errors.push(format!("{}: {err}", p.display()));
            }
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "Could not remove cached avatar: {}",
            errors.join("; ")
        ))
    }
}

fn load_cached_avatar(app_data_dir: &Path) -> Option<String> {
    for (ext, mime) in [
        ("png", "image/png"),
        ("jpg", "image/jpeg"),
        ("webp", "image/webp"),
        ("gif", "image/gif"),
    ] {
        let p = app_data_dir.join(format!("avatar_cache.{ext}"));
        if let Ok(bytes) = fs::read(&p) {
            if !bytes.is_empty()
                && bytes.len() <= MAX_AVATAR_BYTES
                && detect_image_mime(&bytes).is_some()
            {
                return Some(format!("data:{mime};base64,{}", STANDARD.encode(&bytes)));
            }
        }
    }
    None
}

async fn fetch_and_cache_avatar(app_data_dir: &Path, hub_base_url: &str, user: &mut HubUser) {
    let candidate = user
        .avatar_url
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .or(user.image.as_deref());
    let Some(resolved) = sanitize_avatar_url(candidate, hub_base_url) else {
        user.avatar_url = load_cached_avatar(app_data_dir);
        return;
    };
    if resolved.starts_with("data:image/") {
        user.avatar_url = Some(resolved);
        return;
    }

    let fetched = async {
        let avatar_client = reqwest::Client::builder()
            .user_agent(USER_AGENT)
            .timeout(Duration::from_secs(10))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .ok()?;
        let mut resp = avatar_client.get(&resolved).send().await.ok()?;
        if !resp.status().is_success() {
            return None;
        }
        if let Some(len) = resp.content_length() {
            if len as usize > MAX_AVATAR_BYTES {
                return None;
            }
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = resp.chunk().await.ok()? {
            if bytes.len().saturating_add(chunk.len()) > MAX_AVATAR_BYTES {
                return None;
            }
            bytes.extend_from_slice(&chunk);
        }
        if bytes.is_empty() {
            return None;
        }
        let (mime, ext) = detect_image_mime(&bytes)?;
        let _ = fs::create_dir_all(app_data_dir);
        let _ = clear_cached_avatar(app_data_dir);
        let cache_path = app_data_dir.join(format!("avatar_cache.{ext}"));
        let _ = fs::write(&cache_path, &bytes);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&cache_path, fs::Permissions::from_mode(0o600));
        }
        Some(format!("data:{mime};base64,{}", STANDARD.encode(&bytes)))
    }
    .await;

    user.avatar_url = fetched
        .or_else(|| load_cached_avatar(app_data_dir))
        .or(Some(resolved));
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
    SignedOut {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        warning: Option<String>,
    },
    SignedIn {
        user: HubUser,
    },
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ExchangeResponse {
    token: String,
    expires_at: Option<String>,
    #[serde(alias = "account")]
    user: HubUser,
}

#[derive(Deserialize)]
struct MeResponse {
    #[serde(alias = "account")]
    user: HubUser,
}

#[derive(Deserialize)]
struct WhoamiAccount {
    #[serde(default, alias = "avatarUrl")]
    avatar_url: Option<String>,
}

#[derive(Deserialize)]
struct WhoamiResponse {
    account: WhoamiAccount,
}

async fn enrich_avatar_from_whoami(
    client: &reqwest::Client,
    hub_base_url: &str,
    token: &str,
    user: &mut HubUser,
) {
    if user.avatar_url.is_some() {
        return;
    }
    let base = hub_base_url.trim_end_matches('/');
    let url = format!("{base}/api/auth/whoami");
    if let Ok(resp) = client.get(&url).bearer_auth(token).send().await {
        if resp.status().is_success() {
            if let Ok(whoami) = resp.json::<WhoamiResponse>().await {
                user.avatar_url =
                    sanitize_avatar_url(whoami.account.avatar_url.as_deref(), hub_base_url);
            }
        }
    }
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

    /// Check stored session against `/api/auth/desktop/me` (with `/api/auth/whoami` fallback for avatar).
    /// Clears local credentials on 401/403; preserves cached session if offline.
    pub async fn status(&self, app_data_dir: &Path) -> AuthStatus {
        self.status_with_base(app_data_dir, HUB_BASE_URL).await
    }

    pub async fn status_with_base(&self, app_data_dir: &Path, hub_base_url: &str) -> AuthStatus {
        let Some(mut stored) = load_stored_auth(app_data_dir) else {
            return AuthStatus::SignedOut { warning: None };
        };

        let Ok(client) = reqwest::Client::builder()
            .user_agent(USER_AGENT)
            .timeout(Duration::from_secs(10))
            .build()
        else {
            return AuthStatus::SignedIn {
                user: normalize_user(stored.user, hub_base_url),
            };
        };

        let base = hub_base_url.trim_end_matches('/');
        let url = format!("{base}/api/auth/desktop/me");
        match client.get(&url).bearer_auth(&stored.token).send().await {
            Ok(resp) if resp.status().is_success() => {
                if let Ok(me) = resp.json::<MeResponse>().await {
                    let mut user = normalize_user(me.user, hub_base_url);
                    enrich_avatar_from_whoami(&client, hub_base_url, &stored.token, &mut user)
                        .await;
                    fetch_and_cache_avatar(app_data_dir, hub_base_url, &mut user).await;
                    stored.user = user;
                    let _ = save_stored_auth(app_data_dir, &stored);
                }
                AuthStatus::SignedIn {
                    user: normalize_user(stored.user, hub_base_url),
                }
            }
            Ok(resp)
                if resp.status() == reqwest::StatusCode::UNAUTHORIZED
                    || resp.status() == reqwest::StatusCode::FORBIDDEN =>
            {
                let warning = clear_stored_auth(app_data_dir);
                AuthStatus::SignedOut { warning }
            }
            // Offline or transient Hub issue: keep existing signed-in session usable.
            _ => AuthStatus::SignedIn {
                user: normalize_user(stored.user, hub_base_url),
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

        Self::exchange_code_with_base(app_data_dir, HUB_BASE_URL, &code, &code_verifier).await
    }

    /// Exchange an authorization code + PKCE verifier against a Hub base URL and persist the session.
    async fn exchange_code_with_base(
        app_data_dir: &Path,
        hub_base_url: &str,
        code: &str,
        code_verifier: &str,
    ) -> Result<AuthStatus, String> {
        let client = reqwest::Client::builder()
            .user_agent(USER_AGENT)
            .timeout(Duration::from_secs(15))
            .build()
            .map_err(|e| format!("HTTP client error: {e}"))?;

        let base = hub_base_url.trim_end_matches('/');
        let exchange_url = format!("{base}/api/auth/desktop/exchange");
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

        let mut user = normalize_user(exchanged.user, hub_base_url);
        enrich_avatar_from_whoami(&client, hub_base_url, &exchanged.token, &mut user).await;
        fetch_and_cache_avatar(app_data_dir, hub_base_url, &mut user).await;

        let stored = StoredAuth {
            token: exchanged.token,
            expires_at: exchanged.expires_at,
            user: user.clone(),
        };
        save_stored_auth(app_data_dir, &stored)?;

        Ok(AuthStatus::SignedIn { user })
    }

    /// Revoke the API token on the Hub and clear local session state.
    pub async fn sign_out(&self, app_data_dir: &Path) -> AuthStatus {
        let _ = self.cancel_sign_in();
        if let Some(stored) = load_stored_auth(app_data_dir) {
            if let Ok(client) = reqwest::Client::builder()
                .user_agent(USER_AGENT)
                .timeout(Duration::from_secs(8))
                .build()
            {
                let url = format!("{HUB_BASE_URL}/api/auth/desktop/logout");
                let _ = client.post(&url).bearer_auth(&stored.token).send().await;
            }
        }
        let warning = clear_stored_auth(app_data_dir);
        AuthStatus::SignedOut { warning }
    }
}

fn auth_file_path(app_data_dir: &Path) -> PathBuf {
    app_data_dir.join("auth.json")
}

/// The message every guarded command returns while no session is stored.
pub const SIGN_IN_REQUIRED: &str =
    "Sign in to NeuroBrix to download, serve or run models (Account, Sign in).";

/// The stored NeuroBrix session key, if a session is stored. A session kept
/// from an earlier sign-in counts while offline, exactly as
/// [`AuthManager::status_with_base`] keeps it when the Hub cannot be reached;
/// a session the Hub refused is cleared there and is absent here.
pub fn stored_session_token(app_data_dir: &Path) -> Option<String> {
    load_stored_auth(app_data_dir)
        .map(|stored| stored.token)
        .filter(|key| !key.trim().is_empty())
}

/// Guard of the commands that download, serve or run a model: a stored
/// NeuroBrix session is required in every build, the automation (`e2e`)
/// build included. Returns the session key for the commands that pass it on.
pub fn require_signed_in(app_data_dir: &Path) -> Result<String, String> {
    stored_session_token(app_data_dir).ok_or_else(|| SIGN_IN_REQUIRED.to_string())
}

/// The client header Studio sends with each engine download.
pub fn client_header() -> String {
    USER_AGENT.to_string()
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

fn clear_stored_auth(app_data_dir: &Path) -> Option<String> {
    let path = auth_file_path(app_data_dir);
    if path.exists() {
        let _ = fs::remove_file(path);
    }
    clear_cached_avatar(app_data_dir).err()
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
    fn deserializes_and_serializes_hub_avatar_url_from_snake_or_camel_case() {
        let snake_json = r#"{"id":"u1","name":"Ada Lovelace","username":"ada","email":"ada@example.org","image":"https://lh3.googleusercontent.com/a/photo","role":"USER","avatar_url":"https://neurobrix.org/api/avatar/u1?v=4"}"#;
        let snake_user: HubUser = serde_json::from_str(snake_json).expect("snake_case user");
        assert_eq!(
            snake_user.avatar_url.as_deref(),
            Some("https://neurobrix.org/api/avatar/u1?v=4")
        );

        let camel_json = r#"{"id":"u1","name":null,"username":null,"email":null,"image":null,"role":"USER","avatarUrl":"https://neurobrix.org/api/avatar/u1?v=5"}"#;
        let camel_user: HubUser = serde_json::from_str(camel_json).expect("camelCase user");
        assert_eq!(
            camel_user.avatar_url.as_deref(),
            Some("https://neurobrix.org/api/avatar/u1?v=5")
        );

        let null_json = r#"{"id":"u1","name":null,"username":null,"email":null,"image":null,"role":"USER","avatar_url":null}"#;
        let null_user: HubUser = serde_json::from_str(null_json).expect("null avatar user");
        assert_eq!(null_user.avatar_url, None);
        let serialized = serde_json::to_string(&null_user).expect("serialize");
        assert!(!serialized.contains("avatarUrl"));
    }

    #[test]
    fn avatar_url_resolves_hub_relative_and_trusted_oauth_and_rejects_untrusted() {
        let mut hub_user = user("cmabc123_XYZ-9");
        hub_user.avatar_url = Some("/api/avatar/cmabc123_XYZ-9".into());
        let shown = normalize_user(hub_user, HUB_BASE_URL);
        assert_eq!(
            shown.avatar_url.as_deref(),
            Some("https://neurobrix.org/api/avatar/cmabc123_XYZ-9")
        );

        // Missing avatar_url stays None in normalize_user so enrich_avatar_from_whoami runs first;
        // fetch_and_cache_avatar falls back to trusted OAuth `image` when avatar_url is still None.
        assert_eq!(
            normalize_user(user("cmabc123_XYZ-9"), HUB_BASE_URL).avatar_url,
            None
        );

        // Trusted OAuth HTTPS hosts are accepted; arbitrary external hosts are stripped.
        for trusted in [
            "https://lh3.googleusercontent.com/a/photo.jpg",
            "https://avatars.githubusercontent.com/u/123?v=4",
            "https://pbs.twimg.com/profile_images/1/avatar.jpg",
            "data:image/png;base64,iVBORw0KGgo=",
        ] {
            let mut ok_user = user("cmabc123_XYZ-9");
            ok_user.avatar_url = Some(trusted.into());
            assert_eq!(
                normalize_user(ok_user, HUB_BASE_URL).avatar_url.as_deref(),
                Some(trusted)
            );
        }

        for external in [
            "https://evil.example/avatar.png",
            "https://neurobrix.org.evil.example/api/avatar/u1",
            "javascript:alert(1)",
            "data:text/html,<script>alert(1)</script>",
            "file:///etc/passwd",
        ] {
            let mut bad_user = user("cmabc123_XYZ-9");
            bad_user.avatar_url = Some(external.into());
            bad_user.image = None;
            assert_eq!(
                normalize_user(bad_user, HUB_BASE_URL).avatar_url,
                None,
                "expected untrusted URL {external:?} to be stripped"
            );
        }
    }

    #[test]
    fn sanitize_avatar_url_allows_hub_relative_oauth_and_validated_data_uri() {
        assert_eq!(
            sanitize_avatar_url(
                Some("  https://neurobrix.org/api/avatar/cmabc123?v=2  "),
                HUB_BASE_URL
            )
            .as_deref(),
            Some("https://neurobrix.org/api/avatar/cmabc123?v=2")
        );
        assert_eq!(
            sanitize_avatar_url(Some("/api/avatar/u1"), HUB_BASE_URL).as_deref(),
            Some("https://neurobrix.org/api/avatar/u1")
        );
        assert_eq!(
            sanitize_avatar_url(
                Some("http://127.0.0.1:4100/api/avatar/u1?v=1"),
                "http://127.0.0.1:4100"
            )
            .as_deref(),
            Some("http://127.0.0.1:4100/api/avatar/u1?v=1")
        );
        assert_eq!(
            sanitize_avatar_url(
                Some("data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII="),
                HUB_BASE_URL
            )
            .as_deref(),
            Some("data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=")
        );
        for bad in [
            "",
            "   ",
            "//evil.example/a.png",
            "javascript:alert(1)",
            "data:text/html,<script>alert(1)</script>",
            "data:image/png;base64,AAAA",
            "data:image/svg+xml;base64,AAAA",
            "file:///etc/passwd",
            "https://evil.example/avatar.png",
            "https://neurobrix.org.evil.example/api/avatar/u1",
            "https://user@neurobrix.org/api/avatar/u1",
            "https://user:pass@neurobrix.org/api/avatar/u1",
            "http://neurobrix.org/api/avatar/u1",
            "http://lh3.googleusercontent.com/a/photo.jpg",
            "http://evil.example/a.png",
            "http://127.0.0.1:4100/api/avatar/u1?v=1",
        ] {
            assert_eq!(
                sanitize_avatar_url(Some(bad), HUB_BASE_URL),
                None,
                "expected None for {bad:?}"
            );
        }
        assert_eq!(
            sanitize_avatar_url(
                Some("http://127.0.0.1:4200/api/avatar/u1"),
                "http://127.0.0.1:4100"
            ),
            None
        );
        assert_eq!(
            sanitize_avatar_url(
                Some("https://127.0.0.1:4100/api/avatar/u1"),
                "http://127.0.0.1:4100"
            ),
            None
        );
    }

    #[test]
    fn avatar_cache_validates_magic_bytes_and_clears_on_signout() {
        let dir =
            std::env::temp_dir().join(format!("nbx_avatar_cache_test_{}", random_base64url(10)));
        fs::create_dir_all(&dir).expect("temp dir");
        assert_eq!(
            detect_image_mime(b"\x89PNG\r\n\x1a\nrest"),
            Some(("image/png", "png"))
        );
        assert_eq!(
            detect_image_mime(b"\xFF\xD8\xFF\xE0rest"),
            Some(("image/jpeg", "jpg"))
        );
        assert_eq!(
            detect_image_mime(b"RIFF1234WEBPdata"),
            Some(("image/webp", "webp"))
        );
        assert_eq!(detect_image_mime(b"GIF89adata"), Some(("image/gif", "gif")));
        assert_eq!(detect_image_mime(b"<svg>bad</svg>"), None);

        fs::write(dir.join("avatar_cache.png"), b"\x89PNG\r\n\x1a\nfake").expect("write");
        let cached = load_cached_avatar(&dir).expect("cached data uri");
        assert!(cached.starts_with("data:image/png;base64,"));

        clear_stored_auth(&dir);
        assert_eq!(load_cached_avatar(&dir), None);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn user_agent_uses_cargo_pkg_version() {
        let expected = format!("neurobrix-studio/{}", env!("CARGO_PKG_VERSION"));
        assert_eq!(USER_AGENT, expected);
    }

    #[tokio::test]
    async fn status_reads_whoami_avatar_url_rejects_untrusted_and_persists() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Arc;

        let dir = std::env::temp_dir().join(format!(
            "studio_auth_1601_test_{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        ));
        let _ = fs::remove_dir_all(&dir);

        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let base_url = format!("http://127.0.0.1:{port}");
        let me_calls = Arc::new(AtomicUsize::new(0));
        let me_calls_srv = Arc::clone(&me_calls);
        let base_srv = base_url.clone();

        let server = tokio::spawn(async move {
            for _ in 0..4 {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                let mut buf = [0u8; 4096];
                let n = stream.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let path = req
                    .lines()
                    .next()
                    .and_then(|l| l.split_whitespace().nth(1))
                    .unwrap_or("/");
                let body = if path == "/api/auth/desktop/me" {
                    let idx = me_calls_srv.fetch_add(1, Ordering::SeqCst);
                    if idx == 0 {
                        r#"{"user":{"id":"u1","name":"Ada Lovelace","username":"ada","email":"ada@example.org","image":"https://lh3.googleusercontent.com/a/photo","role":"USER"}}"#.to_string()
                    } else {
                        r#"{"user":{"id":"u1","name":"Ada Lovelace","username":"ada","email":"ada@example.org","image":"https://lh3.googleusercontent.com/a/photo","role":"USER","avatarUrl":"javascript:alert(1)"}}"#.to_string()
                    }
                } else if path == "/api/auth/whoami" {
                    let count = me_calls_srv.load(Ordering::SeqCst);
                    if count <= 1 {
                        format!(
                            r#"{{"account":{{"id":"u1","avatar_url":"{base_srv}/api/avatar/u1?v=7"}}}}"#
                        )
                    } else {
                        r#"{"account":{"id":"u1","avatar_url":null}}"#.to_string()
                    }
                } else {
                    "{}".to_string()
                };
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = stream.write_all(resp.as_bytes()).await;
            }
        });

        save_stored_auth(
            &dir,
            &StoredAuth {
                token: "nbx_test_token".into(),
                expires_at: None,
                user: user("u1"),
            },
        )
        .expect("save seed auth");

        let mgr = AuthManager::new();
        let status1 = mgr.status_with_base(&dir, &base_url).await;
        match status1 {
            AuthStatus::SignedIn { user } => {
                assert_eq!(
                    user.avatar_url.as_deref(),
                    Some(format!("{base_url}/api/avatar/u1?v=7").as_str())
                );
            }
            AuthStatus::SignedOut { .. } => panic!("expected SignedIn"),
        }

        // Persisted to auth.json for offline use
        let persisted = load_stored_auth(&dir).expect("persisted auth");
        assert_eq!(
            persisted.user.avatar_url.as_deref(),
            Some(format!("{base_url}/api/avatar/u1?v=7").as_str())
        );

        // Untrusted scheme in me + null in whoami falls back to trusted OAuth user.image
        let status2 = mgr.status_with_base(&dir, &base_url).await;
        match status2 {
            AuthStatus::SignedIn { user } => {
                assert_eq!(
                    user.avatar_url.as_deref(),
                    Some("https://lh3.googleusercontent.com/a/photo")
                );
            }
            AuthStatus::SignedOut { .. } => panic!("expected SignedIn"),
        }

        drop(server);
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn exchange_reads_account_avatar_url_and_persists_session() {
        let dir = std::env::temp_dir().join(format!(
            "studio_exchange_1601_test_{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        ));
        let _ = fs::remove_dir_all(&dir);

        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let base_url = format!("http://127.0.0.1:{port}");
        let expected_avatar = format!("{base_url}/api/avatar/u99?v=12");
        let expected_avatar_srv = expected_avatar.clone();

        let server = tokio::spawn(async move {
            let Ok((mut stream, _)) = listener.accept().await else {
                return;
            };
            let mut buf = [0u8; 4096];
            let _ = stream.read(&mut buf).await;
            let body = format!(
                r#"{{"token":"nbx_tok_99","expiresAt":null,"account":{{"id":"u99","name":"Grace Hopper","username":"grace","email":"grace@example.org","image":null,"role":"USER","avatar_url":"{expected_avatar_srv}"}}}}"#
            );
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = stream.write_all(resp.as_bytes()).await;
        });

        let status = AuthManager::exchange_code_with_base(&dir, &base_url, "code_1", "verifier_1")
            .await
            .expect("exchange succeeds");
        match status {
            AuthStatus::SignedIn { user } => {
                assert_eq!(user.id, "u99");
                assert_eq!(user.avatar_url.as_deref(), Some(expected_avatar.as_str()));
            }
            AuthStatus::SignedOut { .. } => panic!("expected SignedIn"),
        }

        let persisted = load_stored_auth(&dir).expect("persisted");
        assert_eq!(
            persisted.user.avatar_url.as_deref(),
            Some(expected_avatar.as_str())
        );

        drop(server);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn tauri_conf_csp_permits_hub_avatar_origin() {
        let conf: serde_json::Value =
            serde_json::from_str(include_str!("../tauri.conf.json")).expect("tauri.conf.json");
        let csp = conf["app"]["security"]["csp"]
            .as_str()
            .expect("app.security.csp string");
        let img_src = csp
            .split(';')
            .map(str::trim)
            .find(|d| d.starts_with("img-src "))
            .expect("img-src directive");
        assert!(
            img_src.contains(HUB_BASE_URL),
            "img-src must allow {HUB_BASE_URL}: {img_src}"
        );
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

    #[test]
    fn clear_stored_auth_returns_warning_when_avatar_removal_fails_but_still_clears_credentials() {
        let dir =
            std::env::temp_dir().join(format!("studio-auth-clear-warn-{}", random_base64url(6)));
        fs::create_dir_all(&dir).unwrap();
        let stored = StoredAuth {
            token: "tok".into(),
            expires_at: None,
            user: user("u1"),
        };
        save_stored_auth(&dir, &stored).unwrap();
        // A directory at avatar_cache.png makes fs::remove_file fail on all platforms.
        fs::create_dir_all(dir.join("avatar_cache.png")).unwrap();

        let warning = clear_stored_auth(&dir);
        assert!(
            warning
                .as_deref()
                .is_some_and(|w| w.contains("Could not remove cached avatar")),
            "expected avatar removal warning, got {warning:?}"
        );
        assert!(
            !auth_file_path(&dir).exists(),
            "credentials must still be removed when avatar cleanup fails"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_guard_refuses_without_a_stored_session_and_passes_with_one() {
        let dir = std::env::temp_dir().join(format!("studio-auth-guard-{}", random_base64url(6)));
        assert_eq!(require_signed_in(&dir), Err(SIGN_IN_REQUIRED.to_string()));
        let stored = StoredAuth {
            token: "fake-session-key".into(),
            expires_at: None,
            user: user("u1"),
        };
        save_stored_auth(&dir, &stored).expect("save");
        assert_eq!(require_signed_in(&dir).as_deref(), Ok("fake-session-key"));
        assert_eq!(
            stored_session_token(&dir).as_deref(),
            Some("fake-session-key")
        );
        let _ = clear_stored_auth(&dir);
        assert!(require_signed_in(&dir).is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_empty_stored_key_is_no_session() {
        let dir = std::env::temp_dir().join(format!("studio-auth-empty-{}", random_base64url(6)));
        let stored = StoredAuth {
            token: "  ".into(),
            expires_at: None,
            user: user("u1"),
        };
        save_stored_auth(&dir, &stored).expect("save");
        assert!(require_signed_in(&dir).is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_guard_has_no_automation_bypass() {
        // A checkout with CRLF line ends must read the same body.
        let source = include_str!("auth.rs").replace("\r\n", "\n");
        let start = source.find("pub fn require_signed_in").expect("guard");
        let end = source[start..].find("\n}\n").expect("guard end") + start;
        let body = &source[start..end];
        assert!(
            !body.contains("cfg("),
            "the sign-in guard must hold in every build"
        );
        assert!(
            !body.contains("env::var"),
            "no variable may open the sign-in guard"
        );
    }

    #[test]
    fn the_client_header_names_studio_and_its_version() {
        assert_eq!(
            client_header(),
            format!("neurobrix-studio/{}", env!("CARGO_PKG_VERSION"))
        );
    }
}
