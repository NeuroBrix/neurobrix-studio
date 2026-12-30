//! Studio's own update, in two separate steps.
//!
//! The first step runs in the background: it asks the release feed whether a newer
//! Studio exists and downloads it. The download is checked against the minisign public
//! key of `plugins.updater.pubkey`, and the bytes are only kept in memory. The second
//! step runs only when the person presses "Restart & Install". It is refused while
//! Studio is busy. It stops the engine Studio started, checks the signature once more,
//! and then installs.
//!
//! The release feed and every download are https only: an override through
//! [`ENDPOINT_OVERRIDE_ENV`] (end-to-end tests) is honoured only when it is https,
//! and `dangerousInsecureTransportProtocol` is never set.
//!
//! The signature's trusted comment carries no version with the current Tauri CLI
//! (`timestamp:` and `file:` only), so `require_signed_version` stays off: turning
//! it on would reject every release this CLI signs.
//!
//! The Microsoft Store build ships with an empty key and no endpoints
//! (`tauri.store.conf.json`): the Store updates the app itself, so here the
//! updater is off and never calls the feed.

use crate::engine::catalog::{StudioReleaseCheck, STUDIO_DOWNLOAD_URL};
use base64::Engine as _;
use serde::Serialize;
use std::sync::Mutex;

/// Where a person downloads Studio by hand when an automatic step fails.
pub const MANUAL_DOWNLOAD_URL: &str = STUDIO_DOWNLOAD_URL;

/// Replaces the release feed for end-to-end tests. Read only when it is an https URL.
pub const ENDPOINT_OVERRIDE_ENV: &str = "NEUROBRIX_STUDIO_UPDATER_URL";

/// The answer of the background check, as the web view reads it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum UpdateCheckOutcome {
    /// A newer Studio was downloaded, its signature is valid, and it waits for the person.
    ReadyToInstall {
        version: String,
        notes: Option<String>,
    },
    UpToDate,
    /// A newer Studio exists but the automatic step failed: the person downloads it.
    FallbackManual {
        version: Option<String>,
        download_url: String,
        reason: String,
    },
    /// Neither the feed nor the release page answered: nothing is shown.
    CheckFailed {
        reason: String,
    },
    /// This build updates through its store; the feed is never called.
    Disabled,
}

/// The work that makes an install unsafe while it runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActivityKind {
    Generation,
    Import,
    CodeTask,
    EngineInstall,
    /// A model daemon being started: started during the install, it would
    /// outlive the engine stop and be orphaned by the restart.
    ModelStart,
}

impl ActivityKind {
    const ALL: [ActivityKind; 5] = [
        ActivityKind::Generation,
        ActivityKind::Import,
        ActivityKind::CodeTask,
        ActivityKind::EngineInstall,
        ActivityKind::ModelStart,
    ];

    fn index(self) -> usize {
        self as usize
    }

    /// Why the install waits, said to the person.
    pub fn refusal(self) -> String {
        let what = match self {
            ActivityKind::Generation => "a generation is running",
            ActivityKind::Import => "a model download is running",
            ActivityKind::CodeTask => "an NBX Code task is running",
            ActivityKind::EngineInstall => "the engine is being installed",
            ActivityKind::ModelStart => "a model is starting",
        };
        format!("The update can be installed once {what} has finished.")
    }
}

/// Why new work is refused while the update installs.
pub const INSTALLING_REFUSAL: &str =
    "Studio is installing its update and restarts in a moment; start this again after the restart.";

#[derive(Default)]
struct ActivityState {
    counts: [usize; 5],
    installing: bool,
}

impl ActivityState {
    fn busy(&self) -> Option<ActivityKind> {
        ActivityKind::ALL
            .into_iter()
            .find(|kind| self.counts[kind.index()] > 0)
    }
}

