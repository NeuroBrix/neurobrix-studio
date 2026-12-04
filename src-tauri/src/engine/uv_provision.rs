//! Python provisioning through uv: when no interpreter of the machine can run
//! the engine, Studio installs one itself, into its own data folder.
//!
//! Contract
//! - [`locate_or_fetch`]: the `uv` program: on PATH, in its usual install
//!   folders, or already fetched by Studio; else fetched from uv's official
//!   release (`latest`) through Studio's OWN HTTP client and unpacked in
//!   process (no curl, tar or unzip of the machine), its SHA-256 checked against
//!   the release's own `.sha256` file, and kept under Studio's data folder.
//!   Refusal by name when it cannot. That check is integrity, not authenticity:
//!   archive and checksum come over HTTPS from the same official release.
//! - [`downloadable_versions`]: the CPython versions uv can install on this
//!   machine (stable releases, standard builds), one per minor version (its
//!   newest patch), newest first. Studio writes no version: the engine's own
//!   setup decides which of them it can use.
//! - [`install`]: installs one version into Studio's data folder (never the
//!   user's: `--no-bin`, its own install folder) and returns its interpreter.
use std::path::{Path, PathBuf};
use std::time::Duration;

use std::io::Read;

use sha2::{Digest, Sha256};

use super::interpreters::{Machine, Platform};
use super::process::{ProcessFailure, ProcessRunner};
use super::{excerpt, non_empty_excerpt};

/// Studio's folders, under its data folder.
pub const UV_DIR: &str = "uv";
pub const PYTHONS_DIR: &str = "python";
const RELEASE_BASE: &str = "https://github.com/astral-sh/uv/releases/latest/download/";
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(600);
const LIST_TIMEOUT: Duration = Duration::from_secs(120);
const PYTHON_INSTALL_TIMEOUT: Duration = Duration::from_secs(1800);

/// uv's release name for this build of Studio (`uv-<target>.tar.gz`, `.zip` on Windows).
pub fn uv_target() -> Option<&'static str> {
    if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        Some("aarch64-apple-darwin")
    } else if cfg!(all(target_os = "macos", target_arch = "x86_64")) {
        Some("x86_64-apple-darwin")
    } else if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        Some("x86_64-unknown-linux-gnu")
    } else if cfg!(all(target_os = "linux", target_arch = "aarch64")) {
        Some("aarch64-unknown-linux-gnu")
    } else if cfg!(all(windows, target_arch = "x86_64")) {
        Some("x86_64-pc-windows-msvc")
    } else if cfg!(all(windows, target_arch = "aarch64")) {
        Some("aarch64-pc-windows-msvc")
    } else {
        None
    }
}

fn archive_name(target: &str) -> String {
    if target.contains("windows") {
        format!("uv-{target}.zip")
    } else {
        format!("uv-{target}.tar.gz")
    }
}

fn uv_program_name(platform: Platform) -> &'static str {
    if platform == Platform::Windows {
        "uv.exe"
    } else {
        "uv"
    }
}

/// The uv program: found, or fetched (see the module contract).
pub fn locate_or_fetch(
    platform: Platform,
    machine: &dyn Machine,
    download: &dyn Download,
    find_tool: &dyn Fn(&str) -> Option<PathBuf>,
    data_dir: &Path,
) -> Result<PathBuf, String> {
    if let Some(found) = locate(platform, machine, find_tool, data_dir) {
        return Ok(found);
    }
    let target = uv_target().ok_or("uv publishes no build for this machine.")?;
    fetch(platform, download, data_dir, target)
}

/// The uv program already on this machine (see the module contract), never fetched: `None` when
/// there is none.
pub fn installed_uv(
    platform: Platform,
    machine: &dyn Machine,
    find_tool: &dyn Fn(&str) -> Option<PathBuf>,
    data_dir: &Path,
) -> Option<PathBuf> {
    locate(platform, machine, find_tool, data_dir)
}

