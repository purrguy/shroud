use shroud_common::{MetadataEntry, Result, ShroudError, StripOutcome};

struct Seg<'a> {
    marker: u8,
    raw: &'a [u8],
    payload: &'a [u8],
}

struct Parts<'a> {
    segments: Vec<Seg<'a>>,
    trailer: &'a [u8],
}

fn invalid(message: &str) -> ShroudError {
    ShroudError::InvalidFormat(message.to_string())
}

fn parse<'a>(data: &'a [u8]) -> Result<Parts<'a>> {
    if data.len() < 4 || data[0] != 0xFF || data[1] != 0xD8 {
        return Err(invalid("missing JPEG SOI"));
    }
    let mut pos = 2usize;
    let mut segments = Vec::new();
    loop {
        if pos >= data.len() {
            return Err(invalid("truncated JPEG"));
        }
        if data[pos] != 0xFF {
            return Err(invalid("expected JPEG marker"));
        }
        let ff_start = pos;
        while pos < data.len() && data[pos] == 0xFF {
            pos += 1;
        }
        if pos >= data.len() {
            return Err(invalid("truncated JPEG marker"));
        }
        let marker = data[pos];
        pos += 1;
        if marker == 0xDA || marker == 0xD9 {
            return Ok(Parts {
                segments,
                trailer: &data[ff_start..],
            });
        }
        if marker == 0x01 || (0xD0..=0xD8).contains(&marker) {
            segments.push(Seg {
                marker,
                raw: &data[ff_start..pos],
                payload: &[],
            });
            continue;
        }
        if pos + 2 > data.len() {
            return Err(invalid("truncated JPEG segment length"));
        }
        let length = u16::from_be_bytes([data[pos], data[pos + 1]]) as usize;
        if length < 2 || pos + length > data.len() {
            return Err(invalid("bad JPEG segment length"));
        }
        let raw = &data[ff_start..pos + length];
        let payload = &data[pos + 2..pos + length];
        segments.push(Seg {
            marker,
            raw,
            payload,
        });
        pos += length;
    }
}

fn read_u16(data: &[u8], offset: usize, little_endian: bool) -> Option<u16> {
    if offset + 2 > data.len() {
        return None;
    }
    let bytes = [data[offset], data[offset + 1]];
    Some(if little_endian {
        u16::from_le_bytes(bytes)
    } else {
        u16::from_be_bytes(bytes)
    })
}

fn read_u32(data: &[u8], offset: usize, little_endian: bool) -> Option<u32> {
    if offset + 4 > data.len() {
        return None;
    }
    let bytes = [
        data[offset],
        data[offset + 1],
        data[offset + 2],
        data[offset + 3],
    ];
    Some(if little_endian {
        u32::from_le_bytes(bytes)
    } else {
        u32::from_be_bytes(bytes)
    })
}

pub fn orientation_from_tiff(tiff: &[u8]) -> Option<u16> {
    if tiff.len() < 8 {
        return None;
    }
    let little_endian = match &tiff[..2] {
        b"II" => true,
        b"MM" => false,
        _ => return None,
    };
    if read_u16(tiff, 2, little_endian)? != 42 {
        return None;
    }
    let ifd_offset = read_u32(tiff, 4, little_endian)? as usize;
    let count = read_u16(tiff, ifd_offset, little_endian)? as usize;
    for index in 0..count {
        let entry = ifd_offset.checked_add(2 + index * 12)?;
        if entry + 12 > tiff.len() {
            break;
        }
        let tag = read_u16(tiff, entry, little_endian)?;
        if tag == 0x0112 {
            let ty = read_u16(tiff, entry + 2, little_endian)?;
            let count = read_u32(tiff, entry + 4, little_endian)?;
            if ty == 3 && count >= 1 {
                return read_u16(tiff, entry + 8, little_endian);
            }
            return None;
        }
    }
    None
}

pub fn orientation_from_exif_payload(payload: &[u8]) -> Option<u16> {
    if payload.len() < 14 || !payload.starts_with(b"Exif\0\0") {
        return None;
    }
    orientation_from_tiff(&payload[6..])
}

fn minimal_orientation_app1(orientation: u16) -> Vec<u8> {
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
    let mut payload = b"Exif\0\0".to_vec();
    payload.extend_from_slice(&tiff);
    let length = (payload.len() + 2) as u16;
    let mut segment = vec![0xFF, 0xE1];
    segment.extend_from_slice(&length.to_be_bytes());
    segment.extend_from_slice(&payload);
    segment
}

fn is_xmp(payload: &[u8]) -> bool {
    payload.starts_with(b"http://ns.adobe.com/xap/1.0/")
        || payload.starts_with(b"http://ns.adobe.com/xmp/extension/")
        || payload.starts_with(b"<?xpacket")
}

fn entry(name: &str, detail: String, bytes: usize, strippable: bool) -> MetadataEntry {
    MetadataEntry {
        kind: "jpeg".into(),
        name: name.into(),
        detail,
        bytes: bytes as u64,
        strippable,
    }
}

