use clap::{Parser, Subcommand};
use serde::{Deserialize, Serialize};
use serde_json::json;
use shroud_common::{Result, ShroudError, detect_format_bytes};
use shroud_core::{FileReport, SanitizeOptions, process_file, restore_backup, verify_single_file};
use shroud_scanner::scan_paths;
use shroud_store::Store;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::exit;
use std::time::{Duration, UNIX_EPOCH};

#[derive(Parser)]
#[command(
    name = "shroud",
    version,
    about = "Shroud — metadata out. Pixels intact."
)]
struct Cli {
    #[arg(long, global = true, value_name = "DIR")]
    data_dir: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Recursively find supported media files.
    Scan {
        #[arg(required = true)]
        paths: Vec<PathBuf>,
        #[arg(long)]
        json: bool,
        #[arg(long = "exclude")]
        exclude: Vec<String>,
    },
    /// Inspect embedded container metadata without changing the file.
    Inspect {
        file: PathBuf,
        #[arg(long)]
        json: bool,
    },
    /// Strip metadata in place with atomic verification.
    Sanitize {
        #[arg(required = true)]
        paths: Vec<PathBuf>,
        #[arg(long)]
        dry_run: bool,
        #[arg(long)]
        json: bool,
        #[arg(long)]
        backup: bool,
        #[arg(long = "exclude")]
        exclude: Vec<String>,
        #[arg(long)]
        randomize_dates: bool,
        #[arg(long)]
        remove_gps: bool,
        #[arg(long)]
        remove_device: bool,
    },
    /// Sanitize a large batch with resumable JSON state.
    Batch {
        #[arg(required = true)]
        paths: Vec<PathBuf>,
        #[arg(long)]
        state: Option<PathBuf>,
        #[arg(long)]
        json: bool,
        #[arg(long)]
        backup: bool,
        #[arg(long)]
        dry_run: bool,
        #[arg(long = "exclude")]
        exclude: Vec<String>,
        #[arg(long)]
        randomize_dates: bool,
        #[arg(long)]
        remove_gps: bool,
        #[arg(long)]
        remove_device: bool,
    },
    /// Compute hashes/stream signatures and inspect a file.
    Verify {
        file: PathBuf,
        #[arg(long)]
        json: bool,
    },
    /// Restore a file from a SHA-256-keyed backup.
    Restore {
        sha256: String,
        #[arg(long)]
        to: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
    /// Watch folders and sanitize newly added/changed media (for auto-start use).
    Watch {
        #[arg(required = true)]
        paths: Vec<PathBuf>,
        #[arg(long, default_value_t = 30)]
        interval: u64,
        /// Run one scan cycle and exit (handy for testing / scheduled tasks).
        #[arg(long)]
        once: bool,
        #[arg(long)]
        backup: bool,
        #[arg(long)]
        dry_run: bool,
        #[arg(long = "exclude")]
        exclude: Vec<String>,
        #[arg(long)]
        randomize_dates: bool,
        #[arg(long)]
        remove_gps: bool,
        #[arg(long)]
        remove_device: bool,
    },
}

fn default_data_dir() -> PathBuf {
    if let Ok(value) = std::env::var("SHROUD_DATA_DIR")
        && !value.trim().is_empty()
    {
        return PathBuf::from(value);
    }
    if let Ok(value) = std::env::var("XDG_DATA_HOME")
        && !value.trim().is_empty()
    {
        return PathBuf::from(value).join("shroud");
    }
    if let Ok(home) = std::env::var("HOME") {
        return PathBuf::from(home).join(".local/share/shroud");
    }
    PathBuf::from(".shroud-data")
}

fn resolve_data_dir(cli: &Cli) -> PathBuf {
    cli.data_dir.clone().unwrap_or_else(default_data_dir)
}

fn print_report_line(report: &FileReport) {
    if let Some(error) = &report.error {
        println!("FAIL\t{}\t{error}", report.path);
        return;
    }
    if !report.changed {
        println!("UNCHANGED\t{}\tno metadata removed", report.path);
        return;
    }
    let mode = if report.dry_run { "DRY-RUN" } else { "OK" };
    println!(
        "{mode}\t{}\tremoved {} item(s){}",
        report.path,
        report.removed.len(),
        report
            .backup_sha256
            .as_ref()
            .map(|sha| format!("\tbackup={sha}"))
            .unwrap_or_default()
    );
}

fn summarize(reports: &[FileReport]) -> serde_json::Value {
    let changed = reports.iter().filter(|r| r.ok() && r.changed).count();
    let unchanged = reports.iter().filter(|r| r.ok() && !r.changed).count();
    let errors = reports.iter().filter(|r| !r.ok()).count();
    json!({
        "total": reports.len(),
        "changed": changed,
        "unchanged": unchanged,
        "errors": errors
    })
}

fn exit_code_from_reports(reports: &[FileReport]) -> i32 {
    let errors = reports.iter().filter(|r| !r.ok()).count();
    let successes = reports.len() - errors;
    if errors == 0 {
        0
    } else if successes > 0 {
        1
    } else {
        2
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct BatchState {
    completed: BTreeMap<String, serde_json::Value>,
}

fn write_state(path: &Path, state: &BatchState) -> Result<()> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    if !parent.as_os_str().is_empty() {
        std::fs::create_dir_all(parent)?;
    }
    let temp = parent.join(format!(
        ".{}.tmp-{}",
        path.file_name()
            .and_then(|value| value.to_str())
            .unwrap_or("batch-state"),
        std::process::id()
    ));
    let body =
        serde_json::to_vec_pretty(state).map_err(|error| ShroudError::Store(error.to_string()))?;
    std::fs::write(&temp, body)?;
    std::fs::rename(&temp, path)?;
    Ok(())
}

fn run(cli: Cli) -> Result<i32> {
    let data_dir = resolve_data_dir(&cli);
    match cli.command {
        Command::Scan {
            paths,
            json: as_json,
            exclude,
        } => {
            let files = scan_paths(&paths, &exclude)?;
            if as_json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&files)
                        .map_err(|error| ShroudError::Usage(error.to_string()))?
                );
            } else {
                for file in &files {
                    println!("{}\t{}\t{}", file.size, file.format, file.path.display());
                }
                println!("{} file(s)", files.len());
            }
            Ok(0)
        }
        Command::Inspect {
            file,
            json: as_json,
        } => {
            let data = std::fs::read(&file)?;
            let format = detect_format_bytes(&data);
            if !format.is_known() {
                return Err(ShroudError::Unsupported(format!(
                    "unknown format: {}",
                    file.display()
                )));
            }
            let entries = shroud_metadata::inspect(&data, format)?;
            if as_json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&json!({
                        "path": file.to_string_lossy(),
                        "format": format.as_str(),
                        "size": data.len(),
                        "metadata": entries
                    }))
                    .map_err(|error| ShroudError::Usage(error.to_string()))?
                );
            } else {
                println!("{} ({}, {} bytes)", file.display(), format, data.len());
                if entries.is_empty() {
                    println!("no metadata found");
                } else {
                    for entry in &entries {
                        println!(
                            "{}\t{}\t{}\t{} bytes{}",
                            entry.kind,
                            entry.name,
                            entry.detail,
                            entry.bytes,
                            if entry.strippable {
                                " [strippable]"
                            } else {
                                " [preserved]"
                            }
                        );
                    }
                }
            }
            Ok(0)
        }
        Command::Sanitize {
            paths,
            dry_run,
            json: as_json,
            backup,
            exclude,
            randomize_dates,
            remove_gps,
            remove_device,
        } => {
            let files = scan_paths(&paths, &exclude)?;
            let store = Store::open(&data_dir)?;
            let options = SanitizeOptions {
                dry_run,
                backup,
                randomize_dates,
                remove_gps,
                remove_device,
            };
            let mut reports = Vec::new();
            for file in files {
                let report = process_file(&file.path, &options, Some(&store));
                if !as_json {
                    print_report_line(&report);
                }
                reports.push(report);
            }
            if as_json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&json!({
                        "results": reports,
                        "summary": summarize(&reports),
                        "dry_run": dry_run
                    }))
                    .map_err(|error| ShroudError::Usage(error.to_string()))?
                );
            } else {
                let summary = summarize(&reports);
                println!(
                    "total={} changed={} unchanged={} errors={}",
                    summary["total"], summary["changed"], summary["unchanged"], summary["errors"]
                );
            }
            Ok(exit_code_from_reports(&reports))
        }
        Command::Batch {
            paths,
            state,
            json: as_json,
            backup,
            dry_run,
            exclude,
            randomize_dates,
            remove_gps,
            remove_device,
        } => {
            let files = scan_paths(&paths, &exclude)?;
            let store = Store::open(&data_dir)?;
            let state_path = state.unwrap_or_else(|| data_dir.join("batch-state.json"));
            let mut batch_state = if state_path.exists() {
                let bytes = std::fs::read(&state_path)?;
                serde_json::from_slice::<BatchState>(&bytes).unwrap_or_default()
            } else {
                BatchState::default()
            };
            let options = SanitizeOptions {
                dry_run,
                backup,
                randomize_dates,
                remove_gps,
                remove_device,
            };
            let mut reports = Vec::new();
            let mut skipped = 0usize;
            for file in files {
                let key = file.path.to_string_lossy().to_string();
                if batch_state.completed.contains_key(&key) {
                    skipped += 1;
                    continue;
                }
                let report = process_file(&file.path, &options, Some(&store));
                if !as_json {
                    print_report_line(&report);
                }
                if report.ok() && !dry_run {
                    batch_state.completed.insert(
                        key,
                        json!({
                            "changed": report.changed,
                            "before_sha256": report.before.as_ref().map(|p| p.file_sha256.clone()),
                            "after_sha256": report.after.as_ref().map(|p| p.file_sha256.clone())
                        }),
                    );
                    write_state(&state_path, &batch_state)?;
                }
                reports.push(report);
            }
            if as_json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&json!({
                        "results": reports,
                        "skipped": skipped,
                        "state": state_path.to_string_lossy(),
                        "summary": summarize(&reports),
                        "dry_run": dry_run
                    }))
                    .map_err(|error| ShroudError::Usage(error.to_string()))?
                );
            } else {
                let summary = summarize(&reports);
                println!(
                    "total={} skipped={} changed={} unchanged={} errors={} state={}",
                    summary["total"],
                    skipped,
                    summary["changed"],
                    summary["unchanged"],
                    summary["errors"],
                    state_path.display()
                );
            }
            Ok(exit_code_from_reports(&reports))
        }
        Command::Verify {
            file,
            json: as_json,
        } => {
            let report = verify_single_file(&file)?;
            if as_json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&report)
                        .map_err(|error| ShroudError::Usage(error.to_string()))?
                );
            } else {
                println!("{} ({}, {} bytes)", report.path, report.format, report.size);
                println!("file_sha256: {}", report.probe.file_sha256);
                if let Some(hash) = &report.probe.pixel_sha256 {
                    println!("pixel_sha256: {hash}");
                }
                if let Some(hash) = &report.probe.icc_sha256 {
                    println!("icc_sha256: {hash}");
                }
                if let Some(orientation) = report.probe.orientation {
                    println!("orientation: {orientation}");
                }
                if let Some(video) = &report.probe.video {
                    println!(
                        "video: {} stream(s), format={}, packet_hash={}",
                        video.streams.len(),
                        video.format_name,
                        video.packet_hash.as_deref().unwrap_or("none")
                    );
                }
                println!("metadata entries: {}", report.metadata.len());
                for entry in &report.metadata {
                    println!(
                        "{}\t{}\t{}\t{} bytes{}",
                        entry.kind,
                        entry.name,
                        entry.detail,
                        entry.bytes,
                        if entry.strippable {
                            " [strippable]"
                        } else {
                            " [preserved]"
                        }
                    );
                }
            }
            Ok(0)
        }
        Command::Restore {
            sha256,
            to,
            json: as_json,
        } => {
            let store = Store::open(&data_dir)?;
            let report = restore_backup(&store, &sha256, to.as_deref())?;
            if as_json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&report)
                        .map_err(|error| ShroudError::Usage(error.to_string()))?
                );
            } else {
                println!("restored {} bytes to {}", report.size, report.restored_to);
            }
            Ok(0)
        }
        Command::Watch {
            paths,
            interval,
            once,
            backup,
            dry_run,
            exclude,
            randomize_dates,
            remove_gps,
            remove_device,
        } => {
            let store = Store::open(&data_dir)?;
            let options = SanitizeOptions {
                dry_run,
                backup,
                randomize_dates,
                remove_gps,
                remove_device,
            };
            let mut seen: BTreeMap<String, (u64, u128)> = BTreeMap::new();
            loop {
                let files = scan_paths(&paths, &exclude)?;
                let mut had_error = false;
                for file in files {
                    let key = file.path.to_string_lossy().to_string();
                    let fingerprint = std::fs::metadata(&file.path)
                        .ok()
                        .and_then(|meta| {
                            meta.modified()
                                .ok()
                                .and_then(|modified| modified.duration_since(UNIX_EPOCH).ok())
                                .map(|duration| (meta.len(), duration.as_nanos()))
                        })
                        .unwrap_or((file.size, 0));
                    if seen.get(&key) == Some(&fingerprint) {
                        continue;
                    }
                    let report = process_file(&file.path, &options, Some(&store));
                    if !report.ok() {
                        had_error = true;
                    }
                    print_report_line(&report);
                    let after = std::fs::metadata(&file.path)
                        .ok()
                        .and_then(|meta| {
                            meta.modified()
                                .ok()
                                .and_then(|modified| modified.duration_since(UNIX_EPOCH).ok())
                                .map(|duration| (meta.len(), duration.as_nanos()))
                        })
                        .unwrap_or(fingerprint);
                    seen.insert(key, after);
                }
                if once {
                    return Ok(if had_error { 1 } else { 0 });
                }
                std::thread::sleep(Duration::from_secs(interval.max(1)));
            }
        }
    }
}

fn main() {
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(error) => {
            let code = if error.use_stderr() {
                let _ = error.print();
                3
            } else {
                let _ = error.print();
                0
            };
            exit(code);
        }
    };
    match run(cli) {
        Ok(code) => exit(code),
        Err(error) => {
            eprintln!("shroud: {error}");
            let code = if matches!(error, ShroudError::Usage(_)) {
                3
            } else {
                2
            };
            exit(code);
        }
    }
}