/// Fetches one URL's bytes.
pub trait Download: Send + Sync {
    fn get(&self, url: &str) -> Result<Vec<u8>, String>;
}

/// Studio's own HTTP client (reqwest, rustls): redirects followed, a status
/// other than success refused by name. It runs on a thread of its own, so it
/// can be called from any context, inside the app's runtime or not.
pub struct HttpDownload;

impl Download for HttpDownload {
    fn get(&self, url: &str) -> Result<Vec<u8>, String> {
        let url = url.to_string();
        std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|e| format!("Studio could not start its HTTP client: {e}"))?;
            runtime.block_on(async {
                let client = reqwest::Client::builder()
                    .timeout(DOWNLOAD_TIMEOUT)
                    .user_agent(concat!("neurobrix-studio/", env!("CARGO_PKG_VERSION")))
                    .build()
                    .map_err(|e| format!("Studio could not start its HTTP client: {e}"))?;
                let response = client
                    .get(&url)
                    .send()
                    .await
                    .map_err(|e| format!("Studio could not download {url}: {e}"))?;
                if !response.status().is_success() {
                    return Err(format!(
                        "Studio could not download {url}: HTTP {}",
                        response.status()
                    ));
                }
                response
                    .bytes()
                    .await
                    .map(|b| b.to_vec())
                    .map_err(|e| format!("Studio could not download {url}: {e}"))
            })
        })
        .join()
        .map_err(|_| "Studio's download stopped unexpectedly.".to_string())?
    }
}

fn locate(
    platform: Platform,
    machine: &dyn Machine,
    find_tool: &dyn Fn(&str) -> Option<PathBuf>,
    data_dir: &Path,
) -> Option<PathBuf> {
    if let Some(on_path) = find_tool("uv") {
        return Some(on_path);
    }
    let name = uv_program_name(platform);
    let home = machine
        .var(if platform == Platform::Windows {
            "USERPROFILE"
        } else {
            "HOME"
        })
        .map(PathBuf::from);
    let mut places: Vec<PathBuf> = Vec::new();
    if let Some(h) = &home {
        places.push(platform.join(h, &[".local", "bin", name]));
        places.push(platform.join(h, &[".cargo", "bin", name]));
    }
    if platform == Platform::MacOs {
        places.push(PathBuf::from("/opt/homebrew/bin/uv"));
    }
    if platform != Platform::Windows {
        places.push(PathBuf::from("/usr/local/bin/uv"));
    }
    places.push(platform.join(data_dir, &[UV_DIR, name]));
    places.into_iter().find(|p| machine.is_file(p))
}

fn fetch(
    platform: Platform,
    download: &dyn Download,
    data_dir: &Path,
    target: &str,
) -> Result<PathBuf, String> {
    let archive_file = archive_name(target);
    let archive = download.get(&format!("{RELEASE_BASE}{archive_file}"))?;
    let checksum = download.get(&format!("{RELEASE_BASE}{archive_file}.sha256"))?;
    verify_sha256(&archive, &String::from_utf8_lossy(&checksum))?;
    let name = uv_program_name(platform);
    let program_bytes = program_from_archive(&archive_file, &archive, name)?;
    let dir = data_dir.join(UV_DIR);
    std::fs::create_dir_all(&dir)
        .map_err(|e| format!("Studio could not create {}: {e}", dir.display()))?;
    let program = dir.join(name);
    let partial = dir.join(format!("{name}.part"));
    std::fs::write(&partial, &program_bytes)
        .map_err(|e| format!("Studio could not keep uv: {e}"))?;
    make_executable(&partial)?;
    std::fs::rename(&partial, &program).map_err(|e| format!("Studio could not keep uv: {e}"))?;
    Ok(program)
}