/// Counts the work in flight, one counter per kind, and the install reservation.
/// Each command that starts such work holds an [`ActivityGuard`] for as long as
/// it runs. The idle check and the reservation are one step under one lock, so no
/// work starts between them, and no work starts while the reservation is held.
#[derive(Default)]
pub struct Activity {
    state: Mutex<ActivityState>,
}

impl Activity {
    fn state(&self) -> std::sync::MutexGuard<'_, ActivityState> {
        self.state.lock().expect("activity lock")
    }

    /// Starts work of `kind`; refused while the update installs.
    pub fn begin(&self, kind: ActivityKind) -> Result<ActivityGuard<'_>, String> {
        let mut state = self.state();
        if state.installing {
            return Err(INSTALLING_REFUSAL.to_owned());
        }
        state.counts[kind.index()] += 1;
        Ok(ActivityGuard {
            activity: self,
            kind,
        })
    }

    /// The first kind of work still running, if any.
    #[cfg(test)]
    pub fn busy(&self) -> Option<ActivityKind> {
        self.state().busy()
    }

    /// Reserves the install: refused while any work runs or another install holds it.
    pub fn reserve_install(&self) -> Result<InstallReservation<'_>, String> {
        let mut state = self.state();
        if state.installing {
            return Err("The update is already being installed.".to_owned());
        }
        if let Some(kind) = state.busy() {
            return Err(kind.refusal());
        }
        state.installing = true;
        Ok(InstallReservation {
            activity: Some(self),
        })
    }
}

pub struct ActivityGuard<'a> {
    activity: &'a Activity,
    kind: ActivityKind,
}

impl Drop for ActivityGuard<'_> {
    fn drop(&mut self) {
        self.activity.state().counts[self.kind.index()] -= 1;
    }
}

/// The install in progress. Dropped on a failed step, it lets work start again;
/// kept after a successful install, since Studio restarts into the new version.
pub struct InstallReservation<'a> {
    activity: Option<&'a Activity>,
}

impl InstallReservation<'_> {
    fn keep(mut self) {
        self.activity = None;
    }
}

impl Drop for InstallReservation<'_> {
    fn drop(&mut self) {
        if let Some(activity) = self.activity {
            activity.state().installing = false;
        }
    }
}

/// An update downloaded and verified, waiting for the person's go.
pub struct Downloaded<U> {
    pub version: String,
    pub signature: String,
    pub bytes: Vec<u8>,
    pub update: U,
}

/// The one downloaded update Studio holds in memory.
pub struct PendingUpdate<U = tauri_plugin_updater::Update> {
    slot: Mutex<Option<Downloaded<U>>>,
}

impl<U> Default for PendingUpdate<U> {
    fn default() -> Self {
        Self {
            slot: Mutex::new(None),
        }
    }
}

impl<U> PendingUpdate<U> {
    pub fn store(&self, downloaded: Downloaded<U>) {
        *self.slot.lock().expect("pending update lock") = Some(downloaded);
    }

    pub fn clear(&self) {
        *self.slot.lock().expect("pending update lock") = None;
    }

    pub fn version(&self) -> Option<String> {
        self.slot
            .lock()
            .expect("pending update lock")
            .as_ref()
            .map(|d| d.version.clone())
    }

    fn take(&self) -> Option<Downloaded<U>> {
        self.slot.lock().expect("pending update lock").take()
    }

    fn put_back(&self, downloaded: Downloaded<U>) {
        let mut slot = self.slot.lock().expect("pending update lock");
        if slot.is_none() {
            *slot = Some(downloaded);
        }
    }
}

/// Whether the updater of this build may call its feed: a key and at least one
/// endpoint in `plugins.updater`. The Store configuration empties both.
pub fn updater_enabled(updater_config: Option<&serde_json::Value>) -> bool {
    let Some(config) = updater_config else {
        return false;
    };
    let has_key = config
        .get("pubkey")
        .and_then(serde_json::Value::as_str)
        .is_some_and(|key| !key.trim().is_empty());
    let has_endpoint = config
        .get("endpoints")
        .and_then(serde_json::Value::as_array)
        .is_some_and(|endpoints| !endpoints.is_empty());
    has_key && has_endpoint
}

