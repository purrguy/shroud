use serde::{Deserialize, Serialize};
use std::fmt;
use std::io::Read;
use std::path::Path;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum ShroudError {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("invalid media: {0}")]
    InvalidFormat(String),
    #[error("unsupported format: {0}")]
    Unsupported(String),
    #[error("verification failed: {0}")]
    Verification(String),
    #[error("store error: {0}")]
    Store(String),
    #[error("not found: {0}")]
    NotFound(String),
    #[error("usage error: {0}")]
    Usage(String),
}

pub type Result<T> = std::result::Result<T, ShroudError>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Format {
    Jpeg,
    Png,
    Webp,
    Heic,
    Mp4,
    Mov,
    Mkv,
    #[serde(rename = "webm")]
    WebM,
    Unknown,
}

impl Format {
    pub fn as_str(self) -> &'static str {
        match self {
            Format::Jpeg => "jpeg",
            Format::Png => "png",
            Format::Webp => "webp",
            Format::Heic => "heic",
            Format::Mp4 => "mp4",
            Format::Mov => "mov",
            Format::Mkv => "mkv",
            Format::WebM => "webm",
            Format::Unknown => "unknown",
        }
    }

    pub fn is_image(self) -> bool {
        matches!(
            self,
            Format::Jpeg | Format::Png | Format::Webp | Format::Heic
        )
    }

    pub fn is_video(self) -> bool {
        matches!(self, Format::Mp4 | Format::Mov | Format::Mkv | Format::WebM)
    }

    pub fn is_known(self) -> bool {
        self != Format::Unknown
    }
}

impl fmt::Display for Format {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

pub fn detect_format_bytes(data: &[u8]) -> Format {
    if data.len() >= 3 && data[0] == 0xFF && data[1] == 0xD8 && data[2] == 0xFF {
        return Format::Jpeg;
    }
    if data.len() >= 8 && &data[..8] == b"\x89PNG\r\n\x1a\n" {
        return Format::Png;
    }
    if data.len() >= 12 && &data[..4] == b"RIFF" && &data[8..12] == b"WEBP" {
        return Format::Webp;
    }
    if data.len() >= 12 && &data[4..8] == b"ftyp" {
        let brand = &data[8..12];
        match brand {
            b"qt  " => return Format::Mov,
            b"heic" | b"heix" | b"hevc" | b"hevx" | b"heim" | b"heis" | b"hevm" | b"hevs"
            | b"mif1" | b"msf1" => return Format::Heic,
            _ => return Format::Mp4,
        }
    }
    if data.len() >= 4 && &data[..4] == b"\x1a\x45\xdf\xa3" {
        let head = &data[..data.len().min(128)];
        if head.windows(b"webm".len()).any(|window| window == b"webm") {
            return Format::WebM;
        }
        if head
            .windows(b"matroska".len())
            .any(|window| window == b"matroska")
        {
            return Format::Mkv;
        }
        return Format::Mkv;
    }
    Format::Unknown
}

pub fn detect_format_file(path: &Path) -> Result<Format> {
    let mut file = std::fs::File::open(path)?;
    let mut buf = [0u8; 128];
    let read = file.read(&mut buf)?;
    Ok(detect_format_bytes(&buf[..read]))
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MetadataEntry {
    pub kind: String,
    pub name: String,
    #[serde(default)]
    pub detail: String,
    pub bytes: u64,
    pub strippable: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StripOutcome {
    pub bytes: Vec<u8>,
    pub removed: Vec<String>,
    #[serde(default)]
    pub notes: Vec<String>,
}

/// A simple wildcard matcher supporting `*` and `?` without extra dependencies.
pub fn wildcard_match(pattern: &str, text: &str) -> bool {
    let pattern = pattern.replace('\\', "/");
    let text = text.replace('\\', "/");
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let mut dp = vec![vec![false; t.len() + 1]; p.len() + 1];
    dp[0][0] = true;
    for i in 1..=p.len() {
        if p[i - 1] == '*' {
            dp[i][0] = dp[i - 1][0];
        }
    }
    for i in 1..=p.len() {
        for j in 1..=t.len() {
            dp[i][j] = match p[i - 1] {
                '*' => dp[i - 1][j] || dp[i][j - 1],
                '?' => dp[i - 1][j - 1],
                ch => ch == t[j - 1] && dp[i - 1][j - 1],
            };
        }
    }
    dp[p.len()][t.len()]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_common_magic() {
        assert_eq!(detect_format_bytes(&[0xFF, 0xD8, 0xFF, 0xE0]), Format::Jpeg);
        assert_eq!(detect_format_bytes(b"\x89PNG\r\n\x1a\nrest"), Format::Png);
        assert_eq!(
            detect_format_bytes(b"RIFF\x00\x00\x00\x00WEBP"),
            Format::Webp
        );
        assert_eq!(detect_format_bytes(b"hello"), Format::Unknown);
    }

    #[test]
    fn wildcard_matching() {
        assert!(wildcard_match("*.jpg", "photo.jpg"));
        assert!(wildcard_match("**/secret/*", "a/secret/file.png"));
        assert!(!wildcard_match("*.jpg", "photo.png"));
        assert!(wildcard_match("a?c", "abc"));
    }
}
