//! Local disk cache inspector & selective purge for quantized model weights.
//!
//! Inspects the engine's documented `quant_cache_layout.py` files directly:
//! - Original weight shards under `cache/<entry>/components/<comp>/*.{safetensors,bin,pt}`
//! - Dropped-shard markers at `cache/<entry>/components/<comp>/.shards_dropped.json`
//! - Quantized NBXQ1 caches under `cache/quant/<fingerprint>/` (`component_index.json` or
//!   `manifest.json` + `.nbxq1` payloads)
//!
//! Never guesses unverified directory layouts and never falls back to `~/.neurobrix/cache` or
//! `NEUROBRIX_HOME/cache` for inspection or deletion.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use super::catalog::parse_local_entries;
use super::discovery::EXECUTABLE_NAME;
use super::info::parse_info;
use super::process::{locate_executable, ProcessRunner, SystemProcessRunner};

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum QuantCacheState {
    Unknown,
    NotInstalled,
    Ready,
    OriginalsDropped,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ModelQuantCacheStatus {
    pub model_slug: String,
    pub cache_status: QuantCacheState,
    pub has_original_weights: bool,
    pub original_bytes: u64,
    pub cached_quant_modes: Vec<String>,
    pub variant_bytes: BTreeMap<String, u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PurgeQuantCacheResult {
    pub freed_bytes: u64,
    pub status: ModelQuantCacheStatus,
}

const SHARD_EXTENSIONS: &[&str] = &["safetensors", "bin", "pt"];

fn push_unique(out: &mut Vec<String>, seen: &mut HashSet<String>, value: String) {
    if !value.is_empty() && seen.insert(value.clone()) {
        out.push(value);
    }
}

/// Candidate directory names under `cache/` for a given model slug.
pub fn candidate_entries(model_slug: &str, mapped_entry: Option<&str>) -> Vec<String> {
    let trimmed = model_slug.trim();
    let mut out = Vec::new();
    let mut seen = HashSet::new();

    if let Some(entry) = mapped_entry.map(str::trim).filter(|s| !s.is_empty()) {
        push_unique(&mut out, &mut seen, entry.to_owned());
    }
    if !trimmed.is_empty() {
        push_unique(&mut out, &mut seen, trimmed.replace('/', "--"));
        push_unique(&mut out, &mut seen, trimmed.replace('/', "_"));
        if !trimmed.contains('/') {
            push_unique(&mut out, &mut seen, trimmed.to_owned());
        }
    }
    out
}

fn validate_safe_segment(segment: &str, label: &str) -> Result<(), String> {
    let trimmed = segment.trim();
    if trimmed.is_empty()
        || trimmed == "."
        || trimmed == ".."
        || trimmed.contains('/')
        || trimmed.contains('\\')
    {
        return Err(format!("Invalid {label} '{segment}'."));
    }
    Ok(())
}

/// Resolve the engine's `cache` directory authoritatively from `neurobrix info --json`.
/// Never falls back to `NEUROBRIX_HOME/cache` or `~/.neurobrix/cache`.
pub fn resolve_cache_dir(configured_engine: Option<&Path>) -> Option<PathBuf> {
    let executable = locate_executable(EXECUTABLE_NAME, configured_engine)?;
    let runner = SystemProcessRunner;
    let outcome = runner
        .run(
            &executable,
            &["info", "--json"],
            &[],
            Duration::from_secs(10),
        )
        .ok()?;
    if outcome.exit_code != Some(0) {
        return None;
    }
    let record = parse_info(&outcome.stdout).ok()?;
    record.cache
}

fn resolve_mapped_entry(
    configured_engine: Option<&Path>,
    model_slug: &str,
) -> Result<Option<String>, String> {
    let Some(executable) = locate_executable(EXECUTABLE_NAME, configured_engine) else {
        return Ok(None);
    };
    let runner = SystemProcessRunner;
    let Ok(outcome) = runner.run(
        &executable,
        &["list", "--json"],
        &[],
        Duration::from_secs(10),
    ) else {
        return Ok(None);
    };
    if outcome.exit_code != Some(0) {
        return Ok(None);
    }
    let entries = parse_local_entries(&outcome.stdout);
    let Some(mapped) = entries.get(model_slug).cloned() else {
        return Ok(None);
    };
    validate_safe_segment(&mapped, "model entry")?;
    Ok(Some(mapped))
}

fn dir_or_file_bytes(path: &Path) -> u64 {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return 0;
    };
    if meta.is_file() {
        return meta.len();
    }
    if !meta.is_dir() {
        return 0;
    }
    let Ok(read_dir) = fs::read_dir(path) else {
        return 0;
    };
    let mut total = 0u64;
    for entry in read_dir.flatten() {
        total = total.saturating_add(dir_or_file_bytes(&entry.path()));
    }
    total
}

fn has_valid_dropped_marker(comp_dir: &Path) -> bool {
    let marker = comp_dir.join(".shards_dropped.json");
    if !marker.is_file() {
        return false;
    }
    let Ok(text) = fs::read_to_string(&marker) else {
        return false;
    };
    let Ok(val) = serde_json::from_str::<serde_json::Value>(&text) else {
        return false;
    };
    val.get("mode")
        .and_then(serde_json::Value::as_str)
        .is_some_and(|m| !m.trim().is_empty())
}

fn scan_model_components(model_dir: &Path) -> Result<(bool, u64, bool), String> {
    let comp_root = model_dir.join("components");
    let read_dir = match fs::read_dir(&comp_root) {
        Ok(rd) => rd,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok((false, 0, false)),
        Err(e) => return Err(format!("Failed to read '{}': {e}", comp_root.display())),
    };
    let mut has_orig = false;
    let mut orig_bytes = 0u64;
    let mut has_dropped = false;

    for comp_entry in read_dir {
        let comp_entry = comp_entry
            .map_err(|e| format!("Failed to read entry in '{}': {e}", comp_root.display()))?;
        let comp_path = comp_entry.path();
        if !comp_path.is_dir() {
            continue;
        }
        if has_valid_dropped_marker(&comp_path) {
            has_dropped = true;
        }
        let files = match fs::read_dir(&comp_path) {
            Ok(rd) => rd,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(format!("Failed to read '{}': {e}", comp_path.display())),
        };
        for f in files {
            let f =
                f.map_err(|e| format!("Failed to read entry in '{}': {e}", comp_path.display()))?;
            let fpath = f.path();
            let is_shard = fpath.is_file()
                && fpath
                    .extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|ext| {
                        SHARD_EXTENSIONS
                            .iter()
                            .any(|allowed| ext.eq_ignore_ascii_case(allowed))
                    });
            if is_shard {
                has_orig = true;
                let meta = f
                    .metadata()
                    .map_err(|e| format!("Failed to stat '{}': {e}", fpath.display()))?;
                orig_bytes = orig_bytes.saturating_add(meta.len());
            }
        }
    }

    Ok((has_orig, orig_bytes, has_dropped))
}