/// The feed override for end-to-end tests. Absent or blank: none. Anything but
/// an https URL is refused, so a test setting can never open plain http.
pub fn endpoint_override(raw: Option<&str>) -> Result<Option<tauri::Url>, String> {
    let Some(raw) = raw.map(str::trim).filter(|raw| !raw.is_empty()) else {
        return Ok(None);
    };
    let url = tauri::Url::parse(raw).map_err(|e| format!("{ENDPOINT_OVERRIDE_ENV}: {e}"))?;
    if url.scheme() != "https" {
        return Err(format!(
            "{ENDPOINT_OVERRIDE_ENV} must be an https URL; it was ignored."
        ));
    }
    Ok(Some(url))
}

/// Checks `bytes` against a minisign signature, both given as Tauri writes them:
/// the base64 of the `.sig` file and the base64 of the public key file.
pub fn verify_update_signature(
    bytes: &[u8],
    signature_b64: &str,
    pubkey_b64: &str,
) -> Result<(), String> {
    let decode = |what: &str, value: &str| -> Result<String, String> {
        let raw = base64::engine::general_purpose::STANDARD
            .decode(value.trim())
            .map_err(|e| format!("The update {what} is not valid base64: {e}"))?;
        String::from_utf8(raw).map_err(|_| format!("The update {what} is not text."))
    };
    let key = minisign_verify::PublicKey::decode(&decode("public key", pubkey_b64)?)
        .map_err(|e| format!("The update public key cannot be read: {e}"))?;
    let signature = minisign_verify::Signature::decode(&decode("signature", signature_b64)?)
        .map_err(|e| format!("The update signature cannot be read: {e}"))?;
    key.verify(bytes, &signature, false)
        .map_err(|e| format!("The update signature does not match: {e}"))
}

/// What the background check says when the automatic path failed with `reason`.
/// A version known from the feed is a newer Studio; otherwise the release page
/// (`release`) decides. Nothing known: the check failed and no banner is shown.
pub fn fallback_outcome(
    reason: String,
    known_version: Option<String>,
    release: Option<&StudioReleaseCheck>,
) -> UpdateCheckOutcome {
    let manual = |version| UpdateCheckOutcome::FallbackManual {
        version,
        download_url: MANUAL_DOWNLOAD_URL.to_owned(),
        reason: reason.clone(),
    };
    if known_version.is_some() {
        return manual(known_version);
    }
    match release {
        Some(release) if release.update_available => manual(release.latest_version.clone()),
        Some(release) if release.error.is_none() => UpdateCheckOutcome::UpToDate,
        _ => UpdateCheckOutcome::CheckFailed { reason },
    }
}

/// The message of a failed install, with the page where Studio is downloaded by hand.
pub fn install_failure(detail: &str) -> String {
    format!(
        "Studio could not install the update ({detail}). Download it from {MANUAL_DOWNLOAD_URL}."
    )
}

/// The steps of an install, apart so the order is proved without a real app.
pub(crate) trait InstallSteps<U> {
    fn activity(&self) -> &Activity;
    fn pubkey(&self) -> Result<String, String>;
    async fn stop_engine(&self) -> Result<(), String>;
    fn install(&self, update: &U, bytes: &[u8]) -> Result<(), String>;
}

