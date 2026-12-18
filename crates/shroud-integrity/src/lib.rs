use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use shroud_common::{Format, Result, ShroudError};
use std::io::{Cursor, Read};
use std::path::Path;

fn to_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

pub fn sha256_hex_bytes(data: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(data);
    to_hex(&hasher.finalize())
}

pub fn sha256_hex_file(path: &Path) -> Result<String> {
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 1024 * 1024];
    loop {
        let read = file.read(&mut buf)?;
        if read == 0 {
            break;
        }
        hasher.update(&buf[..read]);
    }
    Ok(to_hex(&hasher.finalize()))
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct StreamSig {
    pub index: u32,
    pub codec_type: String,
    pub codec_name: String,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub pix_fmt: Option<String>,
    pub sample_rate: Option<String>,
    pub channels: Option<u32>,
    pub time_base: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct VideoProbe {
    pub format_name: String,
    pub streams: Vec<StreamSig>,
    pub packet_hash: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Probe {
    pub format: Format,
    pub file_sha256: String,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub pixel_sha256: Option<String>,
    pub icc_sha256: Option<String>,
    pub orientation: Option<u16>,
    pub structural_only: bool,
    #[serde(default)]
    pub video: Option<VideoProbe>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CheckResult {
    pub name: String,
    pub passed: bool,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VerificationReport {
    pub passed: bool,
    pub file_changed: bool,
    pub checks: Vec<CheckResult>,
    #[serde(default)]
    pub warnings: Vec<String>,
}

fn check(name: &str, passed: bool, detail: impl Into<String>) -> CheckResult {
    CheckResult {
        name: name.into(),
        passed,
        detail: detail.into(),
    }
}

pub fn probe_image_bytes(data: &[u8], format: Format) -> Result<Probe> {
    if !format.is_image() {
        return Err(ShroudError::Unsupported(format!(
            "not an image format: {format}"
        )));
    }
    let file_sha256 = sha256_hex_bytes(data);
    let icc_sha256 = shroud_image::extract_icc(data, format).map(|icc| sha256_hex_bytes(&icc));
    let orientation = shroud_image::extract_orientation(data, format);
    if format == Format::Heic {
        shroud_image::structural_check(data, format)?;
        return Ok(Probe {
            format,
            file_sha256,
            width: None,
            height: None,
            pixel_sha256: None,
            icc_sha256,
            orientation,
            structural_only: true,
            video: None,
        });
    }
    let image_format = match format {
        Format::Jpeg => image::ImageFormat::Jpeg,
        Format::Png => image::ImageFormat::Png,
        Format::Webp => image::ImageFormat::WebP,
        _ => unreachable!(),
    };
    let decoded = image::ImageReader::with_format(Cursor::new(data), image_format)
        .decode()
        .map_err(|error| ShroudError::InvalidFormat(format!("image decode failed: {error}")))?;
    let width = decoded.width();
    let height = decoded.height();
    let rgba = decoded.to_rgba8();
    let mut hasher = Sha256::new();
    hasher.update(width.to_le_bytes());
    hasher.update(height.to_le_bytes());
    hasher.update(rgba.as_raw());
    let pixel_sha256 = to_hex(&hasher.finalize());
    Ok(Probe {
        format,
        file_sha256,
        width: Some(width),
        height: Some(height),
        pixel_sha256: Some(pixel_sha256),
        icc_sha256,
        orientation,
        structural_only: false,
        video: None,
    })
}

#[cfg(feature = "ffmpeg")]
fn json_u32(value: &serde_json::Value) -> Option<u32> {
    value
        .as_u64()
        .and_then(|v| u32::try_from(v).ok())
        .or_else(|| value.as_str().and_then(|s| s.parse::<u32>().ok()))
}

#[cfg(feature = "ffmpeg")]
fn json_string(value: &serde_json::Value) -> Option<String> {
    value.as_str().map(|s| s.to_string())
}

#[cfg(feature = "ffmpeg")]
fn run_ffprobe(args: &[&str], path: &Path) -> std::result::Result<serde_json::Value, String> {
    let output = std::process::Command::new("ffprobe")
        .args(args)
        .arg(path)
        .output()
        .map_err(|e| e.to_string())?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_string());
    }
    serde_json::from_slice(&output.stdout).map_err(|e| e.to_string())
}

#[cfg(feature = "ffmpeg")]
fn probe_video_ffmpeg(path: &Path) -> Option<VideoProbe> {
    let info = match run_ffprobe(
        &[
            "-v",
            "error",
            "-print_format",
            "json",
            "-show_format",
            "-show_streams",
        ],
        path,
    ) {
        Ok(value) => value,
        Err(_) => return None,
    };
    let format_name = info
        .get("format")
        .and_then(|f| f.get("format_name"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let mut streams = Vec::new();
    if let Some(array) = info.get("streams").and_then(|s| s.as_array()) {
        for stream in array {
            let codec_type =
                json_string(stream.get("codec_type").unwrap_or(&serde_json::Value::Null))
                    .unwrap_or_default();
            if codec_type == "attachment" {
                continue;
            }
            streams.push(StreamSig {
                index: json_u32(stream.get("index").unwrap_or(&serde_json::Value::Null))
                    .unwrap_or(streams.len() as u32),
                codec_type,
                codec_name: json_string(
                    stream.get("codec_name").unwrap_or(&serde_json::Value::Null),
                )
                .unwrap_or_default(),
                width: stream.get("width").and_then(json_u32),
                height: stream.get("height").and_then(json_u32),
                pix_fmt: stream.get("pix_fmt").and_then(json_string),
                sample_rate: stream.get("sample_rate").and_then(json_string),
                channels: stream.get("channels").and_then(json_u32),
                time_base: stream.get("time_base").and_then(json_string),
            });
        }
    }
    let packet_hash = run_ffprobe(
        &[
            "-v",
            "error",
            "-print_format",
            "json",
            "-show_packets",
            "-show_data_hash",
            "sha256",
            "-show_entries",
            "packet=stream_index,data_hash",
        ],
        path,
    )
    .ok()
    .and_then(|value| {
        let packets = value.get("packets")?.as_array()?;
        if packets.is_empty() {
            return None;
        }
        let mut hasher = Sha256::new();
        let mut any = false;
        for packet in packets {
            let stream_index = json_u32(
                packet
                    .get("stream_index")
                    .unwrap_or(&serde_json::Value::Null),
            )
            .unwrap_or(0);
            let hash = packet
                .get("data_hash")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            if !hash.is_empty() {
                any = true;
            }
            hasher.update(stream_index.to_le_bytes());
            hasher.update(hash.as_bytes());
            hasher.update(b"\n");
        }
        if any {
            Some(to_hex(&hasher.finalize()))
        } else {
            None
        }
    });
    Some(VideoProbe {
        format_name,
        streams,
        packet_hash,
    })
}

#[cfg(not(feature = "ffmpeg"))]
fn probe_video_ffmpeg(_path: &Path) -> Option<VideoProbe> {
    None
}

pub fn probe_video_file(path: &Path, format: Format) -> Result<Probe> {
    if !format.is_video() {
        return Err(ShroudError::Unsupported(format!(
            "not a video format: {format}"
        )));
    }
    let data = std::fs::read(path)?;
    let file_sha256 = sha256_hex_bytes(&data);
    shroud_video::structural_check(&data, format)?;
    let video = probe_video_ffmpeg(path);
    Ok(Probe {
        format,
        file_sha256,
        width: None,
        height: None,
        pixel_sha256: None,
        icc_sha256: None,
        orientation: None,
        structural_only: true,
        video,
    })
}

pub fn probe_file(path: &Path, format: Format) -> Result<Probe> {
    if format.is_image() {
        let data = std::fs::read(path)?;
        probe_image_bytes(&data, format)
    } else if format.is_video() {
        probe_video_file(path, format)
    } else {
        Err(ShroudError::Unsupported(format!(
            "unsupported format: {format}"
        )))
    }
}

pub fn verify_probes(before: &Probe, after: &Probe) -> Result<VerificationReport> {
    let mut checks = Vec::new();
    let mut warnings = Vec::new();
    let file_changed = before.file_sha256 != after.file_sha256;

    if before.structural_only {
        let ok = shroud_metadata_structural_check(before, after);
        checks.push(check(
            "structural",
            ok,
            if before.format == Format::Heic {
                "structural verification only (HEIC pixel decode not used)"
            } else {
                "structural and stream verification"
            },
        ));
    } else {
        let pixel_ok = before.pixel_sha256.is_some() && before.pixel_sha256 == after.pixel_sha256;
        checks.push(check(
            "pixel_sha256",
            pixel_ok,
            if pixel_ok {
                "decoded pixel hash matches 100%"
            } else {
                "decoded pixel hash differs"
            },
        ));
        let dims_ok = before.width == after.width && before.height == after.height;
        checks.push(check(
            "dimensions",
            dims_ok,
            format!(
                "{}x{} -> {:?}x{:?}",
                before.width.unwrap_or(0),
                before.height.unwrap_or(0),
                after.width,
                after.height
            ),
        ));
    }

    let icc_ok = before.icc_sha256 == after.icc_sha256;
    checks.push(check(
        "icc_profile",
        icc_ok,
        if before.icc_sha256.is_some() {
            "ICC profile hash matches"
        } else {
            "no embedded ICC profile"
        },
    ));

    let orientation_ok = before.orientation.unwrap_or(1) == after.orientation.unwrap_or(1);
    if !orientation_ok && after.orientation.is_none() {
        warnings.push(format!(
            "orientation metadata removed (was {}, now default 1)",
            before.orientation.unwrap_or(1)
        ));
    }
    let orientation_check_ok = orientation_ok || after.orientation.is_none();
    checks.push(check(
        "orientation",
        orientation_check_ok,
        if orientation_ok {
            format!("{:?} -> {:?}", before.orientation, after.orientation)
        } else if after.orientation.is_none() {
            format!(
                "orientation metadata removed (was {}); pixels unchanged",
                before.orientation.unwrap_or(1)
            )
        } else {
            format!(
                "orientation changed from {} to {}",
                before.orientation.unwrap_or(1),
                after.orientation.unwrap_or(1)
            )
        },
    ));

    if before.format.is_video() {
        match (&before.video, &after.video) {
            (Some(b), Some(a)) => {
                let streams_ok = b.streams == a.streams;
                checks.push(check(
                    "video_streams",
                    streams_ok,
                    "ffprobe stream signatures match",
                ));
                if let (Some(bh), Some(ah)) = (&b.packet_hash, &a.packet_hash) {
                    checks.push(check(
                        "video_packets",
                        bh == ah,
                        "packet payload SHA-256 sequence matches",
                    ));
                } else if b.packet_hash.is_some() != a.packet_hash.is_some() {
                    checks.push(check(
                        "video_packets",
                        false,
                        "packet payload hash availability changed",
                    ));
                } else {
                    warnings.push("ffprobe packet data hashes unavailable".into());
                }
            }
            (None, None) => {
                warnings.push("ffprobe unavailable; structural verification only".into());
            }
            _ => {
                checks.push(check(
                    "video_ffprobe",
                    false,
                    "ffprobe availability changed between probes",
                ));
            }
        }
    }

    let passed = checks.iter().all(|c| c.passed);
    Ok(VerificationReport {
        passed,
        file_changed,
        checks,
        warnings,
    })
}

fn shroud_metadata_structural_check(before: &Probe, after: &Probe) -> bool {
    if before.format.is_video() {
        return match (&before.video, &after.video) {
            (Some(b), Some(a)) => b.streams == a.streams,
            (None, None) => true,
            _ => false,
        };
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hashes_are_stable() {
        assert_eq!(
            sha256_hex_bytes(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }
}
