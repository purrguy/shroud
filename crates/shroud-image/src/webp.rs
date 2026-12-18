use crate::jpeg::orientation_from_tiff;
use shroud_common::{MetadataEntry, Result, ShroudError, StripOutcome};

struct Chunk<'a> {
    fourcc: [u8; 4],
    raw: &'a [u8],
    data: &'a [u8],
    start: usize,
    data_start: usize,
}

struct Parts<'a> {
    chunks: Vec<Chunk<'a>>,
    declared_end: usize,
    trailer: &'a [u8],
}

fn invalid(message: &str) -> ShroudError {
    ShroudError::InvalidFormat(message.to_string())
}

fn parse<'a>(data: &'a [u8]) -> Result<Parts<'a>> {
    if data.len() < 12 || &data[..4] != b"RIFF" || &data[8..12] != b"WEBP" {
        return Err(invalid("missing RIFF/WEBP header"));
    }
    let riff_size = u32::from_le_bytes([data[4], data[5], data[6], data[7]]) as usize;
    let declared_end = 8usize
        .checked_add(riff_size)
        .ok_or_else(|| invalid("RIFF size overflow"))?;
    if declared_end < 12 || declared_end > data.len() {
        return Err(invalid("invalid RIFF size"));
    }
    let mut pos = 12usize;
    let mut chunks = Vec::new();
    while pos < declared_end {
        if pos + 8 > declared_end {
            return Err(invalid("truncated WebP chunk"));
        }
        let size = u32::from_le_bytes([data[pos + 4], data[pos + 5], data[pos + 6], data[pos + 7]])
            as usize;
        let data_start = pos + 8;
        let data_end = data_start
            .checked_add(size)
            .ok_or_else(|| invalid("WebP chunk size overflow"))?;
        let chunk_end = data_end + (size & 1);
        if chunk_end > declared_end {
            return Err(invalid("truncated WebP chunk data"));
        }
        let fourcc = [data[pos], data[pos + 1], data[pos + 2], data[pos + 3]];
        chunks.push(Chunk {
            fourcc,
            raw: &data[pos..chunk_end],
            data: &data[data_start..data_end],
            start: pos,
            data_start,
        });
        pos = chunk_end;
    }
    Ok(Parts {
        chunks,
        declared_end,
        trailer: &data[declared_end..],
    })
}

fn is_metadata_chunk(fourcc: &[u8; 4]) -> bool {
    matches!(fourcc, b"EXIF" | b"XMP ")
}

fn entry(detail: String, bytes: usize, strippable: bool) -> MetadataEntry {
    MetadataEntry {
        kind: "webp".into(),
        name: "EXIF/XMP".into(),
        detail,
        bytes: bytes as u64,
        strippable,
    }
}

pub fn inspect(data: &[u8]) -> Result<Vec<MetadataEntry>> {
    let parts = parse(data)?;
    let mut entries = Vec::new();
    for chunk in parts.chunks {
        let name = match &chunk.fourcc {
            b"EXIF" => "EXIF",
            b"XMP " => "XMP",
            b"ICCP" => "ICCP",
            _ => continue,
        };
        let strippable = is_metadata_chunk(&chunk.fourcc);
        let detail = if &chunk.fourcc == b"ICCP" {
            "ICC colour profile".to_string()
        } else if &chunk.fourcc == b"EXIF" {
            match orientation_from_tiff(chunk.data.strip_prefix(b"Exif\0\0").unwrap_or(chunk.data))
            {
                Some(orientation) => format!("EXIF (orientation {orientation})"),
                None => "EXIF metadata".to_string(),
            }
        } else {
            "XMP metadata".to_string()
        };
        let mut e = entry(detail, chunk.raw.len(), strippable);
        e.name = name.to_string();
        entries.push(e);
    }
    Ok(entries)
}

pub fn strip(data: &[u8]) -> Result<StripOutcome> {
    let parts = parse(data)?;
    let mut chunks_out: Vec<Vec<u8>> = Vec::new();
    let mut removed = Vec::new();
    for chunk in parts.chunks {
        if is_metadata_chunk(&chunk.fourcc) {
            let name = match &chunk.fourcc {
                b"EXIF" => "EXIF",
                b"XMP " => "XMP",
                _ => "unknown",
            };
            removed.push(name.to_string());
            continue;
        }
        let mut raw = chunk.raw.to_vec();
        if &chunk.fourcc == b"VP8X" && !chunk.data.is_empty() {
            let relative = chunk.data_start - chunk.start;
            if relative < raw.len() {
                raw[relative] &= !(0x08 | 0x04);
            }
        }
        chunks_out.push(raw);
    }
    let mut payload = Vec::new();
    payload.extend_from_slice(b"WEBP");
    for chunk in &chunks_out {
        payload.extend_from_slice(chunk);
    }
    let mut out = Vec::with_capacity(8 + payload.len() + parts.trailer.len());
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    out.extend_from_slice(&payload);
    out.extend_from_slice(parts.trailer);
    let _ = parts.declared_end;
    Ok(StripOutcome {
        bytes: out,
        removed,
        notes: Vec::new(),
    })
}

pub fn extract_icc(data: &[u8]) -> Option<Vec<u8>> {
    let parts = parse(data).ok()?;
    for chunk in parts.chunks {
        if &chunk.fourcc == b"ICCP" {
            return Some(chunk.data.to_vec());
        }
    }
    None
}

pub fn extract_orientation(data: &[u8]) -> Option<u16> {
    let parts = parse(data).ok()?;
    for chunk in parts.chunks {
        if &chunk.fourcc == b"EXIF" {
            let tiff = chunk.data.strip_prefix(b"Exif\0\0").unwrap_or(chunk.data);
            return orientation_from_tiff(tiff);
        }
    }
    None
}
