//! The output folder: where generated images and speech are saved, in a folder
//! the person can see. By default it is `NeuroBrix Studio` inside the Downloads
//! folder Tauri resolves for the OS; Settings may name another folder.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use tauri::{AppHandle, Manager};

use crate::storage;

/// The subfolder of the Downloads folder used when Settings names no folder.
pub(crate) const DEFAULT_FOLDER_NAME: &str = "NeuroBrix Studio";

/// The highest ` (N)` suffix tried before giving up on a free file name.
const MAX_NAME_ATTEMPTS: u32 = 10_000;

/// The folder to save into: `configured` when it names one, otherwise the
/// default inside `downloads` (the OS Downloads folder, or why it is unknown).
pub(crate) fn resolve_folder(
    configured: &str,
    downloads: Result<PathBuf, String>,
) -> Result<PathBuf, String> {
    let configured = configured.trim();
    if configured.is_empty() {
        return downloads
            .map(|dir| dir.join(DEFAULT_FOLDER_NAME))
            .map_err(|e| format!("Could not resolve the Downloads folder: {e}"));
    }
    let folder = PathBuf::from(configured);
    if !folder.is_absolute() {
        return Err(format!(
            "The output folder must be an absolute path: {configured}"
        ));
    }
    Ok(folder)
}

/// Create `folder` when missing and prove a file can be written in it.
pub(crate) fn ensure_writable(folder: &Path) -> Result<(), String> {
    fs::create_dir_all(folder).map_err(|e| {
        format!(
            "The output folder cannot be created: {}: {e}",
            folder.display()
        )
    })?;
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let probe = folder.join(format!(".neurobrix-studio-write-check-{nanos}"));
    // Only a probe this call created is removed; an existing file is never touched.
    let written = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)
        .and_then(|mut file| {
            let outcome = file.write_all(b"ok");
            drop(file);
            let _ = fs::remove_file(&probe);
            outcome
        });
    written.map_err(|e| {
        format!(
            "The output folder is not writable: {}: {e}",
            folder.display()
        )
    })
}

/// Write `bytes` to a new file `<prefix>_<millis>.<extension>` in `folder`.
pub(crate) fn save_new_file(
    folder: &Path,
    prefix: &str,
    extension: &str,
    bytes: &[u8],
) -> Result<PathBuf, String> {
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis());
    write_unique(folder, &format!("{prefix}_{millis}"), extension, bytes)
}

/// Write `bytes` to `<stem>.<extension>` in `folder`, never over an existing
/// file: a taken name becomes `<stem> (1).<extension>`, `<stem> (2)...`.
/// `create_new` makes the check and the creation one step.
fn write_unique(
    folder: &Path,
    stem: &str,
    extension: &str,
    bytes: &[u8],
) -> Result<PathBuf, String> {
    for attempt in 0..=MAX_NAME_ATTEMPTS {
        let name = if attempt == 0 {
            format!("{stem}.{extension}")
        } else {
            format!("{stem} ({attempt}).{extension}")
        };
        let candidate = folder.join(name);
        let mut file = match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(format!("Could not create {}: {e}", candidate.display())),
        };
        if let Err(e) = file.write_all(bytes) {
            drop(file);
            let _ = fs::remove_file(&candidate);
            return Err(format!("Could not write {}: {e}", candidate.display()));
        }
        return Ok(candidate);
    }
    Err(format!(
        "Could not find a free file name for {stem}.{extension} in {}.",
        folder.display()
    ))
}

fn downloads_dir(app: &AppHandle) -> Result<PathBuf, String> {
    app.path().download_dir().map_err(|e| e.to_string())
}

/// The output folder Settings resolves to, created and proved writable.
pub(crate) fn output_folder(app: &AppHandle) -> Result<PathBuf, String> {
    let data_dir = app
        .path()
        .app_data_dir()
        .map_err(|e| format!("Could not resolve app data dir: {e}"))?;
    let configured = storage::load_settings(&data_dir).output_folder;
    let folder = resolve_folder(&configured, downloads_dir(app))?;
    ensure_writable(&folder)?;
    Ok(folder)
}

/// Settings: resolve `folder` (empty = the default), create it and prove it
/// writable; returns the folder generated media will be saved in.
#[tauri::command]
pub(crate) fn output_folder_check(folder: String, app: AppHandle) -> Result<String, String> {
    let resolved = resolve_folder(&folder, downloads_dir(&app))?;
    ensure_writable(&resolved)?;
    Ok(resolved.display().to_string())
}