/// Installs the downloaded update: refused while Studio is busy (the download is
/// kept), the signature checked again, the engine stopped, then the install. The
/// reservation taken first keeps new work out until the install ends.
pub(crate) async fn install_downloaded<U, S: InstallSteps<U>>(
    pending: &PendingUpdate<U>,
    steps: &S,
) -> Result<String, String> {
    let reservation = steps.activity().reserve_install()?;
    let Some(downloaded) = pending.take() else {
        return Err("No downloaded update is waiting to be installed.".to_owned());
    };
    let pubkey = match steps.pubkey() {
        Ok(key) => key,
        Err(e) => {
            pending.put_back(downloaded);
            return Err(install_failure(&e));
        }
    };
    // A changed byte since the download is refused here: the update is dropped.
    verify_update_signature(&downloaded.bytes, &downloaded.signature, &pubkey)
        .map_err(|e| install_failure(&e))?;
    if let Err(e) = steps.stop_engine().await {
        pending.put_back(downloaded);
        return Err(install_failure(&e));
    }
    steps
        .install(&downloaded.update, &downloaded.bytes)
        .map_err(|e| install_failure(&e))?;
    reservation.keep();
    Ok(downloaded.version)
}

/// `plugins.updater` of the running build's configuration.
fn updater_config(app: &tauri::AppHandle) -> Option<serde_json::Value> {
    app.config().plugins.0.get("updater").cloned()
}

/// The background check of a build whose updater is on: the feed, then the download.
pub async fn check_and_download(app: &tauri::AppHandle) -> UpdateCheckOutcome {
    use tauri::Manager as _;
    use tauri_plugin_updater::UpdaterExt as _;

    if !updater_enabled(updater_config(app).as_ref()) {
        return UpdateCheckOutcome::Disabled;
    }
    let override_url = std::env::var(ENDPOINT_OVERRIDE_ENV).ok();
    // Every request of the check and the download is https: a redirect to plain
    // http is refused by the client itself.
    let mut builder = app
        .updater_builder()
        .configure_client(|client| client.https_only(true));
    match endpoint_override(override_url.as_deref()) {
        Ok(Some(url)) => match builder.endpoints(vec![url]) {
            Ok(with_override) => builder = with_override,
            Err(e) => return fallback(e.to_string(), None).await,
        },
        Ok(None) => {}
        Err(e) => return fallback(e, None).await,
    }
    let updater = match builder.build() {
        Ok(updater) => updater,
        Err(e) => return fallback(e.to_string(), None).await,
    };
    let pending = app.state::<PendingUpdate>();
    let update = match updater.check().await {
        Ok(Some(update)) => update,
        Ok(None) => {
            pending.clear();
            return UpdateCheckOutcome::UpToDate;
        }
        Err(e) => return fallback(e.to_string(), None).await,
    };
    let notes = update.body.clone();
    if pending.version().as_deref() == Some(update.version.as_str()) {
        return UpdateCheckOutcome::ReadyToInstall {
            version: update.version,
            notes,
        };
    }
    // `download` checks the minisign signature against the configured key.
    match update.download(|_, _| {}, || {}).await {
        Ok(bytes) => {
            let version = update.version.clone();
            pending.store(Downloaded {
                version: version.clone(),
                signature: update.signature.clone(),
                bytes,
                update,
            });
            UpdateCheckOutcome::ReadyToInstall { version, notes }
        }
        Err(e) => fallback(e.to_string(), Some(update.version)).await,
    }
}

async fn fallback(reason: String, known_version: Option<String>) -> UpdateCheckOutcome {
    if known_version.is_some() {
        return fallback_outcome(reason, known_version, None);
    }
    let release = crate::engine::catalog::check_studio_release().await;
    fallback_outcome(reason, None, Some(&release))
}

/// The install steps of the running app.
struct AppSteps<'a> {
    app: &'a tauri::AppHandle,
}

