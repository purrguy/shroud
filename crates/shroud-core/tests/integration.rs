use image::{DynamicImage, ImageFormat, RgbaImage};
use shroud_common::Format;
use shroud_core::{SanitizeOptions, process_file, restore_backup, verify_single_file};
use shroud_integrity::probe_image_bytes;
use shroud_store::Store;
use std::collections::HashSet;
use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let count = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "shroud-test-{label}-{}-{nanos}-{count}",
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

fn base_image(format: ImageFormat) -> Vec<u8> {
    let mut image = RgbaImage::new(32, 24);
    for (x, y, pixel) in image.enumerate_pixels_mut() {
        *pixel = image::Rgba([
            ((x * 7 + y * 3) % 256) as u8,
            ((x * 11 + y * 5) % 256) as u8,
            ((x * 13 + y * 17) % 256) as u8,
            255,
        ]);
    }
    let mut cursor = Cursor::new(Vec::new());
    DynamicImage::ImageRgba8(image)
        .write_to(&mut cursor, format)
        .unwrap();
    cursor.into_inner()
}

fn minimal_tiff_orientation(orientation: u16) -> Vec<u8> {
    let mut tiff = Vec::new();
    tiff.extend_from_slice(b"II");
    tiff.extend_from_slice(&42u16.to_le_bytes());
    tiff.extend_from_slice(&8u32.to_le_bytes());
    tiff.extend_from_slice(&1u16.to_le_bytes());
    tiff.extend_from_slice(&0x0112u16.to_le_bytes());
    tiff.extend_from_slice(&3u16.to_le_bytes());
    tiff.extend_from_slice(&1u32.to_le_bytes());
    tiff.extend_from_slice(&orientation.to_le_bytes());
    tiff.extend_from_slice(&[0, 0]);
    tiff.extend_from_slice(&0u32.to_le_bytes());
    tiff
}

fn jpeg_with_metadata() -> Vec<u8> {
    let jpeg = base_image(ImageFormat::Jpeg);
    let mut payload = b"Exif\0\0".to_vec();
    payload.extend_from_slice(&minimal_tiff_orientation(6));
    let mut app1 = vec![0xFF, 0xE1];
    app1.extend_from_slice(&((payload.len() + 2) as u16).to_be_bytes());
    app1.extend_from_slice(&payload);
    let comment = b"SECRET_JPEG_DEVICE";
    let mut com = vec![0xFF, 0xFE];
    com.extend_from_slice(&((comment.len() + 2) as u16).to_be_bytes());
    com.extend_from_slice(comment);
    let mut out = Vec::new();
    out.extend_from_slice(&jpeg[..2]);
    out.extend_from_slice(&app1);
    out.extend_from_slice(&com);
    out.extend_from_slice(&jpeg[2..]);
    out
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

fn png_chunk(typ: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(typ);
    out.extend_from_slice(data);
    out.extend_from_slice(&crc32(&[typ.as_slice(), data].concat()).to_be_bytes());
    out
}

fn png_with_metadata() -> Vec<u8> {
    let png = base_image(ImageFormat::Png);
    let first_len = u32::from_be_bytes([png[8], png[9], png[10], png[11]]) as usize;
    let insert_at = 8 + 12 + first_len;
    let text = png_chunk(b"tEXt", b"Author\0SECRET_PNG_PERSON");
    let exif = png_chunk(b"eXIf", &minimal_tiff_orientation(6));
    let mut out = Vec::new();
    out.extend_from_slice(&png[..insert_at]);
    out.extend_from_slice(&text);
    out.extend_from_slice(&exif);
    out.extend_from_slice(&png[insert_at..]);
    out
}

fn webp_chunk(fourcc: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(fourcc);
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out.extend_from_slice(data);
    if data.len() % 2 == 1 {
        out.push(0);
    }
    out
}

fn webp_with_metadata() -> Vec<u8> {
    let webp = base_image(ImageFormat::WebP);
    let mut payload = webp[8..].to_vec();
    let mut exif = b"Exif\0\0".to_vec();
    exif.extend_from_slice(&minimal_tiff_orientation(6));
    payload.extend_from_slice(&webp_chunk(b"EXIF", &exif));
    payload.extend_from_slice(&webp_chunk(b"XMP ", b"<xmp>SECRET_WEBP_XMP</xmp>"));
    let mut out = Vec::new();
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    out.extend_from_slice(&payload);
    out
}

fn boxed(typ: &[u8; 4], payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&((payload.len() + 8) as u32).to_be_bytes());
    out.extend_from_slice(typ);
    out.extend_from_slice(payload);
    out
}

