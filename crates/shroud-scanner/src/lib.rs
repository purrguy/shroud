use serde::{Deserialize, Serialize};
use shroud_common::{Format, Result, ShroudError, detect_format_bytes, wildcard_match};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScannedFile {
    pub path: PathBuf,
    pub size: u64,
    pub format: Format,
}

fn excluded(path: &Path, excludes: &[String]) -> bool {
    let full = path.to_string_lossy();
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy())
        .unwrap_or_default();
    excludes
        .iter()
        .any(|pattern| wildcard_match(pattern, &full) || wildcard_match(pattern, &name))
}

fn visit(path: &Path, out: &mut Vec<ScannedFile>, excludes: &[String], depth: usize) -> Result<()> {
    if depth > 128 {
        return Ok(());
    }
    let metadata = fs::symlink_metadata(path)?;
    if metadata.file_type().is_symlink() {
        return Ok(());
    }
    if metadata.is_dir() {
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy())
            .unwrap_or_default();
        if matches!(
            name.as_ref(),
            ".git" | "target" | "node_modules" | ".shroud-backups" | ".shroud-tmp"
        ) || excluded(path, excludes)
        {
            return Ok(());
        }
        let mut entries = Vec::new();
        for entry in fs::read_dir(path)? {
            entries.push(entry?.path());
        }
        entries.sort();
        for child in entries {
            visit(&child, out, excludes, depth + 1)?;
        }
    } else if metadata.is_file() {
        if excluded(path, excludes) {
            return Ok(());
        }
        let mut file = fs::File::open(path)?;
        let mut head = [0u8; 128];
        let read = file.read(&mut head)?;
        let format = detect_format_bytes(&head[..read]);
        if format.is_known() {
            out.push(ScannedFile {
                path: path.to_path_buf(),
                size: metadata.len(),
                format,
            });
        }
    }
    Ok(())
}

pub fn scan_paths(paths: &[PathBuf], excludes: &[String]) -> Result<Vec<ScannedFile>> {
    let mut out = Vec::new();
    for path in paths {
        if !path.exists() {
            return Err(ShroudError::NotFound(format!(
                "path does not exist: {}",
                path.display()
            )));
        }
        visit(path, &mut out, excludes, 0)?;
    }
    out.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(out)
}