impl InstallSteps<tauri_plugin_updater::Update> for AppSteps<'_> {
    fn activity(&self) -> &Activity {
        use tauri::Manager as _;
        self.app.state::<Activity>().inner()
    }

    fn pubkey(&self) -> Result<String, String> {
        updater_config(self.app)
            .as_ref()
            .and_then(|config| config.get("pubkey"))
            .and_then(serde_json::Value::as_str)
            .filter(|key| !key.trim().is_empty())
            .map(str::to_owned)
            .ok_or_else(|| "this build has no update key".to_owned())
    }

    /// The engine Studio started is stopped gracefully, so no process outlives the
    /// old binary. An engine Studio did not start is left alone.
    async fn stop_engine(&self) -> Result<(), String> {
        use tauri::Manager as _;
        let serve = self.app.state::<crate::engine::serve::ServeManager>();
        let inference = self
            .app
            .state::<crate::engine::inference::InferenceManager>();
        if serve.active_owned_model().is_some() {
            inference.cancel();
        }
        let port = crate::storage::load_settings(
            &self
                .app
                .path()
                .app_data_dir()
                .map_err(|e| format!("Studio could not find its data folder: {e}"))?,
        )
        .serve_port;
        serve.stop(port).await;
        if serve.active_owned_model().is_some() {
            return Err("the engine Studio started did not stop".to_owned());
        }
        if let Some(daemon) = self.app.try_state::<crate::engine::daemon::DaemonManager>() {
            if daemon.owns_stoppable_child() {
                inference.cancel();
                daemon
                    .stop()
                    .await
                    .map_err(|e| format!("the engine Studio started did not stop: {e:?}"))?;
            }
        }
        Ok(())
    }

    fn install(&self, update: &tauri_plugin_updater::Update, bytes: &[u8]) -> Result<(), String> {
        update.install(bytes).map_err(|e| e.to_string())
    }
}