fn full_box(version: u8, flags: u32, body: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    out.push(version);
    out.extend_from_slice(&flags.to_be_bytes()[1..]);
    out.extend_from_slice(body);
    out
}

fn infe_entry(id: u16, item_type: &[u8; 4], name: &str) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(&id.to_be_bytes());
    body.extend_from_slice(&0u16.to_be_bytes());
    body.extend_from_slice(item_type);
    body.extend_from_slice(name.as_bytes());
    body.push(0);
    if item_type == b"mime" {
        body.extend_from_slice(b"application/rdf+xml\0");
        body.push(0);
    }
    boxed(b"infe", &full_box(2, 0, &body))
}

fn synthetic_heic() -> (Vec<u8>, Vec<u8>) {
    let ftyp = boxed(b"ftyp", b"heic\0\0\0\0mif1heic");
    let iinf_children = [
        infe_entry(1, b"hvc1", "primary"),
        infe_entry(2, b"Exif", "exif"),
        infe_entry(3, b"mime", "xmp"),
    ]
    .concat();
    let mut iinf_body = Vec::new();
    iinf_body.extend_from_slice(&3u16.to_be_bytes());
    iinf_body.extend_from_slice(&iinf_children);
    let iinf = boxed(b"iinf", &full_box(0, 0, &iinf_body));

    let mut iloc_body = Vec::new();
    iloc_body.extend_from_slice(&[0x44, 0x00]);
    iloc_body.extend_from_slice(&3u16.to_be_bytes());
    for id in 1u16..=3 {
        iloc_body.extend_from_slice(&id.to_be_bytes());
        iloc_body.extend_from_slice(&0u16.to_be_bytes());
        iloc_body.extend_from_slice(&1u16.to_be_bytes());
        iloc_body.extend_from_slice(&0u32.to_be_bytes());
        iloc_body.extend_from_slice(&16u32.to_be_bytes());
    }
    let iloc = boxed(b"iloc", &full_box(0, 0, &iloc_body));
    let pitm = boxed(b"pitm", &full_box(0, 0, &1u16.to_be_bytes()));
    let mut ipma_body = Vec::new();
    ipma_body.extend_from_slice(&3u32.to_be_bytes());
    for id in 1u16..=3 {
        ipma_body.extend_from_slice(&id.to_be_bytes());
        ipma_body.push(0);
    }
    let ipma = boxed(b"ipma", &full_box(0, 0, &ipma_body));
    let ipco = boxed(b"ipco", &[]);
    let iprp = boxed(b"iprp", &[ipco, ipma].concat());
    let mut ref_body = Vec::new();
    ref_body.extend_from_slice(&1u16.to_be_bytes());
    ref_body.extend_from_slice(&1u16.to_be_bytes());
    ref_body.extend_from_slice(&2u16.to_be_bytes());
    let iref_child = boxed(b"cdsc", &ref_body);
    let iref = boxed(b"iref", &full_box(0, 0, &iref_child));

    let meta = boxed(
        b"meta",
        &[full_box(0, 0, &[]), pitm, iinf, iloc, iref, iprp].concat(),
    );
    let mdat = boxed(b"mdat", b"SECRET_PIXEL_PAYLOAD_123456");
    let file = [ftyp, meta, mdat.clone()].concat();
    (file, mdat)
}

fn write_file(dir: &Path, name: &str, data: &[u8]) -> PathBuf {
    let path = dir.join(name);
    fs::write(&path, data).unwrap();
    path
}