/// The bytes of the file named `name` inside uv's release archive
/// (`.tar.gz`, or `.zip` on Windows), read in process.
fn program_from_archive(archive_file: &str, bytes: &[u8], name: &str) -> Result<Vec<u8>, String> {
    let unreadable = |e: std::io::Error| format!("Studio could not read uv's archive: {e}");
    let is_it = |path: &Path| path.file_name().is_some_and(|n| n == name);
    if archive_file.ends_with(".zip") {
        let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes))
            .map_err(|e| format!("Studio could not read uv's archive: {e}"))?;
        for i in 0..zip.len() {
            let mut entry = zip
                .by_index(i)
                .map_err(|e| format!("Studio could not read uv's archive: {e}"))?;
            let hit = entry
                .enclosed_name()
                .is_some_and(|p| entry.is_file() && is_it(&p));
            if hit {
                let mut out = Vec::new();
                entry.read_to_end(&mut out).map_err(unreadable)?;
                return Ok(out);
            }
        }
    } else {
        let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(bytes));
        for entry in tar.entries().map_err(unreadable)? {
            let mut entry = entry.map_err(unreadable)?;
            let hit = entry.header().entry_type().is_file()
                && entry.path().map(|p| is_it(&p)).unwrap_or(false);
            if hit {
                let mut out = Vec::new();
                entry.read_to_end(&mut out).map_err(unreadable)?;
                return Ok(out);
            }
        }
    }
    Err(format!("uv's archive holds no {name}."))
}

#[cfg(unix)]
fn make_executable(path: &Path) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))
        .map_err(|e| format!("Studio could not make uv runnable: {e}"))
}

#[cfg(not(unix))]
fn make_executable(_path: &Path) -> Result<(), String> {
    Ok(())
}

/// Check `bytes` against a `.sha256` file's text (`<hex>  <name>` or `<hex>`).
pub fn verify_sha256(bytes: &[u8], checksum_text: &str) -> Result<(), String> {
    let expected = checksum_text
        .split_whitespace()
        .next()
        .map(str::to_ascii_lowercase)
        .filter(|h| h.len() == 64 && h.chars().all(|c| c.is_ascii_hexdigit()))
        .ok_or("uv's checksum file holds no SHA-256.")?;
    let actual: String = Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    if actual == expected {
        Ok(())
    } else {
        Err(format!("uv's archive does not match its published SHA-256 (expected {expected}, got {actual})."))
    }
}

/// uv's settings for Studio's own Python folder.
pub(crate) fn uv_env(data_dir: &Path) -> Vec<(String, String)> {
    vec![(
        "UV_PYTHON_INSTALL_DIR".into(),
        data_dir.join(PYTHONS_DIR).to_string_lossy().into_owned(),
    )]
}

/// The versions uv can install (see the module contract).
pub fn downloadable_versions(
    runner: &dyn ProcessRunner,
    uv: &Path,
    data_dir: &Path,
) -> Result<Vec<String>, String> {
    let out = runner
        .run(
            uv,
            &[
                "python",
                "list",
                "--only-downloads",
                "--output-format",
                "json",
            ],
            &uv_env(data_dir),
            LIST_TIMEOUT,
        )
        .map_err(|f| failure_text("uv could not list the Python versions it can install.", f))?;
    if out.exit_code != Some(0) {
        return Err(format!(
            "uv could not list the Python versions it can install.{}",
            non_empty_excerpt(&out.stderr)
                .map(|e| format!(" {e}"))
                .unwrap_or_default()
        ));
    }
    parse_downloads(&out.stdout)
}

