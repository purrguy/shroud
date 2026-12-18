use serde::{Deserialize, Serialize};
use shroud_common::{
    Format, MetadataEntry, Result, ShroudError, StripOutcome, detect_format_bytes,
};
use shroud_integrity::{Probe, VerificationReport};
use shroud_store::{HistoryRecord, Store};
use std::fs::{FileTimes, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, Default)]
pub struct SanitizeOptions {
    pub dry_run: bool,
    pub backup: bool,
    pub randomize_dates: bool,
    pub remove_gps: bool,
    pub remove_device: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileReport {
    pub path: String,
    pub format: String,
    pub changed: bool,
    #[serde(default)]
    pub removed: Vec<String>,
    #[serde(default)]
    pub notes: Vec<String>,
    pub before: Option<Probe>,
    pub after: Option<Probe>,
    pub verification: Option<VerificationReport>,
    pub backup_path: Option<String>,
    pub backup_sha256: Option<String>,
    pub randomized_dates: bool,
    pub dry_run: bool,
    pub error: Option<String>,
}

impl FileReport {
    pub fn ok(&self) -> bool {
        self.error.is_none()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RestoreReport {
    pub sha256: String,
    pub restored_to: String,
    pub size: u64,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SingleVerifyReport {
    pub path: String,
    pub format: String,
    pub size: u64,
    pub metadata: Vec<MetadataEntry>,
    pub probe: Probe,
}

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0)
}

fn unique_temp_path(path: &Path) -> PathBuf {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let name = path
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or("file");
    let counter = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.subsec_nanos())
        .unwrap_or(0);
    parent.join(format!(
        ".{name}.shroud-tmp-{}-{nanos}-{counter}",
        std::process::id()
    ))
}

fn write_temp_file(path: &Path, data: &[u8]) -> Result<PathBuf> {
    let temp = unique_temp_path(path);
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    let mut file = options.open(&temp)?;
    file.write_all(data)?;
    file.sync_all()?;
    Ok(temp)
}

fn probe_for_bytes(data: &[u8], format: Format) -> Result<Probe> {
    shroud_integrity::probe_image_bytes(data, format)
}

fn probe_for_path(path: &Path, data: &[u8], format: Format) -> Result<Probe> {
    if format.is_image() {
        probe_for_bytes(data, format)
    } else {
        shroud_integrity::probe_video_file(path, format)
    }
}

fn randomize_file_times(path: &Path) -> Result<()> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(1_700_000_000);
    let start = 946_684_800u64; // 2000-01-01 UTC
    let span = now.saturating_sub(start + 86_400).max(1);
    let mut seed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos() as u64)
        .unwrap_or(1);
    for byte in path.to_string_lossy().as_bytes() {
        seed = seed.wrapping_mul(1099511628211).wrapping_add(*byte as u64);
    }
    seed ^= std::process::id() as u64;
    let seconds = start + (seed % span);
    let target = UNIX_EPOCH + Duration::from_secs(seconds);
    let file = OpenOptions::new().write(true).open(path)?;
    let times = FileTimes::new().set_modified(target).set_accessed(target);
    file.set_times(times)?;
    Ok(())
}

fn process_file_inner(
    path: &Path,
    options: &SanitizeOptions,
    store: Option<&Store>,
) -> Result<FileReport> {
    let original = std::fs::read(path)?;
    let format = detect_format_bytes(&original);
    if !format.is_known() {
        return Err(ShroudError::Unsupported(format!(
            "unknown or unsupported file format: {}",
            path.display()
        )));
    }
    shroud_metadata::inspect(&original, format)?;
    let outcome: StripOutcome = shroud_metadata::strip(&original, format)?;
    let changed = outcome.bytes != original;
    let before = probe_for_path(path, &original, format)?;

    if !changed {
        return Ok(FileReport {
            path: path.to_string_lossy().to_string(),
            format: format.as_str().to_string(),
            changed: false,
            removed: Vec::new(),
            notes: outcome.notes,
            before: Some(before),
            after: None,
            verification: None,
            backup_path: None,
            backup_sha256: None,
            randomized_dates: false,
            dry_run: options.dry_run,
            error: None,
        });
    }

    let temp = write_temp_file(path, &outcome.bytes)?;
    let result = (|| -> Result<FileReport> {
        let after = if format.is_image() {
            probe_for_bytes(&outcome.bytes, format)?
        } else {
            shroud_integrity::probe_video_file(&temp, format)?
        };
        let verification = shroud_integrity::verify_probes(&before, &after)?;
        if !verification.passed {
            let failed: Vec<String> = verification
                .checks
                .iter()
                .filter(|check| !check.passed)
                .map(|check| format!("{}: {}", check.name, check.detail))
                .collect();
            return Err(ShroudError::Verification(format!(
                "verification failed for {}: {}",
                path.display(),
                failed.join("; ")
            )));
        }

        if options.dry_run {
            return Ok(FileReport {
                path: path.to_string_lossy().to_string(),
                format: format.as_str().to_string(),
                changed: true,
                removed: outcome.removed.clone(),
                notes: outcome.notes.clone(),
                before: Some(before.clone()),
                after: Some(after),
                verification: Some(verification),
                backup_path: None,
                backup_sha256: None,
                randomized_dates: false,
                dry_run: true,
                error: None,
            });
        }

        let mut backup_path = None;
        let mut backup_sha256 = None;
        if options.backup {
            let store = store.ok_or_else(|| {
                ShroudError::Usage("backup requested but store is not available".into())
            })?;
            let saved = store.backup_original(path, &original, &before.file_sha256)?;
            backup_path = Some(saved.to_string_lossy().to_string());
            backup_sha256 = Some(before.file_sha256.clone());
        }

        if options.randomize_dates {
            randomize_file_times(&temp)?;
        }
        std::fs::rename(&temp, path)?;

        if let Some(store) = store {
            let record = HistoryRecord {
                timestamp: now_secs(),
                action: "sanitize".into(),
                path: path.to_string_lossy().to_string(),
                format: format.as_str().to_string(),
                changed: true,
                removed_count: outcome.removed.len() as i64,
                before_sha256: Some(before.file_sha256.clone()),
                after_sha256: Some(after.file_sha256.clone()),
                backup_sha256: backup_sha256.clone(),
                details: outcome.removed.join(", "),
            };
            let _ = store.record_history(&record);
            let _ = store.append_log(&serde_json::json!({
                "timestamp": record.timestamp,
                "action": "sanitize",
                "path": record.path,
                "format": record.format,
                "changed": true,
                "removed": outcome.removed,
                "before_sha256": before.file_sha256,
                "after_sha256": after.file_sha256,
                "backup_sha256": backup_sha256,
                "randomize_dates": options.randomize_dates,
                "dates_provenance": if options.randomize_dates { "fabricated" } else { "original_unchanged" }
            }));
        }

        Ok(FileReport {
            path: path.to_string_lossy().to_string(),
            format: format.as_str().to_string(),
            changed: true,
            removed: outcome.removed,
            notes: outcome.notes,
            before: Some(before),
            after: Some(after),
            verification: Some(verification),
            backup_path,
            backup_sha256,
            randomized_dates: options.randomize_dates,
            dry_run: false,
            error: None,
        })
    })();

    if options.dry_run || result.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    result
}

