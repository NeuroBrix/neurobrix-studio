//! Local disk cache inspector & selective purge for quantized model weights.
//!
//! Inspects `engine_home/cache/` for:
//! - Original `.safetensors` weight shards under `cache/<entry>/`
//! - Quantized variants under `cache/quant/<entry>/<mode>/` (and `cache/quant/<mode>/<entry>/`
//!   or `cache/<entry>/quant/<mode>/`)
//!
//! This allows Studio to prevent cascaded lossy re-quantization when original weights were
//! dropped from disk (`--drop-original-weights`), and to offer selective purging of superseded
//! quantized variants when switching modes with original weights still present.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use super::catalog::parse_local_entries;
use super::discovery::EXECUTABLE_NAME;
use super::info::parse_info;
use super::process::{locate_executable, ProcessRunner, SystemProcessRunner};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ModelQuantCacheStatus {
    pub model_slug: String,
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

/// Resolve the engine's `cache` directory from `neurobrix info --json`, falling back to
/// `$NEUROBRIX_HOME/cache` or `~/.neurobrix/cache`.
pub fn resolve_cache_dir(configured_engine: Option<&Path>) -> Option<PathBuf> {
    if let Some(executable) = locate_executable(EXECUTABLE_NAME, configured_engine) {
        let runner = SystemProcessRunner;
        if let Ok(outcome) = runner.run(&executable, &["info", "--json"], &[], Duration::from_secs(10))
        {
            if outcome.exit_code == Some(0) {
                if let Ok(record) = parse_info(&outcome.stdout) {
                    if let Some(cache) = record.cache {
                        return Some(cache);
                    }
                }
            }
        }
    }

    if let Some(home) = std::env::var_os("NEUROBRIX_HOME").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(home).join("cache"));
    }

    #[cfg(unix)]
    let user_home = std::env::var_os("HOME");
    #[cfg(windows)]
    let user_home = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME"));

    user_home
        .filter(|v| !v.is_empty())
        .map(|h| PathBuf::from(h).join(".neurobrix").join("cache"))
}

fn resolve_mapped_entry(configured_engine: Option<&Path>, model_slug: &str) -> Option<String> {
    let executable = locate_executable(EXECUTABLE_NAME, configured_engine)?;
    let runner = SystemProcessRunner;
    let outcome = runner
        .run(&executable, &["list", "--json"], &[], Duration::from_secs(10))
        .ok()?;
    if outcome.exit_code != Some(0) {
        return None;
    }
    let entries = parse_local_entries(&outcome.stdout);
    entries.get(model_slug).cloned()
}

fn sum_safetensors_recursive(dir: &Path, skip_quant_dir: bool) -> (bool, u64) {
    let Ok(read_dir) = fs::read_dir(dir) else {
        return (false, 0);
    };
    let mut found = false;
    let mut total = 0u64;
    for entry in read_dir.flatten() {
        let path = entry.path();
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_dir() {
            if skip_quant_dir
                && entry
                    .file_name()
                    .to_str()
                    .is_some_and(|n| n.eq_ignore_ascii_case("quant"))
            {
                continue;
            }
            let (sub_found, sub_bytes) = sum_safetensors_recursive(&path, false);
            found |= sub_found;
            total = total.saturating_add(sub_bytes);
        } else if ft.is_file()
            && path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("safetensors"))
        {
            found = true;
            if let Ok(meta) = entry.metadata() {
                total = total.saturating_add(meta.len());
            }
        }
    }
    (found, total)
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

fn scan_quant_root_for_modes(root: &Path, variants: &mut BTreeMap<String, u64>) {
    let Ok(read_dir) = fs::read_dir(root) else {
        return;
    };
    for entry in read_dir.flatten() {
        let path = entry.path();
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        let mode = if ft.is_dir() {
            name
        } else if ft.is_file() {
            path.file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or(&name)
                .to_owned()
        } else {
            continue;
        };
        let bytes = dir_or_file_bytes(&path);
        if bytes > 0 {
            let slot = variants.entry(mode).or_insert(0);
            *slot = slot.saturating_add(bytes);
        }
    }
}