fn normalize_model_token(raw: &str) -> String {
    raw.trim().replace('/', "--")
}

/// Inspect a `cache/quant/<fingerprint>/` directory and return its quant `mode` if and only if
/// its documented metadata (`component_index.json` or `manifest.json`) matches `model_slug` / `entries`.
fn match_quant_fingerprint_dir(
    cdir: &Path,
    cache_dir: &Path,
    model_slug: &str,
    entries: &[String],
) -> Option<String> {
    // PyTorch NBXQ1 layout: `component_index.json`
    let idx_path = cdir.join("component_index.json");
    if idx_path.is_file() {
        let text = fs::read_to_string(&idx_path).ok()?;
        let val: serde_json::Value = serde_json::from_str(&text).ok()?;
        let mode = val
            .get("mode")
            .and_then(serde_json::Value::as_str)
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty())?;
        let nbx_path = val.get("nbx_path").and_then(serde_json::Value::as_str)?;
        let p = Path::new(nbx_path);
        let fname = p.file_name().and_then(|n| n.to_str());
        let belongs = entries
            .iter()
            .any(|e| p == cache_dir.join(e) || fname == Some(e.as_str()));
        return belongs.then_some(mode);
    }

    // Triton NBXQ1 layout: `manifest.json`
    let manifest_path = cdir.join("manifest.json");
    if manifest_path.is_file() {
        let text = fs::read_to_string(&manifest_path).ok()?;
        let val: serde_json::Value = serde_json::from_str(&text).ok()?;
        if let Some(fmt) = val.get("format").and_then(serde_json::Value::as_str) {
            if !fmt.eq_ignore_ascii_case("NBXQ1") {
                return None;
            }
        }
        let mode = val
            .get("mode")
            .and_then(serde_json::Value::as_str)
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty())?;
        let model = val.get("model").and_then(serde_json::Value::as_str)?;
        let norm_manifest_model = normalize_model_token(model);
        let norm_slug = normalize_model_token(model_slug);
        let belongs = model.trim() == model_slug.trim()
            || norm_manifest_model == norm_slug
            || entries
                .iter()
                .any(|e| e == model.trim() || normalize_model_token(e) == norm_manifest_model);
        return belongs.then_some(mode);
    }

    None
}

