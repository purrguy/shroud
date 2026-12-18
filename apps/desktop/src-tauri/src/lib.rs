use serde::Serialize;
use shroud_common::{MetadataEntry, detect_format_bytes};
use shroud_core::{
    FileReport, RestoreReport, SanitizeOptions, SingleVerifyReport, process_file,
    restore_backup as core_restore_backup, verify_single_file,
};
use shroud_integrity::{Probe, VerificationReport};
use shroud_scanner::ScannedFile;
use shroud_store::Store;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, UNIX_EPOCH};
use tauri::{Emitter, Manager};

#[derive(Default)]
struct AutoProtectState {
    task: Mutex<Option<(Arc<AtomicBool>, JoinHandle<()>)>>,
}

#[derive(Debug, Serialize)]
struct InspectPreview {
    path: String,
    format: String,
    size: u64,
    changed: bool,
    removed: Vec<String>,
    notes: Vec<String>,
    before_metadata: Vec<MetadataEntry>,
    after_metadata: Vec<MetadataEntry>,
    before_probe: Option<Probe>,
    after_probe: Option<Probe>,
    verification: Option<VerificationReport>,
}

#[derive(Debug, Clone, Serialize)]
struct AutoProtectEvent {
    kind: String,
    message: Option<String>,
    report: Option<FileReport>,
}

fn app_data_dir(app: &tauri::AppHandle) -> Result<PathBuf, String> {
    if let Ok(value) = std::env::var("SHROUD_DATA_DIR")
        && !value.trim().is_empty()
    {
        return Ok(PathBuf::from(value));
    }
    let base = app
        .path()
        .app_data_dir()
        .map_err(|error| error.to_string())?;
    Ok(base.join("data"))
}

fn fingerprint(path: &Path) -> Option<(u64, u128)> {
    let metadata = std::fs::metadata(path).ok()?;
    let modified = metadata
        .modified()
        .ok()?
        .duration_since(UNIX_EPOCH)
        .ok()?
        .as_nanos();
    Some((metadata.len(), modified))
}

#[tauri::command]
fn scan_paths(paths: Vec<String>, excludes: Vec<String>) -> Result<Vec<ScannedFile>, String> {
    let paths: Vec<PathBuf> = paths.into_iter().map(PathBuf::from).collect();
    shroud_scanner::scan_paths(&paths, &excludes).map_err(|error| error.to_string())
}