/// Inspect `cache_dir` for a model's original `.safetensors` shards and quantized variants.
pub fn inspect_quant_cache_in_dir(
    cache_dir: &Path,
    model_slug: &str,
    entries: &[String],
) -> ModelQuantCacheStatus {
    let mut has_original_weights = false;
    let mut original_bytes = 0u64;
    let mut variant_bytes: BTreeMap<String, u64> = BTreeMap::new();

    for entry in entries {
        let model_dir = cache_dir.join(entry);
        if model_dir.is_dir() {
            let (found, bytes) = sum_safetensors_recursive(&model_dir, true);
            if found {
                has_original_weights = true;
                original_bytes = original_bytes.saturating_add(bytes);
            }
            let nested_quant = model_dir.join("quant");
            if nested_quant.is_dir() {
                scan_quant_root_for_modes(&nested_quant, &mut variant_bytes);
            }
        }

        let per_model_quant = cache_dir.join("quant").join(entry);
        if per_model_quant.is_dir() {
            scan_quant_root_for_modes(&per_model_quant, &mut variant_bytes);
        }
    }

    // Also support `cache/quant/<mode>/<entry>` layout.
    let quant_root = cache_dir.join("quant");
    if let Ok(read_dir) = fs::read_dir(&quant_root) {
        for mode_entry in read_dir.flatten() {
            let mode_path = mode_entry.path();
            if !mode_path.is_dir() {
                continue;
            }
            let Some(mode_name) = mode_entry.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            // Skip if `mode_name` is actually an `<entry>` folder we already scanned above.
            if entries.iter().any(|e| e == &mode_name) {
                continue;
            }
            for entry in entries {
                let target = mode_path.join(entry);
                let bytes = dir_or_file_bytes(&target);
                if bytes > 0 {
                    let slot = variant_bytes.entry(mode_name.clone()).or_insert(0);
                    *slot = slot.saturating_add(bytes);
                }
            }
        }
    }

    let cached_quant_modes = variant_bytes.keys().cloned().collect();

    ModelQuantCacheStatus {
        model_slug: model_slug.to_owned(),
        has_original_weights,
        original_bytes,
        cached_quant_modes,
        variant_bytes,
    }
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

fn remove_path_counting_bytes(path: &Path) -> Result<u64, String> {
    if !path.exists() {
        return Ok(0);
    }
    let bytes = dir_or_file_bytes(path);
    if path.is_dir() {
        fs::remove_dir_all(path)
            .map_err(|e| format!("Failed to remove '{}': {e}", path.display()))?;
    } else {
        fs::remove_file(path)
            .map_err(|e| format!("Failed to remove '{}': {e}", path.display()))?;
    }
    Ok(bytes)
}

/// Remove quantized cache for `model_slug` (a single `mode`, or all quantized variants when `None`).
/// Original `.safetensors` weights are never touched.
pub fn purge_quant_cache_in_dir(
    cache_dir: &Path,
    model_slug: &str,
    entries: &[String],
    mode: Option<&str>,
) -> Result<PurgeQuantCacheResult, String> {
    let mut freed_bytes = 0u64;

    if let Some(target_mode) = mode.map(str::trim).filter(|s| !s.is_empty()) {
        validate_safe_segment(target_mode, "quantization mode")?;
        for entry in entries {
            validate_safe_segment(entry, "model entry")?;
            let candidates = [
                cache_dir.join("quant").join(entry).join(target_mode),
                cache_dir.join("quant").join(target_mode).join(entry),
                cache_dir.join(entry).join("quant").join(target_mode),
            ];
            for path in candidates {
                freed_bytes = freed_bytes.saturating_add(remove_path_counting_bytes(&path)?);
            }
            // Also remove `<mode>.<ext>` files directly under `cache/quant/<entry>/` or `cache/<entry>/quant/`
            for parent in [
                cache_dir.join("quant").join(entry),
                cache_dir.join(entry).join("quant"),
            ] {
                if let Ok(read_dir) = fs::read_dir(&parent) {
                    for item in read_dir.flatten() {
                        let p = item.path();
                        if p.is_file()
                            && p.file_stem()
                                .and_then(|s| s.to_str())
                                .is_some_and(|stem| stem == target_mode)
                        {
                            freed_bytes =
                                freed_bytes.saturating_add(remove_path_counting_bytes(&p)?);
                        }
                    }
                }
            }
        }
    } else {
        for entry in entries {
            validate_safe_segment(entry, "model entry")?;
            freed_bytes = freed_bytes
                .saturating_add(remove_path_counting_bytes(&cache_dir.join("quant").join(entry))?);
            freed_bytes = freed_bytes
                .saturating_add(remove_path_counting_bytes(&cache_dir.join(entry).join("quant"))?);
        }
        let quant_root = cache_dir.join("quant");
        if let Ok(read_dir) = fs::read_dir(&quant_root) {
            for mode_entry in read_dir.flatten() {
                let mode_path = mode_entry.path();
                if !mode_path.is_dir() {
                    continue;
                }
                for entry in entries {
                    let target = mode_path.join(entry);
                    freed_bytes =
                        freed_bytes.saturating_add(remove_path_counting_bytes(&target)?);
                }
            }
        }
    }

    let status = inspect_quant_cache_in_dir(cache_dir, model_slug, entries);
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
            has_original_weights: false,
            original_bytes: 0,
            cached_quant_modes: Vec::new(),
            variant_bytes: BTreeMap::new(),
        });
    };
    let mapped = resolve_mapped_entry(configured_engine, trimmed);
    let entries = candidate_entries(trimmed, mapped.as_deref());
    Ok(inspect_quant_cache_in_dir(&cache_dir, trimmed, &entries))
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
        return Err("Could not locate the engine cache directory.".to_owned());
    };
    let mapped = resolve_mapped_entry(configured_engine, trimmed);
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

    #[test]
    fn inspects_originals_and_multiple_quant_variants() {
        let cache = temp_cache_dir("both");
        let entry = "Qwen--Qwen3-8B";
        let model_dir = cache.join(entry);
        fs::create_dir_all(&model_dir).unwrap();
        fs::write(model_dir.join("manifest.json"), b"{}").unwrap();
        fs::write(model_dir.join("model-00001-of-00002.safetensors"), vec![1u8; 1024]).unwrap();
        fs::write(model_dir.join("model-00002-of-00002.safetensors"), vec![2u8; 2048]).unwrap();

        let int8_dir = cache.join("quant").join(entry).join("int8");
        fs::create_dir_all(&int8_dir).unwrap();
        fs::write(int8_dir.join("weights.safetensors"), vec![3u8; 512]).unwrap();

        let int4_dir = cache.join("quant").join(entry).join("int4");
        fs::create_dir_all(&int4_dir).unwrap();
        fs::write(int4_dir.join("weights.safetensors"), vec![4u8; 256]).unwrap();

        let entries = candidate_entries("Qwen/Qwen3-8B", None);
        let status = inspect_quant_cache_in_dir(&cache, "Qwen/Qwen3-8B", &entries);

        assert!(status.has_original_weights);
        assert_eq!(status.original_bytes, 3072);
        assert_eq!(status.cached_quant_modes, vec!["int4", "int8"]);
        assert_eq!(status.variant_bytes.get("int8"), Some(&512));
        assert_eq!(status.variant_bytes.get("int4"), Some(&256));

        let _ = fs::remove_dir_all(&cache);
    }

    #[test]
    fn detects_dropped_originals_when_only_manifest_and_quant_remain() {
        let cache = temp_cache_dir("dropped");
        let entry = "Qwen--Qwen3-8B";
        let model_dir = cache.join(entry);
        fs::create_dir_all(&model_dir).unwrap();
        fs::write(model_dir.join("manifest.json"), b"{}").unwrap();

        let int8_dir = cache.join("quant").join(entry).join("int8");
        fs::create_dir_all(&int8_dir).unwrap();
        fs::write(int8_dir.join("weights.safetensors"), vec![7u8; 768]).unwrap();

        let entries = candidate_entries("Qwen/Qwen3-8B", None);
        let status = inspect_quant_cache_in_dir(&cache, "Qwen/Qwen3-8B", &entries);

        assert!(!status.has_original_weights);
        assert_eq!(status.original_bytes, 0);
        assert_eq!(status.cached_quant_modes, vec!["int8"]);
        assert_eq!(status.variant_bytes.get("int8"), Some(&768));

        let _ = fs::remove_dir_all(&cache);
    }

    #[test]
    fn supports_mode_first_quant_layout_and_selective_purge() {
        let cache = temp_cache_dir("purge");
        let entry = "Qwen--Qwen3-8B";
        let model_dir = cache.join(entry);
        fs::create_dir_all(&model_dir).unwrap();
        fs::write(model_dir.join("model.safetensors"), vec![1u8; 4000]).unwrap();

        let int8_dir = cache.join("quant").join("int8").join(entry);
        fs::create_dir_all(&int8_dir).unwrap();
        fs::write(int8_dir.join("q.bin"), vec![2u8; 600]).unwrap();

        let int4_dir = cache.join("quant").join(entry).join("int4");
        fs::create_dir_all(&int4_dir).unwrap();
        fs::write(int4_dir.join("q.bin"), vec![3u8; 300]).unwrap();

        let entries = candidate_entries("Qwen/Qwen3-8B", None);
        let purged = purge_quant_cache_in_dir(&cache, "Qwen/Qwen3-8B", &entries, Some("int8"))
            .expect("purge int8");

        assert_eq!(purged.freed_bytes, 600);
        assert!(purged.status.has_original_weights);
        assert_eq!(purged.status.original_bytes, 4000);
        assert_eq!(purged.status.cached_quant_modes, vec!["int4"]);
        assert!(!purged.status.variant_bytes.contains_key("int8"));

        let purged_all = purge_quant_cache_in_dir(&cache, "Qwen/Qwen3-8B", &entries, None)
            .expect("purge all");
        assert_eq!(purged_all.freed_bytes, 300);
        assert!(purged_all.status.has_original_weights);
        assert!(purged_all.status.cached_quant_modes.is_empty());

        let _ = fs::remove_dir_all(&cache);
    }

    #[test]
    fn rejects_path_traversal_on_purge() {
        let cache = temp_cache_dir("traversal");
        let entries = candidate_entries("Qwen/Qwen3-8B", None);
        let err = purge_quant_cache_in_dir(&cache, "Qwen/Qwen3-8B", &entries, Some("../etc"))
            .unwrap_err();
        assert!(err.contains("Invalid quantization mode"));
        let _ = fs::remove_dir_all(&cache);
    }
}
