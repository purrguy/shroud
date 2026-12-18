use shroud_common::{MetadataEntry, Result, ShroudError, StripOutcome};

const EBML_HEADER: u64 = 0x1A45_DFA3;
const SEGMENT: u64 = 0x1853_8067;
const TAGS: u64 = 0x1254_C367;
const ATTACHMENTS: u64 = 0x1941_A469;
const CHAPTERS: u64 = 0x1043_A770;
const SEEKHEAD: u64 = 0x114D_9B74;
const CUES: u64 = 0x1C53_BB6B;
const CLUSTER: u64 = 0x1F43_B675;
const INFO: u64 = 0x1549_A966;
const INFO_TITLE: u64 = 0x7BA9;
const INFO_MUXINGAPP: u64 = 0x4D80;
const INFO_WRITINGAPP: u64 = 0x5741;
const INFO_DATEUTC: u64 = 0x4461;

struct Elem<'a> {
    id: u64,
    id_raw: &'a [u8],
    raw: &'a [u8],
    payload: &'a [u8],
    offset: usize,
}

fn invalid(message: &str) -> ShroudError {
    ShroudError::InvalidFormat(message.to_string())
}

fn read_id(data: &[u8], pos: usize) -> Option<(u64, usize)> {
    if pos >= data.len() {
        return None;
    }
    let first = data[pos];
    if first == 0 {
        return None;
    }
    let leading = first.leading_zeros() as usize;
    let len = leading + 1;
    if len > 4 || pos + len > data.len() {
        return None;
    }
    let mut value = 0u64;
    for index in 0..len {
        value = (value << 8) | data[pos + index] as u64;
    }
    Some((value, len))
}

fn read_size(data: &[u8], pos: usize) -> Option<(u64, usize, bool)> {
    if pos >= data.len() {
        return None;
    }
    let first = data[pos];
    if first == 0 {
        return None;
    }
    let leading = first.leading_zeros() as usize;
    let len = leading + 1;
    if len > 8 || pos + len > data.len() {
        return None;
    }
    let mask = if len == 8 { 0u8 } else { 0xFFu8 >> len };
    let mut value = (first & mask) as u64;
    for index in 1..len {
        value = (value << 8) | data[pos + index] as u64;
    }
    let max = (1u64 << (7 * len)) - 1;
    Some((value, len, value == max))
}

fn encode_size(value: u64) -> Vec<u8> {
    for len in 1usize..=8 {
        let max = (1u64 << (7 * len)) - 1;
        if value < max {
            let mut bytes = vec![0u8; len];
            let mut remaining = value;
            for index in (0..len).rev() {
                bytes[index] = (remaining & 0xFF) as u8;
                remaining >>= 8;
            }
            let marker = 0x80u8 >> (len - 1);
            bytes[0] |= marker;
            return bytes;
        }
    }
    let mut bytes = vec![0u8; 8];
    bytes[0] = 0x01;
    bytes
}

fn parse_elements<'a>(data: &'a [u8], start: usize, end: usize) -> Result<Vec<Elem<'a>>> {
    let mut elems = Vec::new();
    let mut pos = start;
    while pos < end {
        if pos >= end {
            break;
        }
        let id_at = pos;
        let (id, id_len) = read_id(data, pos).ok_or_else(|| invalid("bad EBML element id"))?;
        let size_at = pos + id_len;
        let (size, size_len, unknown) =
            read_size(data, size_at).ok_or_else(|| invalid("bad EBML element size"))?;
        let payload_start = size_at + size_len;
        if payload_start > end {
            return Err(invalid("truncated EBML element"));
        }
        if unknown {
            let raw = &data[id_at..end];
            let payload = &data[payload_start..end];
            elems.push(Elem {
                id,
                id_raw: &data[id_at..id_at + id_len],
                raw,
                payload,
                offset: id_at,
            });
            break;
        }
        let size_usize = usize::try_from(size).map_err(|_| invalid("EBML size overflow"))?;
        let payload_end = payload_start
            .checked_add(size_usize)
            .ok_or_else(|| invalid("EBML size overflow"))?;
        if payload_end > end {
            return Err(invalid("EBML element exceeds bounds"));
        }
        elems.push(Elem {
            id,
            id_raw: &data[id_at..id_at + id_len],
            raw: &data[id_at..payload_end],
            payload: &data[payload_start..payload_end],
            offset: id_at,
        });
        pos = payload_end;
    }
    Ok(elems)
}

fn metadata_name(id: u64) -> Option<&'static str> {
    match id {
        TAGS => Some("Tags"),
        ATTACHMENTS => Some("Attachments"),
        CHAPTERS => Some("Chapters"),
        _ => None,
    }
}

fn info_metadata_name(id: u64) -> Option<&'static str> {
    match id {
        INFO_TITLE => Some("Info.Title"),
        INFO_MUXINGAPP => Some("Info.MuxingApp"),
        INFO_WRITINGAPP => Some("Info.WritingApp"),
        INFO_DATEUTC => Some("Info.DateUTC"),
        _ => None,
    }
}

