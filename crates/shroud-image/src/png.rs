use crate::jpeg::orientation_from_tiff;
use shroud_common::{MetadataEntry, Result, ShroudError, StripOutcome};

const SIG: &[u8; 8] = b"\x89PNG\r\n\x1a\n";

struct Chunk<'a> {
    typ: [u8; 4],
    raw: &'a [u8],
    data: &'a [u8],
}

struct Parts<'a> {
    chunks: Vec<Chunk<'a>>,
    trailer: &'a [u8],
}

fn invalid(message: &str) -> ShroudError {
    ShroudError::InvalidFormat(message.to_string())
}

fn parse<'a>(data: &'a [u8]) -> Result<Parts<'a>> {
    if data.len() < 8 || &data[..8] != SIG {
        return Err(invalid("missing PNG signature"));
    }
    let mut pos = 8usize;
    let mut chunks = Vec::new();
    let mut saw_iend = false;
    let mut trailer: &[u8] = &[];
    while pos < data.len() {
        if pos + 12 > data.len() {
            return Err(invalid("truncated PNG chunk"));
        }
        let length =
            u32::from_be_bytes([data[pos], data[pos + 1], data[pos + 2], data[pos + 3]]) as usize;
        let data_start = pos + 8;
        let data_end = data_start
            .checked_add(length)
            .ok_or_else(|| invalid("PNG chunk length overflow"))?;
        let raw_end = data_end
            .checked_add(4)
            .ok_or_else(|| invalid("PNG chunk length overflow"))?;
        if raw_end > data.len() {
            return Err(invalid("truncated PNG chunk data"));
        }
        let typ = [data[pos + 4], data[pos + 5], data[pos + 6], data[pos + 7]];
        chunks.push(Chunk {
            typ,
            raw: &data[pos..raw_end],
            data: &data[data_start..data_end],
        });
        pos = raw_end;
        if &typ == b"IEND" {
            saw_iend = true;
            trailer = &data[pos..];
            break;
        }
    }
    if !saw_iend {
        return Err(invalid("missing PNG IEND"));
    }
    Ok(Parts { chunks, trailer })
}

fn is_metadata_chunk(typ: &[u8; 4]) -> bool {
    matches!(typ, b"eXIf" | b"tEXt" | b"zTXt" | b"iTXt" | b"tIME")
}

fn text_preview(data: &[u8]) -> String {
    let end = data.iter().position(|b| *b == 0).unwrap_or(data.len());
    String::from_utf8_lossy(&data[..end.min(data.len())])
        .chars()
        .take(60)
        .collect()
}

fn entry(kind: &str, name: &str, detail: String, bytes: usize, strippable: bool) -> MetadataEntry {
    MetadataEntry {
        kind: kind.into(),
        name: name.into(),
        detail,
        bytes: bytes as u64,
        strippable,
    }
}

pub fn inspect(data: &[u8]) -> Result<Vec<MetadataEntry>> {
    let parts = parse(data)?;
    let mut entries = Vec::new();
    for chunk in parts.chunks {
        let typ = std::str::from_utf8(&chunk.typ).unwrap_or("????");
        if is_metadata_chunk(&chunk.typ) {
            let detail = if matches!(&chunk.typ, b"tEXt" | b"zTXt" | b"iTXt") {
                format!("keyword: {}", text_preview(chunk.data))
            } else {
                "PNG metadata".to_string()
            };
            entries.push(entry("png", typ, detail, chunk.raw.len(), true));
        } else if matches!(&chunk.typ, b"iCCP" | b"gAMA" | b"cHRM" | b"sRGB") {
            let detail = if &chunk.typ == b"iCCP" {
                format!("colour profile: {}", text_preview(chunk.data))
            } else {
                "colour chunk".to_string()
            };
            entries.push(entry("png", typ, detail, chunk.raw.len(), false));
        }
    }
    Ok(entries)
}

pub fn strip(data: &[u8]) -> Result<StripOutcome> {
    let parts = parse(data)?;
    let mut out = Vec::with_capacity(data.len());
    out.extend_from_slice(SIG);
    let mut removed = Vec::new();
    for chunk in parts.chunks {
        if is_metadata_chunk(&chunk.typ) {
            let typ = std::str::from_utf8(&chunk.typ).unwrap_or("????");
            removed.push(typ.to_string());
            continue;
        }
        out.extend_from_slice(chunk.raw);
    }
    out.extend_from_slice(parts.trailer);
    Ok(StripOutcome {
        bytes: out,
        removed,
        notes: Vec::new(),
    })
}

pub fn extract_icc(data: &[u8]) -> Option<Vec<u8>> {
    let parts = parse(data).ok()?;
    for chunk in parts.chunks {
        if &chunk.typ == b"iCCP" {
            return Some(chunk.data.to_vec());
        }
    }
    None
}

pub fn extract_orientation(data: &[u8]) -> Option<u16> {
    let parts = parse(data).ok()?;
    for chunk in parts.chunks {
        if &chunk.typ == b"eXIf" {
            return orientation_from_tiff(chunk.data);
        }
    }
    None
}