/// Inspect `cache_dir` using the engine's documented `quant_cache_layout.py` structure.
pub fn inspect_quant_cache_in_dir(
    cache_dir: &Path,
    model_slug: &str,
    entries: &[String],
) -> Result<ModelQuantCacheStatus, String> {
    for entry in entries {
        validate_safe_segment(entry, "model entry")?;
    }

    let existing_dirs: Vec<PathBuf> = entries
        .iter()
        .map(|entry| cache_dir.join(entry))
        .filter(|dir| dir.is_dir())
        .collect();

    if existing_dirs.is_empty() {
        return Ok(ModelQuantCacheStatus {
            model_slug: model_slug.to_owned(),
            cache_status: QuantCacheState::NotInstalled,
            has_original_weights: false,
            original_bytes: 0,
            cached_quant_modes: Vec::new(),
            variant_bytes: BTreeMap::new(),
        });
    }

    let mut has_original_weights = false;
    let mut original_bytes = 0u64;
    let mut has_dropped_marker = false;

    for model_dir in &existing_dirs {
        let (orig, bytes, dropped) = scan_model_components(model_dir)?;
        has_original_weights |= orig;
        original_bytes = original_bytes.saturating_add(bytes);
        has_dropped_marker |= dropped;
    }

    let mut variant_bytes: BTreeMap<String, u64> = BTreeMap::new();
    let quant_root = cache_dir.join("quant");
    match fs::read_dir(&quant_root) {
        Ok(read_dir) => {
            for item in read_dir {
                let item = item.map_err(|e| {
                    format!("Failed to read entry in '{}': {e}", quant_root.display())
                })?;
                let cdir = item.path();
                if !cdir.is_dir() {
                    continue;
                }
                if let Some(mode) =
                    match_quant_fingerprint_dir(&cdir, cache_dir, model_slug, entries)
                {
                    let bytes = dir_or_file_bytes(&cdir);
                    if bytes > 0 {
                        let slot = variant_bytes.entry(mode).or_insert(0);
                        *slot = slot.saturating_add(bytes);
                    }
                }
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(format!("Failed to read '{}': {e}", quant_root.display())),
    }

    let cached_quant_modes = variant_bytes.keys().cloned().collect();
    let cache_status = if has_original_weights {
        QuantCacheState::Ready
    } else if has_dropped_marker {
        QuantCacheState::OriginalsDropped
    } else {
        QuantCacheState::Unknown
    };

    Ok(ModelQuantCacheStatus {
        model_slug: model_slug.to_owned(),
        cache_status,
        has_original_weights,
        original_bytes,
        cached_quant_modes,
        variant_bytes,
    })
}

fn is_lock_file_name(name: &str) -> bool {
    name == ".lock" || name.ends_with(".lock")
}

/// Probe a lock file with a non-blocking exclusive lock (`std::fs::File::try_lock`).
///
/// Returns `Ok(true)` if the lock is currently held by another open handle (`WouldBlock`),
/// `Ok(false)` if the lock file is unlocked (or vanished before opening), and `Err(...)`
/// if probing failed unexpectedly (fail closed).
fn is_lock_held(path: &Path) -> Result<bool, String> {
    let file = match fs::OpenOptions::new().read(true).write(true).open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => match fs::File::open(path) {
            Ok(f) => f,
            Err(e2) if e2.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(e2) => {
                return Err(format!(
                    "Failed to open lock file '{}' for probing: {e2}",
                    path.display()
                ));
            }
        },
        Err(e) => {
            return Err(format!(
                "Failed to open lock file '{}' for probing: {e}",
                path.display()
            ));
        }
    };

    match file.try_lock() {
        Ok(()) => {
            let _ = file.unlock();
            Ok(false)
        }
        Err(std::fs::TryLockError::WouldBlock) => Ok(true),
        Err(std::fs::TryLockError::Error(e)) => Err(format!(
            "Failed to probe lock file '{}': {e}",
            path.display()
        )),
    }
}

fn find_active_lock_in_dir(dir: &Path) -> Result<Option<PathBuf>, String> {
    let entries = match fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("Failed to read '{}': {e}", dir.display())),
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_file()
            && path
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(is_lock_file_name)
            && is_lock_held(&path)?
        {
            return Ok(Some(path));
        }
    }
    Ok(None)
}