fn rewrite_info(info: &Elem<'_>) -> Result<(Vec<u8>, Vec<String>)> {
    let children = parse_elements(info.payload, 0, info.payload.len())?;
    let mut new_payload = Vec::new();
    let mut removed = Vec::new();
    let mut changed = false;
    for child in children {
        if let Some(name) = info_metadata_name(child.id) {
            removed.push(name.to_string());
            changed = true;
            continue;
        }
        new_payload.extend_from_slice(child.raw);
    }
    if !changed {
        return Ok((info.raw.to_vec(), Vec::new()));
    }
    let mut rebuilt = Vec::new();
    rebuilt.extend_from_slice(info.id_raw);
    rebuilt.extend_from_slice(&encode_size(new_payload.len() as u64));
    rebuilt.extend_from_slice(&new_payload);
    Ok((rebuilt, removed))
}

pub fn inspect(data: &[u8]) -> Result<Vec<MetadataEntry>> {
    let top = parse_elements(data, 0, data.len())?;
    let mut entries = Vec::new();
    let mut saw_ebml = false;
    for elem in top {
        if elem.id == EBML_HEADER {
            saw_ebml = true;
        }
        if elem.id != SEGMENT {
            continue;
        }
        for child in parse_elements(elem.payload, 0, elem.payload.len())? {
            if let Some(name) = metadata_name(child.id) {
                entries.push(MetadataEntry {
                    kind: "matroska".into(),
                    name: name.into(),
                    detail: format!("EBML {name} element"),
                    bytes: child.raw.len() as u64,
                    strippable: true,
                });
            } else if child.id == INFO {
                for info_child in parse_elements(child.payload, 0, child.payload.len())? {
                    if let Some(name) = info_metadata_name(info_child.id) {
                        entries.push(MetadataEntry {
                            kind: "matroska".into(),
                            name: name.into(),
                            detail: format!("EBML {name} element"),
                            bytes: info_child.raw.len() as u64,
                            strippable: true,
                        });
                    }
                }
            }
        }
    }
    if !saw_ebml {
        return Err(invalid("missing EBML header"));
    }
    Ok(entries)
}

pub fn strip(data: &[u8]) -> Result<StripOutcome> {
    let top = parse_elements(data, 0, data.len())?;
    let mut out = Vec::with_capacity(data.len());
    let mut removed = Vec::new();
    let mut notes = Vec::new();
    let mut changed = false;

    for elem in top {
        if elem.id != SEGMENT {
            out.extend_from_slice(elem.raw);
            continue;
        }
        let children = parse_elements(elem.payload, 0, elem.payload.len())?;
        let mut metadata_offsets: Vec<usize> = Vec::new();
        for child in &children {
            if metadata_name(child.id).is_some() {
                metadata_offsets.push(child.offset);
            } else if child.id == INFO
                && let Ok(info_children) = parse_elements(child.payload, 0, child.payload.len())
                && info_children
                    .iter()
                    .any(|info_child| info_metadata_name(info_child.id).is_some())
            {
                metadata_offsets.push(child.offset);
            }
        }
        let first_cluster = children
            .iter()
            .find(|child| child.id == CLUSTER)
            .map(|child| child.offset);
        let stale_cues = first_cluster
            .is_some_and(|cluster| metadata_offsets.iter().any(|offset| *offset < cluster));
        let has_metadata = !metadata_offsets.is_empty();
        if !has_metadata {
            out.extend_from_slice(elem.raw);
            continue;
        }
        let mut new_payload = Vec::new();
        for child in children {
            if let Some(name) = metadata_name(child.id) {
                removed.push(name.to_string());
                continue;
            }
            if child.id == INFO {
                let (new_info, info_removed) = rewrite_info(&child)?;
                if !info_removed.is_empty() {
                    removed.extend(info_removed);
                    new_payload.extend_from_slice(&new_info);
                } else {
                    new_payload.extend_from_slice(child.raw);
                }
                continue;
            }
            if child.id == SEEKHEAD {
                notes.push("removed SeekHead index because offsets shifted".into());
                continue;
            }
            if child.id == CUES && stale_cues {
                notes.push("removed Cues index because earlier offsets shifted".into());
                continue;
            }
            new_payload.extend_from_slice(child.raw);
        }
        changed = true;
        out.extend_from_slice(elem.id_raw);
        out.extend_from_slice(&encode_size(new_payload.len() as u64));
        out.extend_from_slice(&new_payload);
    }

    if !changed {
        return Ok(StripOutcome {
            bytes: data.to_vec(),
            removed: Vec::new(),
            notes: Vec::new(),
        });
    }
    Ok(StripOutcome {
        bytes: out,
        removed,
        notes,
    })
}