pub fn inspect(data: &[u8]) -> Result<Vec<MetadataEntry>> {
    let parts = parse(data)?;
    let mut entries = Vec::new();
    for seg in parts.segments {
        let name = match seg.marker {
            0xE0 => "APP0",
            0xE1 => "APP1",
            0xE2 => "APP2",
            0xE3 => "APP3",
            0xE4 => "APP4",
            0xE5 => "APP5",
            0xE6 => "APP6",
            0xE7 => "APP7",
            0xE8 => "APP8",
            0xE9 => "APP9",
            0xEA => "APP10",
            0xEB => "APP11",
            0xEC => "APP12",
            0xED => "APP13",
            0xEE => "APP14",
            0xEF => "APP15",
            0xFE => "COM",
            _ => continue,
        };
        let payload = seg.payload;
        let (kind, detail, strippable) = match seg.marker {
            0xE0 => {
                if payload.starts_with(b"JFIF\0") {
                    ("jfif", "JFIF header".to_string(), false)
                } else {
                    ("app0", "APP0 extension".to_string(), true)
                }
            }
            0xE1 => {
                if payload.starts_with(b"Exif\0\0") {
                    let detail = match orientation_from_exif_payload(payload) {
                        Some(orientation) => format!("EXIF (orientation {orientation})"),
                        None => "EXIF".to_string(),
                    };
                    ("exif", detail, true)
                } else if is_xmp(payload) {
                    ("xmp", "XMP".to_string(), true)
                } else {
                    ("app1", "APP1 metadata".to_string(), true)
                }
            }
            0xE2 => {
                if payload.starts_with(b"ICC_PROFILE\0") {
                    ("icc", "ICC profile".to_string(), false)
                } else {
                    ("app2", "APP2 metadata".to_string(), true)
                }
            }
            0xEE => {
                if payload.starts_with(b"Adobe") {
                    ("adobe", "Adobe colour transform".to_string(), false)
                } else {
                    ("app14", "APP14 metadata".to_string(), true)
                }
            }
            0xFE => {
                let preview: String = String::from_utf8_lossy(payload).chars().take(60).collect();
                ("comment", format!("comment: {preview}"), true)
            }
            _ => ("segment", "APP metadata".to_string(), true),
        };
        entries.push(entry(
            &format!("{kind} ({name})"),
            detail,
            seg.raw.len(),
            strippable,
        ));
    }
    Ok(entries)
}

pub fn strip(data: &[u8]) -> Result<StripOutcome> {
    let parts = parse(data)?;
    let mut body = Vec::new();
    let mut removed = Vec::new();
    let mut notes = Vec::new();
    let mut orientation: Option<u16> = None;
    let mut insert_pos: Option<usize> = None;

    for seg in parts.segments {
        let payload = seg.payload;
        let mut keep = true;
        match seg.marker {
            0xE0 => {
                if !payload.starts_with(b"JFIF\0") {
                    keep = false;
                    removed.push("APP0".into());
                }
            }
            0xE1 => {
                let is_exif = payload.starts_with(b"Exif\0\0");
                let label = if is_exif {
                    "APP1 EXIF"
                } else if is_xmp(payload) {
                    "APP1 XMP"
                } else {
                    "APP1"
                };
                keep = false;
                removed.push(label.into());
                if is_exif
                    && let Some(value) = orientation_from_exif_payload(payload)
                    && value != 1
                {
                    orientation = Some(value);
                    if insert_pos.is_none() {
                        insert_pos = Some(body.len());
                    }
                }
            }
            0xE2 => {
                if !payload.starts_with(b"ICC_PROFILE\0") {
                    keep = false;
                    removed.push("APP2".into());
                }
            }
            0xE3..=0xED | 0xEF => {
                keep = false;
                removed.push(format!("APP{}", seg.marker - 0xE0));
            }
            0xEE => {
                if !payload.starts_with(b"Adobe") {
                    keep = false;
                    removed.push("APP14".into());
                }
            }
            0xFE => {
                keep = false;
                removed.push("COM".into());
            }
            _ => {}
        }
        if keep {
            body.extend_from_slice(seg.raw);
        }
    }

    let mut out = Vec::with_capacity(data.len());
    out.extend_from_slice(&[0xFF, 0xD8]);
    if let Some(value) = orientation {
        let position = insert_pos.unwrap_or(0).min(body.len());
        out.extend_from_slice(&body[..position]);
        out.extend_from_slice(&minimal_orientation_app1(value));
        out.extend_from_slice(&body[position..]);
        notes.push(format!(
            "preserved orientation {value} in minimal EXIF block"
        ));
    } else {
        out.extend_from_slice(&body);
    }
    out.extend_from_slice(parts.trailer);
    Ok(StripOutcome {
        bytes: out,
        removed,
        notes,
    })
}

pub fn extract_icc(data: &[u8]) -> Option<Vec<u8>> {
    let parts = parse(data).ok()?;
    let mut chunks: Vec<(u8, &[u8])> = Vec::new();
    for seg in parts.segments {
        if seg.marker == 0xE2
            && seg.payload.starts_with(b"ICC_PROFILE\0")
            && seg.payload.len() >= 14
        {
            let seq = seg.payload[12];
            chunks.push((seq, &seg.payload[14..]));
        }
    }
    if chunks.is_empty() {
        return None;
    }
    chunks.sort_by_key(|(seq, _)| *seq);
    let mut out = Vec::new();
    for (_, chunk) in chunks {
        out.extend_from_slice(chunk);
    }
    Some(out)
}

pub fn extract_orientation(data: &[u8]) -> Option<u16> {
    let parts = parse(data).ok()?;
    for seg in parts.segments {
        if seg.marker == 0xE1
            && seg.payload.starts_with(b"Exif\0\0")
            && let Some(value) = orientation_from_exif_payload(seg.payload)
        {
            return Some(value);
        }
    }
    None
}