fn ensure_no_active_component_locks(
    cache_dir: &Path,
    model_slug: &str,
    entries: &[String],
    target_dirs: &[PathBuf],
) -> Result<(), String> {
    for entry in entries {
        let model_dir = cache_dir.join(entry);
        if !model_dir.is_dir() {
            continue;
        }
        if let Some(lock) = find_active_lock_in_dir(&model_dir)? {
            return Err(format!(
                "Refusing to purge quantization cache for '{model_slug}': active lock '{}' is held by another process.",
                lock.display()
            ));
        }
        let comp_root = model_dir.join("components");
        if let Ok(comp_dirs) = fs::read_dir(&comp_root) {
            for comp in comp_dirs.flatten() {
                let comp_path = comp.path();
                if comp_path.is_dir() {
                    if let Some(lock) = find_active_lock_in_dir(&comp_path)? {
                        return Err(format!(
                            "Refusing to purge quantization cache for '{model_slug}': active lock '{}' is held by another process.",
                            lock.display()
                        ));
                    }
                }
            }
        }
    }
    for dir in target_dirs {
        if let Some(lock) = find_active_lock_in_dir(dir)? {
            return Err(format!(
                "Refusing to purge quantization cache for '{model_slug}': active lock '{}' is held by another process.",
                lock.display()
            ));
        }
    }
    Ok(())
}