#[cfg(test)]
mod tests {
    use super::{
        ensure_writable, resolve_folder, save_new_file, write_unique, DEFAULT_FOLDER_NAME,
    };
    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU32, Ordering};

    static NEXT: AtomicU32 = AtomicU32::new(0);

    /// A fresh scratch folder under the system temp dir, removed on drop.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new() -> Self {
            let root = std::env::temp_dir().join(format!(
                "studio-media-output-{}-{}",
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |d| d.as_nanos()),
                NEXT.fetch_add(1, Ordering::SeqCst)
            ));
            let _ = fs::remove_dir_all(&root);
            fs::create_dir_all(&root).unwrap();
            Self(root)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn default_is_the_studio_folder_inside_each_platform_downloads_folder() {
        // The Downloads folder each OS reports through Tauri's path API.
        let platform_downloads = [
            std::env::temp_dir()
                .join("Users")
                .join("someone")
                .join("Downloads"),
            std::env::temp_dir()
                .join("home")
                .join("someone")
                .join("Téléchargements"),
            std::env::temp_dir()
                .join("C")
                .join("Users")
                .join("someone")
                .join("Downloads"),
        ];
        for downloads in platform_downloads {
            for configured in ["", "  \t"] {
                assert_eq!(
                    resolve_folder(configured, Ok(downloads.clone())).unwrap(),
                    downloads.join(DEFAULT_FOLDER_NAME)
                );
            }
        }
    }

    #[test]
    fn an_unknown_downloads_folder_is_refused_by_name() {
        let error = resolve_folder("", Err("no home".into())).unwrap_err();
        assert_eq!(error, "Could not resolve the Downloads folder: no home");
    }

    #[test]
    fn a_configured_folder_wins_and_must_be_absolute() {
        let chosen = std::env::temp_dir().join("chosen");
        let configured = chosen.display().to_string();
        assert_eq!(
            resolve_folder(&configured, Err("unused".into())).unwrap(),
            chosen
        );

        let error = resolve_folder("relative/folder", Ok(std::env::temp_dir())).unwrap_err();
        assert!(error.contains("must be an absolute path"), "{error}");
    }

    #[test]
    fn a_missing_folder_is_created() {
        let scratch = Scratch::new();
        let folder = scratch.0.join("a").join(DEFAULT_FOLDER_NAME);
        ensure_writable(&folder).unwrap();
        assert!(folder.is_dir());
        assert_eq!(fs::read_dir(&folder).unwrap().count(), 0);
    }

    #[test]
    fn a_folder_that_cannot_be_created_is_refused_by_name() {
        let scratch = Scratch::new();
        let file = scratch.0.join("plain-file");
        fs::write(&file, b"x").unwrap();
        let error = ensure_writable(&file.join("inside")).unwrap_err();
        assert!(
            error.starts_with("The output folder cannot be created: "),
            "{error}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_read_only_folder_is_refused_by_name() {
        use std::os::unix::fs::PermissionsExt;
        let scratch = Scratch::new();
        let folder = scratch.0.join("read-only");
        fs::create_dir_all(&folder).unwrap();
        fs::set_permissions(&folder, fs::Permissions::from_mode(0o555)).unwrap();
        let outcome = ensure_writable(&folder);
        fs::set_permissions(&folder, fs::Permissions::from_mode(0o755)).unwrap();
        let error = outcome.unwrap_err();
        assert!(
            error.starts_with("The output folder is not writable: "),
            "{error}"
        );
    }

    #[test]
    fn saving_writes_the_bytes_under_a_timestamped_name() {
        let scratch = Scratch::new();
        let saved = save_new_file(&scratch.0, "speech", "wav", b"RIFF").unwrap();
        let name = saved.file_name().unwrap().to_string_lossy().into_owned();
        assert!(
            name.starts_with("speech_") && name.ends_with(".wav"),
            "{name}"
        );
        assert_eq!(saved.parent().unwrap(), scratch.0);
        assert_eq!(fs::read(&saved).unwrap(), b"RIFF");
    }

    #[test]
    fn a_taken_name_is_never_overwritten() {
        let scratch = Scratch::new();
        fs::write(scratch.0.join("image_1.png"), b"kept").unwrap();
        fs::write(scratch.0.join("image_1 (1).png"), b"kept too").unwrap();

        let saved = write_unique(&scratch.0, "image_1", "png", b"new").unwrap();

        assert_eq!(saved, scratch.0.join("image_1 (2).png"));
        assert_eq!(fs::read(&saved).unwrap(), b"new");
        assert_eq!(fs::read(scratch.0.join("image_1.png")).unwrap(), b"kept");
        assert_eq!(
            fs::read(scratch.0.join("image_1 (1).png")).unwrap(),
            b"kept too"
        );
    }
}