pub fn process_file(path: &Path, options: &SanitizeOptions, store: Option<&Store>) -> FileReport {
    match process_file_inner(path, options, store) {
        Ok(report) => report,
        Err(error) => FileReport {
            path: path.to_string_lossy().to_string(),
            format: "unknown".into(),
            changed: false,
            removed: Vec::new(),
            notes: Vec::new(),
            before: None,
            after: None,
            verification: None,
            backup_path: None,
            backup_sha256: None,
            randomized_dates: false,
            dry_run: options.dry_run,
            error: Some(error.to_string()),
        },
    }
}

pub fn restore_backup(store: &Store, sha256: &str, to: Option<&Path>) -> Result<RestoreReport> {
    let record = store
        .get_backup(sha256)?
        .ok_or_else(|| ShroudError::NotFound(format!("backup not found: {sha256}")))?;
    let backup_bytes = std::fs::read(&record.backup_path)?;
    let actual = shroud_integrity::sha256_hex_bytes(&backup_bytes);
    if actual != sha256 {
        return Err(ShroudError::Verification(format!(
            "backup hash mismatch: expected {sha256}, got {actual}"
        )));
    }
    let destination = to
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| PathBuf::from(&record.original_path));
    let temp = write_temp_file(&destination, &backup_bytes)?;
    let restore_result = (|| -> Result<()> {
        let renamed_temp_hash = shroud_integrity::sha256_hex_file(&temp)?;
        if renamed_temp_hash != sha256 {
            return Err(ShroudError::Verification(
                "restored temporary file hash mismatch".into(),
            ));
        }
        std::fs::rename(&temp, &destination)?;
        Ok(())
    })();
    if restore_result.is_err() {
        let _ = std::fs::remove_file(&temp);
        restore_result?;
    }
    let record_history = HistoryRecord {
        timestamp: now_secs(),
        action: "restore".into(),
        path: destination.to_string_lossy().to_string(),
        format: "backup".into(),
        changed: true,
        removed_count: 0,
        before_sha256: None,
        after_sha256: Some(sha256.to_string()),
        backup_sha256: Some(sha256.to_string()),
        details: format!("restored from {}", record.backup_path),
    };
    let _ = store.record_history(&record_history);
    let _ = store.append_log(&serde_json::json!({
        "timestamp": record_history.timestamp,
        "action": "restore",
        "path": record_history.path,
        "sha256": sha256,
        "size": backup_bytes.len()
    }));
    Ok(RestoreReport {
        sha256: sha256.to_string(),
        restored_to: destination.to_string_lossy().to_string(),
        size: backup_bytes.len() as u64,
        error: None,
    })
}

pub fn verify_single_file(path: &Path) -> Result<SingleVerifyReport> {
    let data = std::fs::read(path)?;
    let format = detect_format_bytes(&data);
    if !format.is_known() {
        return Err(ShroudError::Unsupported(format!(
            "unknown format: {}",
            path.display()
        )));
    }
    let metadata = shroud_metadata::inspect(&data, format)?;
    let probe = shroud_integrity::probe_file(path, format)?;
    Ok(SingleVerifyReport {
        path: path.to_string_lossy().to_string(),
        format: format.as_str().to_string(),
        size: data.len() as u64,
        metadata,
        probe,
    })
}