#[test]
fn jpeg_strips_metadata_and_keeps_pixels_and_orientation() {
    let dir = TempDir::new("jpeg");
    let original = jpeg_with_metadata();
    let path = write_file(&dir.0, "photo.jpg", &original);
    let before_probe = probe_image_bytes(&original, Format::Jpeg).unwrap();
    let meta_before = shroud_metadata::inspect(&original, Format::Jpeg).unwrap();
    assert!(
        meta_before
            .iter()
            .any(|entry| entry.detail.contains("EXIF"))
    );
    assert!(
        meta_before
            .iter()
            .any(|entry| entry.name.contains("comment"))
    );

    let store = Store::open(&dir.0.join("data")).unwrap();
    let report = process_file(
        &path,
        &SanitizeOptions {
            backup: true,
            ..Default::default()
        },
        Some(&store),
    );
    assert!(report.ok(), "{:?}", report.error);
    assert!(report.changed);
    assert!(report.verification.as_ref().unwrap().passed);
    assert!(report.backup_sha256.is_some());
    let stripped = fs::read(&path).unwrap();
    assert!(
        !stripped
            .windows(b"SECRET_JPEG_DEVICE".len())
            .any(|w| w == b"SECRET_JPEG_DEVICE")
    );
    let after_probe = probe_image_bytes(&stripped, Format::Jpeg).unwrap();
    assert_eq!(before_probe.pixel_sha256, after_probe.pixel_sha256);
    assert_eq!(before_probe.width, after_probe.width);
    assert_eq!(before_probe.height, after_probe.height);
    assert_eq!(after_probe.orientation, Some(6));
    assert_eq!(
        shroud_image::extract_orientation(&stripped, Format::Jpeg),
        Some(6)
    );
    let meta_after = shroud_metadata::inspect(&stripped, Format::Jpeg).unwrap();
    assert!(
        !meta_after
            .iter()
            .any(|entry| entry.name.contains("comment"))
    );

    let backup = store
        .get_backup(report.backup_sha256.as_ref().unwrap())
        .unwrap()
        .unwrap();
    let restored_path = dir.0.join("restored.jpg");
    let restored = restore_backup(&store, &backup.sha256, Some(&restored_path)).unwrap();
    assert_eq!(restored.size, original.len() as u64);
    assert_eq!(fs::read(&restored_path).unwrap(), original);
}

#[test]
fn png_and_webp_strip_metadata_with_pixel_match() {
    let dir = TempDir::new("images");
    for (name, format, data, secret, orientation_before) in [
        (
            "photo.png",
            Format::Png,
            png_with_metadata(),
            "SECRET_PNG_PERSON",
            Some(6),
        ),
        (
            "photo.webp",
            Format::Webp,
            webp_with_metadata(),
            "SECRET_WEBP_XMP",
            Some(6),
        ),
    ] {
        let path = write_file(&dir.0, name, &data);
        let before_probe = probe_image_bytes(&data, format).unwrap();
        assert_eq!(before_probe.orientation, orientation_before);
        let entries = shroud_metadata::inspect(&data, format).unwrap();
        assert!(entries.iter().any(|entry| entry.strippable));
        let report = process_file(&path, &SanitizeOptions::default(), None);
        assert!(report.ok(), "{name}: {:?}", report.error);
        assert!(report.changed);
        let verification = report.verification.as_ref().unwrap();
        assert!(verification.passed);
        let stripped = fs::read(&path).unwrap();
        assert!(
            !stripped
                .windows(secret.len())
                .any(|w| w == secret.as_bytes())
        );
        let after_probe = probe_image_bytes(&stripped, format).unwrap();
        assert_eq!(before_probe.pixel_sha256, after_probe.pixel_sha256);
        let entries_after = shroud_metadata::inspect(&stripped, format).unwrap();
        assert!(!entries_after.iter().any(|entry| entry.strippable));
    }
}

#[test]
fn heic_synthetic_metadata_items_removed_mdat_untouched() {
    let dir = TempDir::new("heic");
    let (original, mdat_raw) = synthetic_heic();
    assert_eq!(shroud_common::detect_format_bytes(&original), Format::Heic);
    let entries = shroud_metadata::inspect(&original, Format::Heic).unwrap();
    assert_eq!(entries.len(), 2, "{entries:?}");
    assert!(entries.iter().any(|entry| entry.detail.contains("EXIF")));
    assert!(entries.iter().any(|entry| entry.detail.contains("MIME")));
    shroud_image::structural_check(&original, Format::Heic).unwrap();

    let path = write_file(&dir.0, "photo.heic", &original);
    let report = process_file(&path, &SanitizeOptions::default(), None);
    assert!(report.ok(), "{:?}", report.error);
    assert!(report.changed);
    let stripped = fs::read(&path).unwrap();
    assert!(
        stripped
            .windows(mdat_raw.len())
            .any(|window| window == mdat_raw.as_slice())
    );
    assert!(
        shroud_metadata::inspect(&stripped, Format::Heic)
            .unwrap()
            .is_empty()
    );
    shroud_image::structural_check(&stripped, Format::Heic).unwrap();
}