/// One entry of `uv python list --output-format json` that Studio can use.
fn parse_downloads(json: &str) -> Result<Vec<String>, String> {
    let entries: Vec<serde_json::Value> = serde_json::from_str(json)
        .map_err(|e| format!("uv's list of Python versions is not readable: {e}"))?;
    let mut best: Vec<((u32, u32, u32), String)> = Vec::new();
    for entry in &entries {
        let text = |key: &str| entry.get(key).and_then(|v| v.as_str()).unwrap_or("");
        if text("implementation") != "cpython" || text("variant") != "default" {
            continue;
        }
        let version = text("version");
        let Some(parts) = stable_version(version) else {
            continue;
        };
        match best
            .iter_mut()
            .find(|(have, _)| (have.0, have.1) == (parts.0, parts.1))
        {
            Some(slot) if slot.0 < parts => *slot = (parts, version.to_string()),
            Some(_) => {}
            None => best.push((parts, version.to_string())),
        }
    }
    best.sort_by_key(|entry| std::cmp::Reverse(entry.0));
    Ok(best.into_iter().map(|(_, v)| v).collect())
}

/// `major.minor.patch` of a stable release; `None` for a pre-release (`3.16.0a2`).
fn stable_version(text: &str) -> Option<(u32, u32, u32)> {
    let mut parts = text.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    let patch = parts.next()?.parse().ok()?;
    parts.next().is_none().then_some((major, minor, patch))
}

/// Install `version` into Studio's Python folder and return its interpreter.
pub fn install(
    runner: &dyn ProcessRunner,
    uv: &Path,
    data_dir: &Path,
    version: &str,
) -> Result<PathBuf, String> {
    let env = uv_env(data_dir);
    let install = runner.run(
        uv,
        &["python", "install", "--no-bin", version],
        &env,
        PYTHON_INSTALL_TIMEOUT,
    );
    match install {
        Ok(out) if out.exit_code == Some(0) => {}
        Ok(out) => {
            return Err(format!(
                "uv could not install Python {version}.{}",
                non_empty_excerpt(&out.stderr)
                    .map(|e| format!(" {e}"))
                    .unwrap_or_default()
            ))
        }
        Err(f) => {
            return Err(failure_text(
                &format!("uv could not install Python {version}."),
                f,
            ))
        }
    }
    let found = runner
        .run(
            uv,
            &[
                "python",
                "find",
                "--managed-python",
                "--no-project",
                version,
            ],
            &env,
            LIST_TIMEOUT,
        )
        .map_err(|f| {
            failure_text(
                &format!("uv installed Python {version} but could not say where."),
                f,
            )
        })?;
    let path = found.stdout.trim();
    if found.exit_code != Some(0) || path.is_empty() {
        return Err(format!(
            "uv installed Python {version} but could not say where."
        ));
    }
    Ok(PathBuf::from(path))
}