/// "Restart & Install": installs the downloaded update, then restarts Studio.
/// On Windows the installer closes Studio itself.
pub async fn install_and_restart(app: &tauri::AppHandle) -> Result<String, String> {
    use tauri::Manager as _;
    let version = install_downloaded(&app.state::<PendingUpdate>(), &AppSteps { app }).await?;
    #[cfg(not(target_os = "windows"))]
    {
        let _ = version;
        app.restart()
    }
    #[cfg(target_os = "windows")]
    Ok(version)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    /// A throwaway key made for these tests: its secret part was deleted once
    /// the signature below was written. It is not the release key.
    const TEST_PUBKEY: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHB1YmxpYyBrZXk6IDg2MkZGMjMxMERGRUYwRDQKUldUVThQNE5NZkl2aHRyeFE3UU1aTjJUa0tBc2FrSmxveWxvZkFjM3dTVVB3YzZhZmxFQTRKUHgK";
    const TEST_PAYLOAD: &[u8] = b"payload-0.1.6";
    const TEST_SIGNATURE_TEXT: &str = "untrusted comment: signature from tauri secret key\nRUTU8P4NMfIvhgOvtcEl9Z3B/v8f7lbwPsHLp26KBeKQv41OEu3RpcFMtimMVBPtug6oMkhCBQwyCesKL3CtQAZiZUE/phpiSws=\ntrusted comment: timestamp:1798668533\tfile:payload.bin\n4t6qsecN2VXPyEoqZcG8viZSFcdABHoFJ9ujVJWlIJgQB2XzseR0iDMqRAxbxfNxBy50JsUGrAhV2IqNvaStBA==\n";

    fn test_signature() -> String {
        base64::engine::general_purpose::STANDARD.encode(TEST_SIGNATURE_TEXT)
    }

    fn conf(raw: &str) -> serde_json::Value {
        serde_json::from_str(raw).expect("config json")
    }

    /// RFC 7396, the way `tauri build --config` lays a file over tauri.conf.json.
    fn merge_patch(target: &mut serde_json::Value, patch: &serde_json::Value) {
        if let serde_json::Value::Object(patch) = patch {
            if !target.is_object() {
                *target = serde_json::Value::Object(Default::default());
            }
            let map = target.as_object_mut().expect("object");
            for (key, value) in patch {
                if value.is_null() {
                    map.remove(key);
                } else {
                    merge_patch(
                        map.entry(key.clone()).or_insert(serde_json::Value::Null),
                        value,
                    );
                }
            }
        } else {
            *target = patch.clone();
        }
    }

    fn release_pubkey() -> String {
        let main = conf(include_str!("../tauri.conf.json"));
        main["plugins"]["updater"]["pubkey"]
            .as_str()
            .expect("pubkey")
            .to_owned()
    }

    #[test]
    fn a_good_signature_is_accepted() {
        verify_update_signature(TEST_PAYLOAD, &test_signature(), TEST_PUBKEY)
            .expect("the throwaway signature matches its payload");
    }

    #[test]
    fn a_changed_byte_is_rejected_cryptographically() {
        let mut tampered = TEST_PAYLOAD.to_vec();
        tampered[0] ^= 1;
        let err = verify_update_signature(&tampered, &test_signature(), TEST_PUBKEY)
            .expect_err("a changed byte must not verify");
        assert!(err.contains("does not match"), "{err}");
    }

    #[test]
    fn a_signature_from_another_key_is_rejected() {
        let err = verify_update_signature(TEST_PAYLOAD, &test_signature(), &release_pubkey())
            .expect_err("the release key did not sign this");
        assert!(!err.is_empty());
        let err = verify_update_signature(TEST_PAYLOAD, "not base64 !", TEST_PUBKEY)
            .expect_err("garbage is no signature");
        assert!(err.contains("base64"), "{err}");
    }

    #[test]
    fn the_release_build_points_at_the_signed_https_feed() {
        let main = conf(include_str!("../tauri.conf.json"));
        assert_eq!(main["bundle"]["createUpdaterArtifacts"], true);
        let updater = &main["plugins"]["updater"];
        assert!(updater_enabled(Some(updater)));
        assert_eq!(
            updater["endpoints"],
            serde_json::json!([
                "https://github.com/NeuroBrix/neurobrix-studio/releases/latest/download/latest.json"
            ])
        );
        assert_eq!(updater["windows"]["installMode"], "passive");
        assert!(updater.get("dangerousInsecureTransportProtocol").is_none());
        assert_ne!(updater["requireSignedVersion"], true);
    }

    #[test]
    fn the_store_build_has_the_updater_off() {
        let mut merged = conf(include_str!("../tauri.conf.json"));
        merge_patch(&mut merged, &conf(include_str!("../tauri.store.conf.json")));
        assert_eq!(merged["bundle"]["createUpdaterArtifacts"], false);
        assert!(!updater_enabled(merged["plugins"].get("updater")));
        assert!(!updater_enabled(None));
    }

    #[test]
    fn the_feed_override_is_https_only() {
        assert_eq!(endpoint_override(None), Ok(None));
        assert_eq!(endpoint_override(Some("  ")), Ok(None));
        let url = endpoint_override(Some("https://127.0.0.1:8443/latest.json"))
            .expect("https")
            .expect("set");
        assert_eq!(url.scheme(), "https");
        assert!(endpoint_override(Some("http://127.0.0.1:8080/latest.json")).is_err());
        assert!(endpoint_override(Some("file:///tmp/latest.json")).is_err());
        assert!(endpoint_override(Some("not a url")).is_err());
    }

    fn release(update_available: bool, error: Option<&str>) -> StudioReleaseCheck {
        StudioReleaseCheck {
            update_available,
            current_version: "0.1.6".into(),
            latest_version: update_available.then(|| "0.1.7".to_owned()),
            download_url: MANUAL_DOWNLOAD_URL.into(),
            error: error.map(str::to_owned),
        }
    }

    #[test]
    fn a_failed_step_falls_back_to_the_web_download() {
        let from_feed = fallback_outcome("network".into(), Some("0.1.7".into()), None);
        assert_eq!(
            from_feed,
            UpdateCheckOutcome::FallbackManual {
                version: Some("0.1.7".into()),
                download_url: "https://neurobrix.org/studio".into(),
                reason: "network".into(),
            }
        );
        let from_page = fallback_outcome("feed down".into(), None, Some(&release(true, None)));
        assert!(matches!(
            from_page,
            UpdateCheckOutcome::FallbackManual { version: Some(ref v), .. } if v == "0.1.7"
        ));
        assert_eq!(
            fallback_outcome("feed down".into(), None, Some(&release(false, None))),
            UpdateCheckOutcome::UpToDate
        );
        assert!(matches!(
            fallback_outcome(
                "feed down".into(),
                None,
                Some(&release(false, Some("offline")))
            ),
            UpdateCheckOutcome::CheckFailed { .. }
        ));
        assert!(install_failure("disk full").contains("https://neurobrix.org/studio"));
    }

    #[test]
    fn the_outcome_reads_as_the_web_view_expects() {
        let ready = serde_json::to_value(UpdateCheckOutcome::ReadyToInstall {
            version: "0.1.7".into(),
            notes: None,
        })
        .expect("json");
        assert_eq!(ready["status"], "ready_to_install");
        assert_eq!(ready["version"], "0.1.7");
        let manual = serde_json::to_value(fallback_outcome("x".into(), Some("0.1.7".into()), None))
            .expect("json");
        assert_eq!(manual["status"], "fallback_manual");
        assert_eq!(manual["download_url"], "https://neurobrix.org/studio");
        assert_eq!(
            serde_json::to_value(UpdateCheckOutcome::UpToDate).expect("json")["status"],
            "up_to_date"
        );
    }

    #[test]
    fn the_guards_count_the_work_in_flight() {
        let activity = Activity::default();
        assert_eq!(activity.busy(), None);
        let generation = activity.begin(ActivityKind::Generation).expect("starts");
        let second = activity.begin(ActivityKind::Generation).expect("starts");
        assert_eq!(activity.busy(), Some(ActivityKind::Generation));
        drop(generation);
        assert_eq!(activity.busy(), Some(ActivityKind::Generation));
        drop(second);
        assert_eq!(activity.busy(), None);
        let _code = activity.begin(ActivityKind::CodeTask).expect("starts");
        assert_eq!(activity.busy(), Some(ActivityKind::CodeTask));
    }

    #[test]
    fn no_work_starts_while_the_install_is_reserved() {
        let activity = Activity::default();
        let reservation = activity.reserve_install().expect("idle");
        for kind in ActivityKind::ALL {
            assert_eq!(
                activity.begin(kind).err().as_deref(),
                Some(INSTALLING_REFUSAL),
                "{kind:?} waits for the install"
            );
        }
        assert!(activity.reserve_install().is_err(), "one install at a time");
        assert_eq!(activity.busy(), None, "a refused start counts nothing");
        drop(reservation);
        let _import = activity.begin(ActivityKind::Import).expect("starts again");
        assert_eq!(
            activity.reserve_install().err(),
            Some(ActivityKind::Import.refusal())
        );
    }

    struct Recorder {
        activity: Activity,
        pubkey: String,
        stop_result: Result<(), String>,
        log: RefCell<Vec<&'static str>>,
        installed: RefCell<Vec<Vec<u8>>>,
    }

    impl Recorder {
        fn new() -> Self {
            Self {
                activity: Activity::default(),
                pubkey: TEST_PUBKEY.into(),
                stop_result: Ok(()),
                log: RefCell::new(Vec::new()),
                installed: RefCell::new(Vec::new()),
            }
        }
    }

    impl InstallSteps<&'static str> for Recorder {
        fn activity(&self) -> &Activity {
            &self.activity
        }
        fn pubkey(&self) -> Result<String, String> {
            Ok(self.pubkey.clone())
        }
        async fn stop_engine(&self) -> Result<(), String> {
            self.log.borrow_mut().push("stop_engine");
            self.stop_result.clone()
        }
        fn install(&self, _update: &&'static str, bytes: &[u8]) -> Result<(), String> {
            self.log.borrow_mut().push("install");
            self.installed.borrow_mut().push(bytes.to_vec());
            Ok(())
        }
    }

    fn pending_with(bytes: &[u8]) -> PendingUpdate<&'static str> {
        let pending = PendingUpdate::default();
        pending.store(Downloaded {
            version: "0.1.7".into(),
            signature: test_signature(),
            bytes: bytes.to_vec(),
            update: "update",
        });
        pending
    }

    #[test]
    fn the_download_waits_and_nothing_installs_until_asked() {
        let pending = pending_with(TEST_PAYLOAD);
        assert_eq!(pending.version().as_deref(), Some("0.1.7"));
        let steps = Recorder::new();
        assert!(
            steps.log.borrow().is_empty(),
            "a download alone installs nothing"
        );
        let version =
            tauri::async_runtime::block_on(install_downloaded(&pending, &steps)).expect("installs");
        assert_eq!(version, "0.1.7");
        assert_eq!(pending.version(), None);
        assert_eq!(
            steps.activity.begin(ActivityKind::Import).err().as_deref(),
            Some(INSTALLING_REFUSAL),
            "after a successful install no work starts before the restart"
        );
    }

    #[test]
    fn the_install_is_refused_while_studio_is_busy() {
        for kind in ActivityKind::ALL {
            let pending = pending_with(TEST_PAYLOAD);
            let steps = Recorder::new();
            let guard = steps.activity.begin(kind).expect("starts");
            let err = tauri::async_runtime::block_on(install_downloaded(&pending, &steps))
                .expect_err("busy");
            assert_eq!(err, kind.refusal());
            assert!(
                steps.log.borrow().is_empty(),
                "{kind:?}: the engine is left alone"
            );
            assert_eq!(
                pending.version().as_deref(),
                Some("0.1.7"),
                "the download is kept"
            );
            drop(guard);
            tauri::async_runtime::block_on(install_downloaded(&pending, &steps))
                .expect("installs once the work ended");
        }
    }

    #[test]
    fn the_engine_is_stopped_before_the_install() {
        let pending = pending_with(TEST_PAYLOAD);
        let steps = Recorder::new();
        tauri::async_runtime::block_on(install_downloaded(&pending, &steps)).expect("installs");
        assert_eq!(*steps.log.borrow(), vec!["stop_engine", "install"]);
        assert_eq!(*steps.installed.borrow(), vec![TEST_PAYLOAD.to_vec()]);

        let pending = pending_with(TEST_PAYLOAD);
        let mut failing = Recorder::new();
        failing.stop_result = Err("the engine did not stop".into());
        let err = tauri::async_runtime::block_on(install_downloaded(&pending, &failing))
            .expect_err("no install over a running engine");
        assert!(err.contains("https://neurobrix.org/studio"), "{err}");
        assert_eq!(*failing.log.borrow(), vec!["stop_engine"]);
        assert_eq!(pending.version().as_deref(), Some("0.1.7"));
        assert!(
            failing.activity.begin(ActivityKind::Import).is_ok(),
            "a failed install releases its reservation"
        );
    }

    #[test]
    fn changed_bytes_are_never_installed() {
        let mut tampered = TEST_PAYLOAD.to_vec();
        tampered[3] ^= 0x20;
        let pending = pending_with(&tampered);
        let steps = Recorder::new();
        let err = tauri::async_runtime::block_on(install_downloaded(&pending, &steps))
            .expect_err("tampered");
        assert!(err.contains("does not match"), "{err}");
        assert!(
            steps.log.borrow().is_empty(),
            "nothing stopped, nothing installed"
        );
        assert_eq!(pending.version(), None, "a bad download is dropped");

        let pending = pending_with(TEST_PAYLOAD);
        let mut other_key = Recorder::new();
        other_key.pubkey = release_pubkey();
        assert!(tauri::async_runtime::block_on(install_downloaded(&pending, &other_key)).is_err());
        assert!(other_key.installed.borrow().is_empty());
    }
}
