//! The engine's API key, read and sent from this one place.
//!
//! `neurobrix serve --api-key-file` refuses every route without
//! `Authorization: Bearer <key>`. Every HTTP call Studio makes to the engine is built
//! here, so no caller can forget the key. The key never reaches a log, an error message,
//! an event or a `Debug` output, and it is only sent to this machine or to the host the
//! user configured for serving.

use reqwest::{Client, RequestBuilder};
use std::fmt;
use std::path::Path;

use super::serve::{is_loopback_host, ServeStartConfig};
use crate::storage::StudioSettings;

/// How Studio addresses the engine: the configured key, if any, and where it may go.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct EngineAccess {
    key: Option<String>,
    key_file: Option<String>,
    host: String,
}

impl fmt::Debug for EngineAccess {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EngineAccess")
            .field("key", &self.key.as_ref().map(|_| "<hidden>"))
            .field("key_file", &self.key_file)
            .field("host", &self.host)
            .finish()
    }
}

impl EngineAccess {
    /// Read the key named by `key_file`. No file configured means no key; a file that
    /// cannot be read or is empty is an error naming it, as the engine itself does.
    pub fn read(key_file: Option<&str>, host: Option<&str>) -> Result<Self, String> {
        let host = host.unwrap_or_default().trim().to_owned();
        let Some(path) = key_file.map(str::trim).filter(|p| !p.is_empty()) else {
            return Ok(Self {
                host,
                ..Self::default()
            });
        };
        let key = std::fs::read_to_string(Path::new(path))
            .map_err(|err| format!("Could not read the API key file '{path}': {err}"))?
            .trim()
            .to_owned();
        if key.is_empty() {
            return Err(format!("The API key file '{path}' is empty."));
        }
        Ok(Self {
            key: Some(key),
            key_file: Some(path.to_owned()),
            host,
        })
    }

    pub fn from_settings(settings: &StudioSettings) -> Result<Self, String> {
        Self::read(Some(&settings.api_key_file), Some(&settings.serve_host))
    }

    pub fn from_start_config(config: &ServeStartConfig) -> Result<Self, String> {
        Self::read(config.api_key_file.as_deref(), config.host.as_deref())
    }

    pub fn has_key(&self) -> bool {
        self.key.is_some()
    }

    /// The host the engine was told to listen on, as configured (empty for the default).
    pub fn host(&self) -> &str {
        &self.host
    }

    /// The key file to hand to a program that calls the engine itself (`nibux`), when the
    /// key may be sent to `url`. The path travels on the command line, never the key.
    pub fn key_file_for(&self, url: &str) -> Option<&str> {
        self.may_send_to(url)
            .then_some(self.key_file.as_deref())
            .flatten()
    }

    pub fn get(&self, client: &Client, url: &str) -> RequestBuilder {
        self.authorize(client.get(url), url)
    }

    pub fn post(&self, client: &Client, url: &str) -> RequestBuilder {
        self.authorize(client.post(url), url)
    }

    fn authorize(&self, request: RequestBuilder, url: &str) -> RequestBuilder {
        match &self.key {
            Some(key) if self.may_send_to(url) => request.bearer_auth(key),
            _ => request,
        }
    }

    fn may_send_to(&self, url: &str) -> bool {
        let Ok(url) = reqwest::Url::parse(url) else {
            return false;
        };
        let Some(host) = url.host_str() else {
            return false;
        };
        let bare = |h: &str| {
            h.trim_matches(|c| c == '[' || c == ']')
                .to_ascii_lowercase()
        };
        is_loopback_host(host) || (!self.host.is_empty() && bare(host) == bare(&self.host))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key_file(name: &str, content: &str) -> std::path::PathBuf {
        let path = std::env::temp_dir().join(format!(
            "nbx-studio-access-{name}-{}.key",
            std::process::id()
        ));
        std::fs::write(&path, content).expect("write key file");
        path
    }

    fn sent_header(access: &EngineAccess, url: &str) -> Option<String> {
        access
            .post(&Client::new(), url)
            .build()
            .expect("request")
            .headers()
            .get(reqwest::header::AUTHORIZATION)
            .map(|v| v.to_str().expect("ascii header").to_owned())
    }

    #[test]
    fn sends_the_key_to_this_machine_and_the_configured_host_only() {
        let path = key_file("hosts", "  test-key-1\n");
        let access =
            EngineAccess::read(path.to_str(), Some("192.0.2.10")).expect("readable key file");
        let _ = std::fs::remove_file(&path);
        let bearer = Some("Bearer test-key-1".to_owned());
        assert_eq!(
            sent_header(&access, "http://127.0.0.1:8765/v1/models"),
            bearer
        );
        assert_eq!(sent_header(&access, "http://[::1]:8765/v1/models"), bearer);
        assert_eq!(
            sent_header(&access, "http://192.0.2.10:8765/v1/models"),
            bearer
        );
        assert_eq!(
            sent_header(&access, "http://198.51.100.7:8765/v1/models"),
            None
        );
        assert_eq!(access.key_file_for("http://198.51.100.7:8765/v1"), None);
        assert_eq!(
            access.key_file_for("http://127.0.0.1:8765/v1"),
            path.to_str()
        );
    }

    #[test]
    fn never_shows_the_key() {
        let path = key_file("debug", "test-key-2");
        let access = EngineAccess::read(path.to_str(), None).expect("readable key file");
        let _ = std::fs::remove_file(&path);
        assert!(!format!("{access:?}").contains("test-key-2"));
    }

    #[test]
    fn no_file_means_no_key_and_a_bad_file_is_named() {
        assert!(!EngineAccess::read(Some("  "), None)
            .expect("no key configured")
            .has_key());
        let missing = EngineAccess::read(Some("/nonexistent/engine.key"), None);
        assert!(missing.unwrap_err().contains("/nonexistent/engine.key"));
        let path = key_file("empty", " \n");
        let empty = EngineAccess::read(path.to_str(), None);
        let _ = std::fs::remove_file(&path);
        assert!(empty.unwrap_err().contains("is empty"));
    }
}