/// Remove quantized cache for `model_slug` (a single `mode`, or all quantized variants when `None`).
/// Scoped strictly to `cache/quant/<fingerprint>/` directories whose metadata belongs to `model_slug`.
/// Original weight shards under `cache/<entry>/` are never touched.
/// Refuses if any component or cache directory has an active `.lock` file.
pub fn purge_quant_cache_in_dir(
    cache_dir: &Path,
    model_slug: &str,
    entries: &[String],
    mode: Option<&str>,
) -> Result<PurgeQuantCacheResult, String> {
    let target_mode = match mode.map(str::trim).filter(|s| !s.is_empty()) {
        Some(m) => {
            validate_safe_segment(m, "quantization mode")?;
            Some(m.to_ascii_lowercase())
        }
        None => None,
    };
    for entry in entries {
        validate_safe_segment(entry, "model entry")?;
    }

    let mut targets = Vec::new();
    let quant_root = cache_dir.join("quant");
    match fs::read_dir(&quant_root) {
        Ok(read_dir) => {
            for item in read_dir {
                let item = item.map_err(|e| {
                    format!("Failed to read entry in '{}': {e}", quant_root.display())
                })?;
                let cdir = item.path();
                if !cdir.is_dir() {
                    continue;
                }
                let Some(dir_mode) =
                    match_quant_fingerprint_dir(&cdir, cache_dir, model_slug, entries)
                else {
                    continue;
                };
                if target_mode.as_deref().is_some_and(|want| want != dir_mode) {
                    continue;
                }
                targets.push(cdir);
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(format!("Failed to read '{}': {e}", quant_root.display())),
    }

    ensure_no_active_component_locks(cache_dir, model_slug, entries, &targets)?;

    let mut freed_bytes = 0u64;
    for cdir in targets {
        let bytes = dir_or_file_bytes(&cdir);
        fs::remove_dir_all(&cdir)
            .map_err(|e| format!("Failed to remove '{}': {e}", cdir.display()))?;
        freed_bytes = freed_bytes.saturating_add(bytes);
    }

    let status = inspect_quant_cache_in_dir(cache_dir, model_slug, entries)?;
    Ok(PurgeQuantCacheResult {
        freed_bytes,
        status,
    })
}

pub fn inspect_model_quant_cache(
    configured_engine: Option<&Path>,
    model_slug: &str,
) -> Result<ModelQuantCacheStatus, String> {
    let trimmed = model_slug.trim();
    if trimmed.is_empty() {
        return Err("Model slug must not be empty.".to_owned());
    }
    let Some(cache_dir) = resolve_cache_dir(configured_engine) else {
        return Ok(ModelQuantCacheStatus {
            model_slug: trimmed.to_owned(),
            cache_status: QuantCacheState::Unknown,
            has_original_weights: false,
            original_bytes: 0,
            cached_quant_modes: Vec::new(),
            variant_bytes: BTreeMap::new(),
        });
    };
    let mapped = resolve_mapped_entry(configured_engine, trimmed)?;
    let entries = candidate_entries(trimmed, mapped.as_deref());
    inspect_quant_cache_in_dir(&cache_dir, trimmed, &entries)
}

pub fn ensure_not_actively_served(
    model_slug: &str,
    active_served_model: Option<&str>,
) -> Result<(), String> {
    let trimmed = model_slug.trim();
    if let Some(served) = active_served_model.map(str::trim).filter(|s| !s.is_empty()) {
        if served == trimmed || normalize_model_token(served) == normalize_model_token(trimmed) {
            return Err(format!(
                "Refusing to purge quantization cache while '{trimmed}' is currently being served. Stop the model server first."
            ));
        }
    }
    Ok(())
}

pub fn purge_model_quant_cache(
    configured_engine: Option<&Path>,
    model_slug: &str,
    mode: Option<&str>,
) -> Result<PurgeQuantCacheResult, String> {
    let trimmed = model_slug.trim();
    if trimmed.is_empty() {
        return Err("Model slug must not be empty.".to_owned());
    }
    let Some(cache_dir) = resolve_cache_dir(configured_engine) else {
        return Err(
            "Refusing to purge quantization cache: engine cache directory could not be resolved from `neurobrix info --json`."
                .to_owned(),
        );
    };
    let mapped = resolve_mapped_entry(configured_engine, trimmed)?;
    let entries = candidate_entries(trimmed, mapped.as_deref());
    purge_quant_cache_in_dir(&cache_dir, trimmed, &entries, mode)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_cache_dir(label: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!("nbx-quant-cache-{label}-{nanos}"));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp cache dir");
        dir
    }

    fn write_pytorch_nbxq1_cache(
        cache: &Path,
        entry: &str,
        component: &str,
        fingerprint: &str,
        mode: &str,
        payload_bytes: usize,
    ) {
        let cdir = cache.join("quant").join(fingerprint);
        fs::create_dir_all(&cdir).unwrap();
        let idx = serde_json::json!({
            "version": 1,
            "component": component,
            "mode": mode,
            "quantized_keys": ["layers.0.weight"],
            "native_keys": [],
            "nbx_path": cache.join(entry).to_string_lossy(),
            "shards_dropped": false,
        });
        fs::write(
            cdir.join("component_index.json"),
            serde_json::to_vec_pretty(&idx).unwrap(),
        )
        .unwrap();
        fs::write(
            cdir.join("0123456789abcdef01234567.nbxq1"),
            vec![3u8; payload_bytes],
        )
        .unwrap();
    }

    fn write_triton_nbxq1_cache(
        cache: &Path,
        model_slug: &str,
        component: &str,
        fingerprint: &str,
        mode: &str,
        payload_bytes: usize,
    ) {
        let cdir = cache.join("quant").join(fingerprint);
        fs::create_dir_all(&cdir).unwrap();
        let manifest = serde_json::json!({
            "format": "NBXQ1",
            "backend": "triton",
            "mode": mode,
            "model": model_slug,
            "component": component,
            "num_weights": 1,
            "saved_bytes": payload_bytes,
        });
        fs::write(
            cdir.join("manifest.json"),
            serde_json::to_vec_pretty(&manifest).unwrap(),
        )
        .unwrap();
        fs::write(cdir.join("w_00000.nbxq1"), vec![4u8; payload_bytes]).unwrap();
    }

    #[test]
    fn inspects_real_engine_layout_originals_and_nbxq1_caches() {
        let cache = temp_cache_dir("real-both");
        let entry = "Qwen--Qwen3-8B";
        let comp_dir = cache.join(entry).join("components").join("transformer");
        fs::create_dir_all(&comp_dir).unwrap();
        fs::write(cache.join(entry).join("manifest.json"), b"{}").unwrap();
        fs::write(
            comp_dir.join("model-00001-of-00002.safetensors"),
            vec![1u8; 1024],
        )
        .unwrap();
        fs::write(
            comp_dir.join("model-00002-of-00002.safetensors"),
            vec![2u8; 2048],
        )
        .unwrap();

        write_pytorch_nbxq1_cache(
            &cache,
            entry,
            "transformer",
            "Qwen--Qwen3-8B_transformer_aaaaaaaaaaaaaaaa",
            "int8",
            512,
        );
        write_triton_nbxq1_cache(
            &cache,
            "Qwen/Qwen3-8B",
            "transformer",
            "bbbbbbbbbbbbbbbbbbbbbbbb",
            "int4",
            256,
        );

        let entries = candidate_entries("Qwen/Qwen3-8B", None);
        let status = inspect_quant_cache_in_dir(&cache, "Qwen/Qwen3-8B", &entries).unwrap();

        assert_eq!(status.cache_status, QuantCacheState::Ready);
        assert!(status.has_original_weights);
        assert_eq!(status.original_bytes, 3072);
        assert_eq!(status.cached_quant_modes, vec!["int4", "int8"]);
        assert!(*status.variant_bytes.get("int8").unwrap() >= 512);
        assert!(*status.variant_bytes.get("int4").unwrap() >= 256);

        let _ = fs::remove_dir_all(&cache);
    }

    #[test]
    fn detects_dropped_originals_from_shards_dropped_marker() {
        let cache = temp_cache_dir("real-dropped");
        let entry = "Qwen--Qwen3-8B";
        let comp_dir = cache.join(entry).join("components").join("transformer");
        fs::create_dir_all(&comp_dir).unwrap();
        fs::write(cache.join(entry).join("manifest.json"), b"{}").unwrap();
        fs::write(
            comp_dir.join(".shards_dropped.json"),
            br#"{"component":"transformer","mode":"int8","dropped_count":2}"#,
        )
        .unwrap();

        write_pytorch_nbxq1_cache(
            &cache,
            entry,
            "transformer",
            "Qwen--Qwen3-8B_transformer_cccccccccccccccc",
            "int8",
            768,
        );

        let entries = candidate_entries("Qwen/Qwen3-8B", None);
        let status = inspect_quant_cache_in_dir(&cache, "Qwen/Qwen3-8B", &entries).unwrap();

        assert_eq!(status.cache_status, QuantCacheState::OriginalsDropped);
        assert!(!status.has_original_weights);
        assert_eq!(status.original_bytes, 0);
        assert_eq!(status.cached_quant_modes, vec!["int8"]);
        assert!(*status.variant_bytes.get("int8").unwrap() >= 768);

        let _ = fs::remove_dir_all(&cache);
    }

    #[test]
    fn reports_not_installed_and_unknown_without_false_locking() {
        let cache = temp_cache_dir("states");
        let entries = candidate_entries("Qwen/Missing-Model", None);
        let missing = inspect_quant_cache_in_dir(&cache, "Qwen/Missing-Model", &entries).unwrap();
        assert_eq!(missing.cache_status, QuantCacheState::NotInstalled);
        assert!(!missing.has_original_weights);

        let empty_entry = "Qwen--Empty-Dir";
        fs::create_dir_all(cache.join(empty_entry)).unwrap();
        let empty_entries = candidate_entries("Qwen/Empty-Dir", None);
        let unknown = inspect_quant_cache_in_dir(&cache, "Qwen/Empty-Dir", &empty_entries).unwrap();
        assert_eq!(unknown.cache_status, QuantCacheState::Unknown);
        assert!(!unknown.has_original_weights);

        let _ = fs::remove_dir_all(&cache);
    }

    #[test]
    fn selective_purge_scopes_strictly_to_target_model_fingerprints() {
        let cache = temp_cache_dir("real-purge");
        let entry = "Qwen--Qwen3-8B";
        let comp_dir = cache.join(entry).join("components").join("transformer");
        fs::create_dir_all(&comp_dir).unwrap();
        fs::write(comp_dir.join("model.safetensors"), vec![1u8; 4000]).unwrap();

        write_pytorch_nbxq1_cache(
            &cache,
            entry,
            "transformer",
            "Qwen--Qwen3-8B_transformer_1111111111111111",
            "int8",
            600,
        );
        write_triton_nbxq1_cache(
            &cache,
            "Qwen/Qwen3-8B",
            "transformer",
            "222222222222222222222222",
            "int4",
            300,
        );
        // Unrelated model cache that must never be touched
        write_pytorch_nbxq1_cache(
            &cache,
            "Other--Model",
            "transformer",
            "Other--Model_transformer_9999999999999999",
            "int8",
            900,
        );

        let entries = candidate_entries("Qwen/Qwen3-8B", None);
        let purged = purge_quant_cache_in_dir(&cache, "Qwen/Qwen3-8B", &entries, Some("int8"))
            .expect("purge int8");

        assert!(purged.freed_bytes >= 600);
        assert_eq!(purged.status.cache_status, QuantCacheState::Ready);
        assert!(purged.status.has_original_weights);
        assert_eq!(purged.status.original_bytes, 4000);
        assert_eq!(purged.status.cached_quant_modes, vec!["int4"]);
        assert!(cache
            .join("quant")
            .join("Other--Model_transformer_9999999999999999")
            .is_dir());

        let purged_all =
            purge_quant_cache_in_dir(&cache, "Qwen/Qwen3-8B", &entries, None).expect("purge all");
        assert!(purged_all.freed_bytes >= 300);
        assert!(purged_all.status.has_original_weights);
        assert!(purged_all.status.cached_quant_modes.is_empty());
        assert!(cache
            .join("quant")
            .join("Other--Model_transformer_9999999999999999")
            .is_dir());

        let _ = fs::remove_dir_all(&cache);
    }

    #[test]
    fn rejects_path_traversal_on_mode_and_entry() {
        let cache = temp_cache_dir("traversal");
        let entries = candidate_entries("Qwen/Qwen3-8B", None);
        let err = purge_quant_cache_in_dir(&cache, "Qwen/Qwen3-8B", &entries, Some("../etc"))
            .unwrap_err();
        assert!(err.contains("Invalid quantization mode"));

        let bad_entries = vec!["../escape".to_owned()];
        let entry_err =
            inspect_quant_cache_in_dir(&cache, "Qwen/Qwen3-8B", &bad_entries).unwrap_err();
        assert!(entry_err.contains("Invalid model entry"));

        let _ = fs::remove_dir_all(&cache);
    }

    #[test]
    fn purge_refuses_when_cache_dir_cannot_be_resolved_even_with_neurobrix_home() {
        let prev = std::env::var_os("NEUROBRIX_HOME");
        let fake_home = temp_cache_dir("home-ignored");
        std::env::set_var("NEUROBRIX_HOME", &fake_home);
        let missing_exe = Path::new("/nonexistent/path/to/neurobrix");

        assert!(resolve_cache_dir(Some(missing_exe)).is_none());
        let inspected = inspect_model_quant_cache(Some(missing_exe), "Qwen/Qwen3-8B").unwrap();
        assert_eq!(inspected.cache_status, QuantCacheState::Unknown);

        let err =
            purge_model_quant_cache(Some(missing_exe), "Qwen/Qwen3-8B", Some("int8")).unwrap_err();
        assert!(err.contains("Refusing to purge"));
        assert!(!err.contains("NEUROBRIX_HOME"));

        let _ = fs::remove_dir_all(&fake_home);
        if let Some(val) = prev {
            std::env::set_var("NEUROBRIX_HOME", val);
        } else {
            std::env::remove_var("NEUROBRIX_HOME");
        }
    }

    #[test]
    fn ignores_component_index_without_nbx_path() {
        let cache = temp_cache_dir("no-nbx-path");
        let entry = "Qwen--Qwen3-8B";
        let comp_dir = cache.join(entry).join("components").join("transformer");
        fs::create_dir_all(&comp_dir).unwrap();
        fs::write(comp_dir.join("model.safetensors"), vec![1u8; 1024]).unwrap();

        let orphan_dir = cache
            .join("quant")
            .join("Qwen--Qwen3-8B_transformer_deadbeef");
        fs::create_dir_all(&orphan_dir).unwrap();
        let idx = serde_json::json!({
            "version": 1,
            "component": "transformer",
            "mode": "int8",
            "quantized_keys": ["layers.0.weight"],
            "native_keys": [],
        });
        fs::write(
            orphan_dir.join("component_index.json"),
            serde_json::to_vec_pretty(&idx).unwrap(),
        )
        .unwrap();
        fs::write(orphan_dir.join("0123.nbxq1"), vec![3u8; 512]).unwrap();

        let entries = candidate_entries("Qwen/Qwen3-8B", None);
        let status = inspect_quant_cache_in_dir(&cache, "Qwen/Qwen3-8B", &entries).unwrap();
        assert!(status.cached_quant_modes.is_empty());

        let purged = purge_quant_cache_in_dir(&cache, "Qwen/Qwen3-8B", &entries, None).unwrap();
        assert_eq!(purged.freed_bytes, 0);
        assert!(orphan_dir.is_dir());

        let _ = fs::remove_dir_all(&cache);
    }

    #[test]
    fn purge_probes_real_weights_lock_and_active_serve() {
        let cache = temp_cache_dir("lock-guard");
        let entry = "Qwen--Qwen3-8B";
        let comp_dir = cache.join(entry).join("components").join("transformer");
        fs::create_dir_all(&comp_dir).unwrap();
        fs::write(comp_dir.join("model.safetensors"), vec![1u8; 1024]).unwrap();

        let lock_path = comp_dir.join(".weights.lock");
        let lock_handle = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(&lock_path)
            .unwrap();
        lock_handle.try_lock().unwrap();

        write_pytorch_nbxq1_cache(
            &cache,
            entry,
            "transformer",
            "Qwen--Qwen3-8B_transformer_5555555555555555",
            "int8",
            512,
        );

        // 1) Held .weights.lock must refuse the purge.
        let entries = candidate_entries("Qwen/Qwen3-8B", None);
        let err =
            purge_quant_cache_in_dir(&cache, "Qwen/Qwen3-8B", &entries, Some("int8")).unwrap_err();
        assert!(err.contains("active lock"));
        assert!(cache
            .join("quant")
            .join("Qwen--Qwen3-8B_transformer_5555555555555555")
            .is_dir());

        // 2) Released .weights.lock file left behind on disk must allow the purge.
        lock_handle.unlock().unwrap();
        drop(lock_handle);
        assert!(lock_path.is_file());

        let purged = purge_quant_cache_in_dir(&cache, "Qwen/Qwen3-8B", &entries, Some("int8"))
            .expect("unlocked .weights.lock must not block purge");
        assert!(purged.freed_bytes >= 512);
        assert!(!cache
            .join("quant")
            .join("Qwen--Qwen3-8B_transformer_5555555555555555")
            .is_dir());

        let serve_err =
            ensure_not_actively_served("Qwen/Qwen3-8B", Some("Qwen/Qwen3-8B")).unwrap_err();
        assert!(serve_err.contains("currently being served"));
        assert!(ensure_not_actively_served("Qwen/Qwen3-8B", Some("Other/Model")).is_ok());

        let _ = fs::remove_dir_all(&cache);
    }
}