fn run(cmd: &mut Command) -> bool {
    cmd.output()
        .map(|output| output.status.success())
        .unwrap_or(false)
}

fn ffmpeg_available() -> bool {
    run(Command::new("ffmpeg").arg("-version"))
}

fn ffprobe_clean(path: &Path) -> bool {
    Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-show_entries",
            "format=format_name,duration",
            "-of",
            "default=nw=1",
        ])
        .arg(path)
        .output()
        .map(|output| {
            output.status.success() && String::from_utf8_lossy(&output.stderr).trim().is_empty()
        })
        .unwrap_or(false)
}

#[test]
fn mp4_and_mkv_strip_metadata_and_preserve_streams() {
    if !ffmpeg_available() {
        eprintln!("skipping video test: ffmpeg not available");
        return;
    }
    let dir = TempDir::new("video");
    let mp4 = dir.0.join("clip.mp4");
    assert!(run(Command::new("ffmpeg")
        .args([
            "-y",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc=size=32x32:rate=5:duration=0.2",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:duration=0.2",
            "-c:v",
            "mpeg4",
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "aac",
            "-metadata",
            "title=SECRET_MP4_TITLE",
            "-metadata",
            "comment=SECRET_MP4_DEVICE",
            "-metadata",
            "location=+37.7749-122.4194/",
            "-movflags",
            "faststart",
        ])
        .arg(&mp4)));
    let mp4_entries = shroud_metadata::inspect(&fs::read(&mp4).unwrap(), Format::Mp4).unwrap();
    assert!(mp4_entries.iter().any(|entry| entry.strippable));
    let store = Store::open(&dir.0.join("data")).unwrap();
    let report = process_file(
        &mp4,
        &SanitizeOptions {
            backup: true,
            ..Default::default()
        },
        Some(&store),
    );
    assert!(report.ok(), "{:?}", report.error);
    assert!(report.changed);
    assert!(report.verification.as_ref().unwrap().passed);
    let stripped_mp4 = fs::read(&mp4).unwrap();
    assert!(
        !stripped_mp4
            .windows(b"SECRET_MP4_TITLE".len())
            .any(|w| w == b"SECRET_MP4_TITLE")
    );
    assert!(
        shroud_metadata::inspect(&stripped_mp4, Format::Mp4)
            .unwrap()
            .iter()
            .all(|entry| !entry.strippable)
    );
    if ffprobe_clean(&mp4) {
        // clean
    } else {
        panic!("ffprobe failed or reported errors for stripped MP4");
    }

    let attach = dir.0.join("attach.txt");
    fs::write(&attach, b"secret attachment").unwrap();
    let mkv = dir.0.join("clip.mkv");
    assert!(run(Command::new("ffmpeg")
        .args([
            "-y",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc=size=32x32:rate=5:duration=0.2",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:duration=0.2",
            "-c:v",
            "mpeg4",
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "aac",
            "-metadata",
            "title=SECRET_MKV_TITLE",
        ])
        .arg(&mkv)));
    let mkv2 = dir.0.join("clip_attach.mkv");
    assert!(run(Command::new("ffmpeg")
        .args(["-y", "-loglevel", "error", "-i"])
        .arg(&mkv)
        .args(["-map", "0", "-c", "copy", "-attach"])
        .arg(&attach)
        .args(["-metadata:s:t", "mimetype=text/plain"])
        .arg(&mkv2)));
    let entries = shroud_metadata::inspect(&fs::read(&mkv2).unwrap(), Format::Mkv).unwrap();
    assert!(entries.iter().any(|entry| entry.name == "Tags"));
    assert!(entries.iter().any(|entry| entry.name == "Attachments"));
    let report = process_file(&mkv2, &SanitizeOptions::default(), None);
    assert!(report.ok(), "{:?}", report.error);
    assert!(report.changed);
    assert!(report.verification.as_ref().unwrap().passed);
    let stripped_mkv = fs::read(&mkv2).unwrap();
    assert!(
        shroud_metadata::inspect(&stripped_mkv, Format::Mkv)
            .unwrap()
            .iter()
            .all(|entry| !entry.strippable)
    );
    if !ffprobe_clean(&mkv2) {
        panic!("ffprobe failed or reported errors for stripped MKV");
    }

    let verified = verify_single_file(&mp4).unwrap();
    assert_eq!(verified.format, "mp4");
    assert!(!verified.metadata.iter().any(|entry| entry.strippable));
}

