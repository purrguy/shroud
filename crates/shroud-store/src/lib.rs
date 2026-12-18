use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use shroud_common::{Result, ShroudError};
use std::fmt::Display;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

fn store_err(error: impl Display) -> ShroudError {
    ShroudError::Store(error.to_string())
}

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HistoryRecord {
    pub timestamp: i64,
    pub action: String,
    pub path: String,
    pub format: String,
    pub changed: bool,
    pub removed_count: i64,
    pub before_sha256: Option<String>,
    pub after_sha256: Option<String>,
    pub backup_sha256: Option<String>,
    pub details: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupRecord {
    pub sha256: String,
    pub backup_path: String,
    pub original_path: String,
    pub created_at: i64,
    pub size: i64,
}

pub struct Store {
    conn: Connection,
    data_dir: PathBuf,
    backup_dir: PathBuf,
}

impl Store {
    pub fn open(data_dir: &Path) -> Result<Self> {
        std::fs::create_dir_all(data_dir)?;
        let backup_dir = data_dir.join("backups");
        std::fs::create_dir_all(&backup_dir)?;
        let conn = Connection::open(data_dir.join("shroud.db")).map_err(store_err)?;
        conn.execute_batch(
            "PRAGMA journal_mode=WAL;
             PRAGMA foreign_keys=ON;
             CREATE TABLE IF NOT EXISTS history (
               id INTEGER PRIMARY KEY AUTOINCREMENT,
               timestamp INTEGER NOT NULL,
               action TEXT NOT NULL,
               path TEXT NOT NULL,
               format TEXT NOT NULL,
               changed INTEGER NOT NULL,
               removed_count INTEGER NOT NULL DEFAULT 0,
               before_sha256 TEXT,
               after_sha256 TEXT,
               backup_sha256 TEXT,
               details TEXT NOT NULL DEFAULT ''
             );
             CREATE TABLE IF NOT EXISTS backups (
               sha256 TEXT PRIMARY KEY,
               backup_path TEXT NOT NULL,
               original_path TEXT NOT NULL,
               created_at INTEGER NOT NULL,
               size INTEGER NOT NULL
             );
             CREATE TABLE IF NOT EXISTS original_timestamps (
               path TEXT PRIMARY KEY,
               accessed_secs INTEGER,
               modified_secs INTEGER,
               saved_at INTEGER NOT NULL
             );",
        )
        .map_err(store_err)?;
        Ok(Self {
            conn,
            data_dir: data_dir.to_path_buf(),
            backup_dir,
        })
    }

    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    pub fn backup_dir(&self) -> &Path {
        &self.backup_dir
    }

    pub fn backup_original(
        &self,
        original_path: &Path,
        data: &[u8],
        sha256: &str,
    ) -> Result<PathBuf> {
        let dest = self.backup_dir.join(format!("{sha256}.orig"));
        if !dest.exists() {
            let temp = self
                .backup_dir
                .join(format!(".{sha256}.tmp-{}", std::process::id()));
            std::fs::write(&temp, data)?;
            if dest.exists() {
                std::fs::remove_file(&temp)?;
            } else {
                std::fs::rename(&temp, &dest)?;
            }
        }
        self.conn
            .execute(
                "INSERT OR REPLACE INTO backups
                 (sha256, backup_path, original_path, created_at, size)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![
                    sha256,
                    dest.to_string_lossy().to_string(),
                    original_path.to_string_lossy().to_string(),
                    now_secs(),
                    data.len() as i64
                ],
            )
            .map_err(store_err)?;
        Ok(dest)
    }

    pub fn record_history(&self, record: &HistoryRecord) -> Result<()> {
        self.conn
            .execute(
                "INSERT INTO history
                 (timestamp, action, path, format, changed, removed_count,
                  before_sha256, after_sha256, backup_sha256, details)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                params![
                    record.timestamp,
                    record.action,
                    record.path,
                    record.format,
                    record.changed as i64,
                    record.removed_count,
                    record.before_sha256,
                    record.after_sha256,
                    record.backup_sha256,
                    record.details
                ],
            )
            .map_err(store_err)?;
        Ok(())
    }

    pub fn append_log(&self, value: &serde_json::Value) -> Result<()> {
        let path = self.data_dir.join("history.jsonl");
        let mut file = OpenOptions::new().create(true).append(true).open(path)?;
        let line =
            serde_json::to_string(value).map_err(|error| ShroudError::Store(error.to_string()))?;
        writeln!(file, "{line}")?;
        Ok(())
    }

    pub fn get_backup(&self, sha256: &str) -> Result<Option<BackupRecord>> {
        let record = self
            .conn
            .query_row(
                "SELECT sha256, backup_path, original_path, created_at, size
                 FROM backups WHERE sha256 = ?1",
                params![sha256],
                |row| {
                    Ok(BackupRecord {
                        sha256: row.get(0)?,
                        backup_path: row.get(1)?,
                        original_path: row.get(2)?,
                        created_at: row.get(3)?,
                        size: row.get(4)?,
                    })
                },
            )
            .optional()
            .map_err(store_err)?;
        Ok(record)
    }
}
