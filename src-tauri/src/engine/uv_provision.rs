//! Python provisioning through uv: when no interpreter of the machine can run
//! the engine, Studio installs one itself, into its own data folder.
//!
//! Contract
//! - [`locate_or_fetch`]: the `uv` program: on PATH, in its usual install
//!   folders, or already fetched by Studio; else fetched from uv's official
//!   release (`latest`), its SHA-256 checked against the release's own `.sha256`
//!   file, and kept under Studio's data folder. Refusal by name when it cannot.
//! - [`downloadable_versions`]: the CPython versions uv can install on this
//!   machine (stable releases, standard builds), one per minor version (its
//!   newest patch), newest first. Studio writes no version: the engine's own
//!   setup decides which of them it can use.
//! - [`install`]: installs one version into Studio's data folder (never the
//!   user's: `--no-bin`, its own install folder) and returns its interpreter.
use std::path::{Path, PathBuf};
use std::time::Duration;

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
    runner: &dyn ProcessRunner,
    find_tool: &dyn Fn(&str) -> Option<PathBuf>,
    data_dir: &Path,
) -> Result<PathBuf, String> {
    if let Some(found) = locate(platform, machine, find_tool, data_dir) {
        return Ok(found);
    }
    let target = uv_target().ok_or("uv publishes no build for this machine.")?;
    fetch(platform, runner, find_tool, data_dir, target)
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
        places.push(h.join(".local").join("bin").join(name));
        places.push(h.join(".cargo").join("bin").join(name));
    }
    if platform == Platform::MacOs {
        places.push(PathBuf::from("/opt/homebrew/bin/uv"));
    }
    if platform != Platform::Windows {
        places.push(PathBuf::from("/usr/local/bin/uv"));
    }
    places.push(data_dir.join(UV_DIR).join(name));
    places.into_iter().find(|p| machine.is_file(p))
}

fn fetch(
    platform: Platform,
    runner: &dyn ProcessRunner,
    find_tool: &dyn Fn(&str) -> Option<PathBuf>,
    data_dir: &Path,
    target: &str,
) -> Result<PathBuf, String> {
    let curl =
        find_tool("curl").ok_or("curl is not on this machine, so Studio cannot fetch uv.")?;
    let tar = find_tool("tar").ok_or("tar is not on this machine, so Studio cannot unpack uv.")?;
    let dir = data_dir.join(UV_DIR);
    let unpack = dir.join("unpack");
    let _ = std::fs::remove_dir_all(&unpack);
    std::fs::create_dir_all(&unpack)
        .map_err(|e| format!("Studio could not create {}: {e}", unpack.display()))?;
    let archive_file = archive_name(target);
    let archive = dir.join(&archive_file);
    let checksum = dir.join(format!("{archive_file}.sha256"));
    for (url, file) in [
        (format!("{RELEASE_BASE}{archive_file}"), &archive),
        (format!("{RELEASE_BASE}{archive_file}.sha256"), &checksum),
    ] {
        let file_arg = file.to_string_lossy().into_owned();
        run_ok(
            runner,
            &curl,
            &["-fsSL", "--retry", "2", "-o", &file_arg, &url],
            DOWNLOAD_TIMEOUT,
            &format!("Studio could not download {url}."),
        )?;
    }
    let expected = std::fs::read_to_string(&checksum)
        .map_err(|e| format!("Studio could not read uv's checksum: {e}"))?;
    let bytes =
        std::fs::read(&archive).map_err(|e| format!("Studio could not read uv's archive: {e}"))?;
    verify_sha256(&bytes, &expected)?;
    let archive_arg = archive.to_string_lossy().into_owned();
    let unpack_arg = unpack.to_string_lossy().into_owned();
    let flags = if archive_file.ends_with(".zip") {
        "-xf"
    } else {
        "-xzf"
    };
    run_ok(
        runner,
        &tar,
        &[flags, &archive_arg, "-C", &unpack_arg],
        DOWNLOAD_TIMEOUT,
        "Studio could not unpack uv.",
    )?;
    let name = uv_program_name(platform);
    let found = find_file(&unpack, name).ok_or_else(|| format!("uv's archive holds no {name}."))?;
    let program = dir.join(name);
    std::fs::rename(&found, &program).map_err(|e| format!("Studio could not keep uv: {e}"))?;
    let _ = std::fs::remove_dir_all(&unpack);
    let _ = std::fs::remove_file(&archive);
    let _ = std::fs::remove_file(&checksum);
    Ok(program)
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

fn find_file(dir: &Path, name: &str) -> Option<PathBuf> {
    for entry in std::fs::read_dir(dir).ok()?.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if let Some(hit) = find_file(&path, name) {
                return Some(hit);
            }
        } else if path.file_name().is_some_and(|n| n == name) {
            return Some(path);
        }
    }
    None
}

/// uv's settings for Studio's own Python folder.
fn uv_env(data_dir: &Path) -> Vec<(String, String)> {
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

fn run_ok(
    runner: &dyn ProcessRunner,
    program: &Path,
    args: &[&str],
    timeout: Duration,
    failure: &str,
) -> Result<(), String> {
    match runner.run(program, args, &[], timeout) {
        Ok(out) if out.exit_code == Some(0) => Ok(()),
        Ok(out) => Err(format!(
            "{failure}{}",
            non_empty_excerpt(&out.stderr)
                .map(|e| format!(" {e}"))
                .unwrap_or_default()
        )),
        Err(f) => Err(failure_text(failure, f)),
    }
}

fn failure_text(message: &str, failure: ProcessFailure) -> String {
    match failure {
        ProcessFailure::Spawn(err) => format!("{message} {}", excerpt(&err)),
        ProcessFailure::Timeout { .. } => format!("{message} It did not finish in time."),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::interpreters::tests::{FakeMachine, FakeRunner};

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
        let runner = FakeRunner::default();
        let got = locate_or_fetch(
            Platform::Linux,
            &machine,
            &runner,
            &|_| None,
            Path::new("/data"),
        )
        .unwrap();
        assert_eq!(got, PathBuf::from("/home/u/.local/bin/uv"));
        assert!(
            runner.calls.lock().unwrap().is_empty(),
            "nothing is downloaded"
        );
        let on_path = locate_or_fetch(
            Platform::Linux,
            &machine,
            &runner,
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
        assert!(got.is_some_and(|p| p.ends_with("uv.exe")));
    }

    #[test]
    fn install_uses_studios_folder_and_no_user_links() {
        let runner =
            FakeRunner::default().answer("/uv", 0, "/data/python/cpython-3.13.11/bin/python3.13\n");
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