#[test]
fn mov_and_webm_strip_metadata_and_preserve_streams() {
    if !ffmpeg_available() {
        eprintln!("skipping MOV/WebM test: ffmpeg not available");
        return;
    }
    let dir = TempDir::new("movwebm");
    let mov = dir.0.join("clip.mov");
    assert!(run(Command::new("ffmpeg")
        .args([
            "-y",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc=size=16x16:rate=5:duration=0.1",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:duration=0.1",
            "-c:v",
            "mpeg4",
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "aac",
            "-metadata",
            "title=SECRET_MOV_TITLE",
            "-f",
            "mov",
        ])
        .arg(&mov)));
    assert_eq!(
        shroud_common::detect_format_bytes(&fs::read(&mov).unwrap()),
        Format::Mov
    );
    let mov_report = process_file(&mov, &SanitizeOptions::default(), None);
    assert!(mov_report.ok(), "{:?}", mov_report.error);
    assert!(mov_report.changed);
    assert!(mov_report.verification.as_ref().unwrap().passed);
    assert!(
        !fs::read(&mov)
            .unwrap()
            .windows(b"SECRET_MOV_TITLE".len())
            .any(|window| window == b"SECRET_MOV_TITLE")
    );
    if !ffprobe_clean(&mov) {
        panic!("ffprobe failed for stripped MOV");
    }

    let webm = dir.0.join("clip.webm");
    assert!(run(Command::new("ffmpeg")
        .args([
            "-y",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc=size=16x16:rate=5:duration=0.1",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:duration=0.1",
            "-c:v",
            "libvpx",
            "-b:v",
            "50k",
            "-c:a",
            "libvorbis",
            "-metadata",
            "title=SECRET_WEBM_TITLE",
            "-f",
            "webm",
        ])
        .arg(&webm)));
    assert_eq!(
        shroud_common::detect_format_bytes(&fs::read(&webm).unwrap()),
        Format::WebM
    );
    let webm_report = process_file(&webm, &SanitizeOptions::default(), None);
    assert!(webm_report.ok(), "{:?}", webm_report.error);
    assert!(webm_report.changed);
    assert!(webm_report.verification.as_ref().unwrap().passed);
    assert!(
        !fs::read(&webm)
            .unwrap()
            .windows(b"SECRET_WEBM_TITLE".len())
            .any(|window| window == b"SECRET_WEBM_TITLE")
    );
    if !ffprobe_clean(&webm) {
        panic!("ffprobe failed for stripped WebM");
    }
}

#[test]
fn corrupt_input_fails_without_touching_original() {
    let dir = TempDir::new("corrupt");
    let corrupt = vec![0xFF, 0xD8, 0xFF, 9, 0x00, 0x08, 0x01, 0x02, 0x03];
    let path = write_file(&dir.0, "broken.jpg", &corrupt);
    let report = process_file(&path, &SanitizeOptions::default(), None);
    assert!(!report.ok());
    assert!(report.error.is_some());
    assert_eq!(fs::read(&path).unwrap(), corrupt);
    assert!(shroud_metadata::inspect(&corrupt, Format::Jpeg).is_err());
}

#[test]
fn scanner_finds_supported_files_and_respects_excludes() {
    let dir = TempDir::new("scan");
    write_file(&dir.0, "one.png", &png_with_metadata());
    write_file(&dir.0, "skip.jpg", &jpeg_with_metadata());
    write_file(&dir.0, "notes.txt", b"hello");
    let excluded = HashSet::from(["skip.jpg".to_string()]);
    let files = shroud_scanner::scan_paths(
        std::slice::from_ref(&dir.0),
        &excluded.into_iter().collect::<Vec<_>>(),
    )
    .unwrap();
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].path.file_name().unwrap(), "one.png");
}