fn failure_text(message: &str, failure: ProcessFailure) -> String {
    match failure {
        ProcessFailure::Spawn(err) => format!("{message} {}", excerpt(&err)),
        ProcessFailure::Timeout { .. } => format!("{message} It did not finish in time."),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::engine::interpreters::tests::FakeMachine;
    use std::collections::BTreeMap;
    use std::io::Write;
    use std::sync::Mutex;

    /// No network: every fetch refused (tests that must never download).
    pub struct NoDownload;

    impl Download for NoDownload {
        fn get(&self, url: &str) -> Result<Vec<u8>, String> {
            Err(format!("no network in tests ({url})"))
        }
    }

    /// Answers each URL from memory; records every fetch.
    #[derive(Default)]
    pub struct MemDownload {
        pub files: BTreeMap<String, Vec<u8>>,
        pub fetched: Mutex<Vec<String>>,
    }

    impl Download for MemDownload {
        fn get(&self, url: &str) -> Result<Vec<u8>, String> {
            self.fetched.lock().unwrap().push(url.to_string());
            self.files
                .get(url)
                .cloned()
                .ok_or_else(|| format!("Studio could not download {url}: HTTP 404 Not Found"))
        }
    }

    fn sha_line(bytes: &[u8], name: &str) -> Vec<u8> {
        let hex: String = Sha256::digest(bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        format!("{hex}  {name}\n").into_bytes()
    }

    fn tar_gz(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut builder = tar::Builder::new(flate2::write::GzEncoder::new(
            Vec::new(),
            flate2::Compression::default(),
        ));
        for (path, data) in entries {
            let mut header = tar::Header::new_gnu();
            header.set_size(data.len() as u64);
            header.set_mode(0o755);
            header.set_cksum();
            builder.append_data(&mut header, path, *data).unwrap();
        }
        builder.into_inner().unwrap().finish().unwrap()
    }

    fn zip_of(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        for (path, data) in entries {
            writer
                .start_file(*path, zip::write::SimpleFileOptions::default())
                .unwrap();
            writer.write_all(data).unwrap();
        }
        writer.finish().unwrap().into_inner()
    }

    #[test]
    fn uv_is_read_out_of_both_release_archive_kinds_in_process() {
        let tgz = tar_gz(&[
            ("uv-aarch64-apple-darwin/uvx", b"uvx"),
            ("uv-aarch64-apple-darwin/uv", b"the uv program"),
        ]);
        assert_eq!(
            program_from_archive("uv-aarch64-apple-darwin.tar.gz", &tgz, "uv").unwrap(),
            b"the uv program"
        );
        let zip = zip_of(&[("uvx.exe", b"uvx"), ("uv.exe", b"the uv program")]);
        assert_eq!(
            program_from_archive("uv-x86_64-pc-windows-msvc.zip", &zip, "uv.exe").unwrap(),
            b"the uv program"
        );
        assert!(program_from_archive("uv-x.tar.gz", &tgz, "uv.exe")
            .unwrap_err()
            .contains("holds no uv.exe"));
    }

    #[test]
    fn uv_is_fetched_by_studio_itself_checked_and_kept() {
        let Some(target) = uv_target() else { return };
        let name = archive_name(target);
        let program = uv_program_name(Platform::current());
        let archive = if name.ends_with(".zip") {
            zip_of(&[(program, b"uv bytes")])
        } else {
            tar_gz(&[(&format!("uv-{target}/{program}"), b"uv bytes")])
        };
        let download = MemDownload {
            files: BTreeMap::from([
                (format!("{RELEASE_BASE}{name}"), archive.clone()),
                (
                    format!("{RELEASE_BASE}{name}.sha256"),
                    sha_line(&archive, &name),
                ),
            ]),
            ..Default::default()
        };
        let data = std::env::temp_dir().join(format!("nbx-uv-fetch-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&data);
        let got = locate_or_fetch(
            Platform::current(),
            &FakeMachine::default(),
            &download,
            &|_| None,
            &data,
        );
        let kept = got.as_ref().ok().map(|p| std::fs::read(p).unwrap());
        let _ = std::fs::remove_dir_all(&data);
        assert_eq!(kept.as_deref(), Some(&b"uv bytes"[..]), "{got:?}");
        assert_eq!(download.fetched.lock().unwrap().len(), 2);
    }

    #[test]
    fn a_fetched_archive_that_does_not_match_its_checksum_is_refused() {
        let Some(target) = uv_target() else { return };
        let name = archive_name(target);
        let download = MemDownload {
            files: BTreeMap::from([
                (format!("{RELEASE_BASE}{name}"), b"tampered".to_vec()),
                (
                    format!("{RELEASE_BASE}{name}.sha256"),
                    sha_line(b"original", &name),
                ),
            ]),
            ..Default::default()
        };
        let data = std::env::temp_dir().join(format!("nbx-uv-bad-{}", std::process::id()));
        let got = locate_or_fetch(
            Platform::current(),
            &FakeMachine::default(),
            &download,
            &|_| None,
            &data,
        );
        let kept = data.join(UV_DIR).exists();
        let _ = std::fs::remove_dir_all(&data);
        assert!(got.unwrap_err().contains("does not match"));
        assert!(!kept, "nothing is kept from a refused archive");
    }

    const LIST: &str = r#"[
      {"version": "3.16.0a2", "implementation": "cpython", "variant": "default"},
      {"version": "3.15.2", "implementation": "cpython", "variant": "default"},
      {"version": "3.15.2", "implementation": "cpython", "variant": "freethreaded"},
      {"version": "3.15.1", "implementation": "cpython", "variant": "default"},
      {"version": "3.14.3", "implementation": "cpython", "variant": "default"},
      {"version": "3.13.11", "implementation": "cpython", "variant": "default"},
      {"version": "3.11.9", "implementation": "pypy", "variant": "default"},
      {"version": "3.10.19", "implementation": "cpython", "variant": "default"}
    ]"#;

    #[test]
    fn downloads_are_stable_cpython_one_per_minor_newest_first() {
        assert_eq!(
            parse_downloads(LIST).unwrap(),
            vec!["3.15.2", "3.14.3", "3.13.11", "3.10.19"]
        );
    }

    #[test]
    fn an_unreadable_list_is_named() {
        assert!(parse_downloads("not json")
            .unwrap_err()
            .contains("not readable"));
    }

    #[test]
    fn checksum_file_is_checked() {
        let bytes = b"uv";
        let good: String = Sha256::digest(bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        assert!(verify_sha256(bytes, &format!("{good}  uv-aarch64-apple-darwin.tar.gz\n")).is_ok());
        assert!(verify_sha256(bytes, &good.to_uppercase()).is_ok());
        let bad = "0".repeat(64);
        assert!(verify_sha256(bytes, &bad)
            .unwrap_err()
            .contains("does not match"));
        assert!(verify_sha256(bytes, "garbage")
            .unwrap_err()
            .contains("no SHA-256"));
    }

    #[test]
    fn archive_names_follow_uv_releases() {
        assert_eq!(
            archive_name("aarch64-apple-darwin"),
            "uv-aarch64-apple-darwin.tar.gz"
        );
        assert_eq!(
            archive_name("x86_64-pc-windows-msvc"),
            "uv-x86_64-pc-windows-msvc.zip"
        );
    }

    #[test]
    fn uv_already_on_the_machine_is_used_before_any_fetch() {
        let machine = FakeMachine::with_files(&["/home/u/.local/bin/uv"]).var("HOME", "/home/u");
        let download = MemDownload::default();
        let got = locate_or_fetch(
            Platform::Linux,
            &machine,
            &download,
            &|_| None,
            Path::new("/data"),
        )
        .unwrap();
        assert_eq!(got, PathBuf::from("/home/u/.local/bin/uv"));
        assert!(
            download.fetched.lock().unwrap().is_empty(),
            "nothing is downloaded"
        );
        let on_path = locate_or_fetch(
            Platform::Linux,
            &machine,
            &download,
            &|n| (n == "uv").then(|| PathBuf::from("/bin/uv")),
            Path::new("/data"),
        )
        .unwrap();
        assert_eq!(on_path, PathBuf::from("/bin/uv"));
    }

    #[test]
    fn studio_fetched_uv_is_reused() {
        let machine =
            FakeMachine::with_files(&["D:/data/uv/uv.exe"]).var("USERPROFILE", "C:/Users/u");
        let got = locate(Platform::Windows, &machine, &|_| None, Path::new("D:/data"));
        assert!(got.is_some_and(|p| p.to_string_lossy().ends_with("uv\\uv.exe")));
    }

    #[test]
    fn install_uses_studios_folder_and_no_user_links() {
        let runner = crate::engine::interpreters::tests::FakeRunner::default().answer(
            "/uv",
            0,
            "/data/python/cpython-3.13.11/bin/python3.13\n",
        );
        let got = install(&runner, Path::new("/uv"), Path::new("/data"), "3.13.11").unwrap();
        assert_eq!(
            got,
            PathBuf::from("/data/python/cpython-3.13.11/bin/python3.13")
        );
        let calls = runner.calls.lock().unwrap();
        assert_eq!(calls[0].1, vec!["python", "install", "--no-bin", "3.13.11"]);
        assert_eq!(calls[1].1[..3], ["python", "find", "--managed-python"]);
    }
}