#[tauri::command]
fn inspect_file(path: String) -> Result<SingleVerifyReport, String> {
    verify_single_file(Path::new(&path)).map_err(|error| error.to_string())
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
fn sanitize_files(
    app: tauri::AppHandle,
    paths: Vec<String>,
    backup: bool,
    dry_run: bool,
    randomize_dates: bool,
    remove_gps: bool,
    remove_device: bool,
) -> Result<Vec<FileReport>, String> {
    let data_dir = app_data_dir(&app)?;
    let store = Store::open(&data_dir).map_err(|error| error.to_string())?;
    let options = SanitizeOptions {
        dry_run,
        backup,
        randomize_dates,
        remove_gps,
        remove_device,
    };
    let mut reports = Vec::with_capacity(paths.len());
    for path in paths {
        reports.push(process_file(Path::new(&path), &options, Some(&store)));
    }
    Ok(reports)
}

#[tauri::command]
fn verify_file(path: String) -> Result<SingleVerifyReport, String> {
    verify_single_file(Path::new(&path)).map_err(|error| error.to_string())
}

#[tauri::command]
fn restore_backup(
    app: tauri::AppHandle,
    sha256: String,
    to: Option<String>,
) -> Result<RestoreReport, String> {
    let data_dir = app_data_dir(&app)?;
    let store = Store::open(&data_dir).map_err(|error| error.to_string())?;
    let destination = to.map(PathBuf::from);
    core_restore_backup(&store, &sha256, destination.as_deref()).map_err(|error| error.to_string())
}

#[tauri::command]
fn inspect_preview(path: String) -> Result<InspectPreview, String> {
    let source = Path::new(&path);
    let original = std::fs::read(source).map_err(|error| error.to_string())?;
    let format = detect_format_bytes(&original);
    if !format.is_known() {
        return Err(format!("unsupported format: {}", source.display()));
    }
    let before_metadata =
        shroud_metadata::inspect(&original, format).map_err(|error| error.to_string())?;
    let outcome = shroud_metadata::strip(&original, format).map_err(|error| error.to_string())?;
    let changed = outcome.bytes != original;
    let after_metadata =
        shroud_metadata::inspect(&outcome.bytes, format).map_err(|error| error.to_string())?;

    let mut before_probe = None;
    let mut after_probe = None;
    let mut verification = None;
    if format.is_image() {
        let before = shroud_integrity::probe_image_bytes(&original, format)
            .map_err(|error| error.to_string())?;
        let after = shroud_integrity::probe_image_bytes(&outcome.bytes, format)
            .map_err(|error| error.to_string())?;
        verification = Some(
            shroud_integrity::verify_probes(&before, &after).map_err(|error| error.to_string())?,
        );
        before_probe = Some(before);
        after_probe = Some(after);
    } else if format.is_video() {
        before_probe = shroud_integrity::probe_video_file(source, format).ok();
    }

    Ok(InspectPreview {
        path,
        format: format.as_str().to_string(),
        size: original.len() as u64,
        changed,
        removed: outcome.removed,
        notes: outcome.notes,
        before_metadata,
        after_metadata,
        before_probe,
        after_probe,
        verification,
    })
}

#[tauri::command]
fn detect_path_format(path: String) -> Result<String, String> {
    let data = std::fs::read(&path).map_err(|error| error.to_string())?;
    Ok(detect_format_bytes(&data[..data.len().min(128)])
        .as_str()
        .to_string())
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
fn start_auto_protect(
    app: tauri::AppHandle,
    state: tauri::State<'_, AutoProtectState>,
    paths: Vec<String>,
    excludes: Vec<String>,
    interval: u64,
    backup: bool,
    randomize_dates: bool,
    remove_gps: bool,
    remove_device: bool,
) -> Result<String, String> {
    let folders: Vec<PathBuf> = paths
        .into_iter()
        .map(|path| path.trim().to_string())
        .filter(|path| !path.is_empty())
        .map(PathBuf::from)
        .collect();
    if folders.is_empty() {
        return Err("add at least one folder to watch".into());
    }
    for folder in &folders {
        if !folder.exists() {
            return Err(format!("folder not found: {}", folder.display()));
        }
    }
    let interval = interval.max(2);

    let previous = state
        .task
        .lock()
        .map_err(|_| "Auto Protect state is unavailable".to_string())?
        .take();
    if let Some((stop, handle)) = previous {
        stop.store(true, Ordering::SeqCst);
        let _ = handle.join();
    }

    let data_dir = app_data_dir(&app)?;
    let app_handle = app.clone();
    let stop = Arc::new(AtomicBool::new(false));
    let stop_thread = stop.clone();
    let folders_for_thread = folders.clone();
    let excludes_for_thread = excludes.clone();
    let handle = std::thread::Builder::new()
        .name("shroud-auto-protect".into())
        .spawn(move || {
            let store = match Store::open(&data_dir) {
                Ok(store) => store,
                Err(error) => {
                    let _ = app_handle.emit(
                        "auto-protect",
                        AutoProtectEvent {
                            kind: "error".into(),
                            message: Some(error.to_string()),
                            report: None,
                        },
                    );
                    return;
                }
            };
            let options = SanitizeOptions {
                dry_run: false,
                backup,
                randomize_dates,
                remove_gps,
                remove_device,
            };
            let mut seen: BTreeMap<String, (u64, u128)> = BTreeMap::new();
            let existing = shroud_scanner::scan_paths(&folders_for_thread, &excludes_for_thread)
                .unwrap_or_default();
            for file in &existing {
                if let Some(fp) = fingerprint(&file.path) {
                    seen.insert(file.path.to_string_lossy().to_string(), fp);
                }
            }
            let _ = app_handle.emit(
                "auto-protect",
                AutoProtectEvent {
                    kind: "started".into(),
                    message: Some(format!(
                        "Auto Protect is watching {} folder(s); {} existing file(s) skipped.",
                        folders_for_thread.len(),
                        existing.len()
                    )),
                    report: None,
                },
            );

            let total = Duration::from_secs(interval);
            let step = Duration::from_millis(200);
            while !stop_thread.load(Ordering::SeqCst) {
                match shroud_scanner::scan_paths(&folders_for_thread, &excludes_for_thread) {
                    Ok(files) => {
                        for file in files {
                            if stop_thread.load(Ordering::SeqCst) {
                                break;
                            }
                            let key = file.path.to_string_lossy().to_string();
                            let before_fp = fingerprint(&file.path).unwrap_or((file.size, 0));
                            if seen.get(&key) == Some(&before_fp) {
                                continue;
                            }
                            let report = process_file(&file.path, &options, Some(&store));
                            let after_fp = fingerprint(&file.path).unwrap_or(before_fp);
                            seen.insert(key, after_fp);
                            if report.error.is_some() || report.changed {
                                let _ = app_handle.emit(
                                    "auto-protect",
                                    AutoProtectEvent {
                                        kind: "report".into(),
                                        message: None,
                                        report: Some(report),
                                    },
                                );
                            }
                        }
                    }
                    Err(error) => {
                        let _ = app_handle.emit(
                            "auto-protect",
                            AutoProtectEvent {
                                kind: "error".into(),
                                message: Some(error.to_string()),
                                report: None,
                            },
                        );
                    }
                }
                let mut waited = Duration::ZERO;
                while waited < total && !stop_thread.load(Ordering::SeqCst) {
                    std::thread::sleep(step);
                    waited += step;
                }
            }
            let _ = app_handle.emit(
                "auto-protect",
                AutoProtectEvent {
                    kind: "stopped".into(),
                    message: None,
                    report: None,
                },
            );
        })
        .map_err(|error| error.to_string())?;

    state
        .task
        .lock()
        .map_err(|_| "Auto Protect state is unavailable".to_string())?
        .replace((stop, handle));
    Ok(format!(
        "Auto Protect enabled for {} folder(s), every {}s",
        folders.len(),
        interval
    ))
}

#[tauri::command]
fn stop_auto_protect(state: tauri::State<'_, AutoProtectState>) -> Result<String, String> {
    let task = state
        .task
        .lock()
        .map_err(|_| "Auto Protect state is unavailable".to_string())?
        .take();
    if let Some((stop, handle)) = task {
        stop.store(true, Ordering::SeqCst);
        let _ = handle.join();
    }
    Ok("Auto Protect turned off".into())
}

pub fn run() {
    tauri::Builder::default()
        .manage(AutoProtectState::default())
        .invoke_handler(tauri::generate_handler![
            scan_paths,
            inspect_file,
            sanitize_files,
            verify_file,
            restore_backup,
            detect_path_format,
            inspect_preview,
            start_auto_protect,
            stop_auto_protect
        ])
        .run(tauri::generate_context!())
        .expect("error while running Shroud");
}
