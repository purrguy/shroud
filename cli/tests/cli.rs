use image::{ImageFormat, RgbaImage};
use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static COUNTER: AtomicU64 = AtomicU64::new(0);

struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let count = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "shroud-cli-{label}-{}-{nanos}-{count}",
            std::process::id()
        ));
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for byte in data {
        crc ^= *byte as u32;
        for _ in 0..8 {
            let mask = if crc & 1 != 0 { 0xEDB8_8320 } else { 0 };
            crc = (crc >> 1) ^ mask;
        }
    }
    !crc
}

fn tiny_png_with_text() -> Vec<u8> {
    let mut image = RgbaImage::new(1, 1);
    image.put_pixel(0, 0, image::Rgba([10, 20, 30, 255]));
    let mut cursor = Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(image)
        .write_to(&mut cursor, ImageFormat::Png)
        .unwrap();
    let png = cursor.into_inner();
    let first_len = u32::from_be_bytes([png[8], png[9], png[10], png[11]]) as usize;
    let insert_at = 8 + 12 + first_len;
    let data = b"Author\0SECRET_BATCH";
    let mut chunk = Vec::new();
    chunk.extend_from_slice(&(data.len() as u32).to_be_bytes());
    chunk.extend_from_slice(b"tEXt");
    chunk.extend_from_slice(data);
    chunk.extend_from_slice(&crc32(&[b"tEXt".as_slice(), data].concat()).to_be_bytes());
    let mut out = Vec::new();
    out.extend_from_slice(&png[..insert_at]);
    out.extend_from_slice(&chunk);
    out.extend_from_slice(&png[insert_at..]);
    out
}

fn run_shroud(args: &[&str], data_dir: &Path) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_shroud"))
        .arg("--data-dir")
        .arg(data_dir)
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn usage_errors_exit_3() {
    let dir = TempDir::new("usage");
    let output = run_shroud(&["not-a-real-command"], &dir.0);
    assert_eq!(output.status.code(), Some(3));
    assert!(!output.stderr.is_empty());
}

#[test]
fn batch_handles_1000_files_resume_and_json_report() {
    let dir = TempDir::new("batch");
    let input = dir.0.join("input");
    let data = dir.0.join("data");
    fs::create_dir_all(&input).unwrap();
    let png = tiny_png_with_text();
    for index in 0..1000 {
        fs::write(input.join(format!("img-{index:04}.png")), &png).unwrap();
    }
    let state = dir.0.join("batch-state.json");
    let output = run_shroud(
        &[
            "batch",
            "--json",
            "--state",
            state.to_str().unwrap(),
            input.to_str().unwrap(),
        ],
        &data,
    );
    assert!(
        output.status.success(),
        "batch failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["summary"]["total"], 1000);
    assert_eq!(report["summary"]["changed"], 1000);
    assert_eq!(report["summary"]["errors"], 0);
    assert_eq!(report["skipped"], 0);
    let results = report["results"].as_array().unwrap();
    assert_eq!(results.len(), 1000);
    let state_value: serde_json::Value =
        serde_json::from_slice(&fs::read(&state).unwrap()).unwrap();
    assert_eq!(state_value["completed"].as_object().unwrap().len(), 1000);
    let first = fs::read(input.join("img-0000.png")).unwrap();
    assert!(
        !first
            .windows(b"SECRET_BATCH".len())
            .any(|w| w == b"SECRET_BATCH")
    );

    let resume = run_shroud(
        &[
            "batch",
            "--json",
            "--state",
            state.to_str().unwrap(),
            input.to_str().unwrap(),
        ],
        &data,
    );
    assert!(resume.status.success());
    let resume_report: serde_json::Value = serde_json::from_slice(&resume.stdout).unwrap();
    assert_eq!(resume_report["skipped"], 1000);
    assert_eq!(resume_report["summary"]["total"], 0);
    assert_eq!(resume_report["results"].as_array().unwrap().len(), 0);
}

#[test]
fn sanitize_and_inspect_json_exit_codes() {
    let dir = TempDir::new("cli");
    let input = dir.0.join("input");
    let data = dir.0.join("data");
    fs::create_dir_all(&input).unwrap();
    fs::write(input.join("good.png"), tiny_png_with_text()).unwrap();
    fs::write(input.join("broken.jpg"), [0xFF, 0xD8, 0xFF, 9, 0, 8, 1]).unwrap();
    let inspect = run_shroud(
        &[
            "inspect",
            input.join("good.png").to_str().unwrap(),
            "--json",
        ],
        &data,
    );
    assert!(inspect.status.success());
    let inspected: serde_json::Value = serde_json::from_slice(&inspect.stdout).unwrap();
    assert_eq!(inspected["format"], "png");
    assert_eq!(inspected["metadata"].as_array().unwrap().len(), 1);

    let sanitize = run_shroud(&["sanitize", "--json", input.to_str().unwrap()], &data);
    assert_eq!(
        sanitize.status.code(),
        Some(1),
        "partial failure should exit 1"
    );
    let sanitized: serde_json::Value = serde_json::from_slice(&sanitize.stdout).unwrap();
    assert_eq!(sanitized["summary"]["total"], 2);
    assert_eq!(sanitized["summary"]["changed"], 1);
    assert_eq!(sanitized["summary"]["errors"], 1);
}
