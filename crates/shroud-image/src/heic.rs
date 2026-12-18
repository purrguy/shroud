use shroud_common::{MetadataEntry, Result, ShroudError, StripOutcome};
use std::collections::HashSet;

struct Boxy<'a> {
    typ: [u8; 4],
    raw: &'a [u8],
    payload: &'a [u8],
}

fn invalid(message: &str) -> ShroudError {
    ShroudError::InvalidFormat(message.to_string())
}

fn parse_boxes(data: &[u8]) -> Result<Vec<Boxy<'_>>> {
    let mut boxes = Vec::new();
    let mut pos = 0usize;
    while pos < data.len() {
        if pos + 8 > data.len() {
            return Err(invalid("truncated ISO BMFF box"));
        }
        let size32 =
            u32::from_be_bytes([data[pos], data[pos + 1], data[pos + 2], data[pos + 3]]) as u64;
        let typ = [data[pos + 4], data[pos + 5], data[pos + 6], data[pos + 7]];
        let (size, header_len) = if size32 == 1 {
            if pos + 16 > data.len() {
                return Err(invalid("truncated 64-bit box"));
            }
            let largesize = u64::from_be_bytes([
                data[pos + 8],
                data[pos + 9],
                data[pos + 10],
                data[pos + 11],
                data[pos + 12],
                data[pos + 13],
                data[pos + 14],
                data[pos + 15],
            ]);
            if largesize < 16 {
                return Err(invalid("invalid 64-bit box size"));
            }
            (largesize, 16usize)
        } else if size32 == 0 {
            ((data.len() - pos) as u64, 8usize)
        } else {
            if size32 < 8 {
                return Err(invalid("invalid box size"));
            }
            (size32, 8usize)
        };
        let size_usize = usize::try_from(size).map_err(|_| invalid("box size overflow"))?;
        let end = pos
            .checked_add(size_usize)
            .ok_or_else(|| invalid("box size overflow"))?;
        if end > data.len() || size_usize < header_len {
            return Err(invalid("box exceeds file bounds"));
        }
        boxes.push(Boxy {
            typ,
            raw: &data[pos..end],
            payload: &data[pos + header_len..end],
        });
        pos = end;
    }
    Ok(boxes)
}

fn make_box(typ: [u8; 4], payload: &[u8]) -> Vec<u8> {
    let total = payload.len() + 16; // compare against 64-bit threshold
    if total <= u32::MAX as usize {
        let mut out = Vec::with_capacity(payload.len() + 8);
        out.extend_from_slice(&((payload.len() + 8) as u32).to_be_bytes());
        out.extend_from_slice(&typ);
        out.extend_from_slice(payload);
        out
    } else {
        let mut out = Vec::with_capacity(payload.len() + 16);
        out.extend_from_slice(&1u32.to_be_bytes());
        out.extend_from_slice(&typ);
        out.extend_from_slice(&((payload.len() + 16) as u64).to_be_bytes());
        out.extend_from_slice(payload);
        out
    }
}

fn read_uint(data: &[u8], pos: &mut usize, size: usize) -> Result<u64> {
    if size > 8 {
        return Err(invalid("unsupported integer size"));
    }
    if *pos + size > data.len() {
        return Err(invalid("truncated box field"));
    }
    let mut value = 0u64;
    for index in 0..size {
        value = (value << 8) | data[*pos + index] as u64;
    }
    *pos += size;
    Ok(value)
}

fn skip(data: &[u8], pos: &mut usize, size: usize) -> Result<()> {
    if *pos + size > data.len() {
        return Err(invalid("truncated box field"));
    }
    *pos += size;
    Ok(())
}

fn write_uint(out: &mut Vec<u8>, value: u64, size: usize) {
    for index in (0..size).rev() {
        out.push(((value >> (index * 8)) & 0xFF) as u8);
    }
}

fn read_cstr(data: &[u8], pos: &mut usize) -> String {
    let start = *pos;
    while *pos < data.len() && data[*pos] != 0 {
        *pos += 1;
    }
    let text = String::from_utf8_lossy(&data[start..*pos]).to_string();
    if *pos < data.len() {
        *pos += 1;
    }
    text
}

#[derive(Debug, Clone)]
struct Infe {
    id: u32,
    item_type: [u8; 4],
    name: String,
    content_type: String,
}

fn parse_infe(payload: &[u8]) -> Option<Infe> {
    if payload.len() < 8 {
        return None;
    }
    let version = payload[0];
    if version != 2 && version != 3 {
        return None;
    }
    let mut pos = 4usize;
    let id = if version == 2 {
        read_uint(payload, &mut pos, 2).ok()? as u32
    } else {
        read_uint(payload, &mut pos, 4).ok()? as u32
    };
    let _protection = read_uint(payload, &mut pos, 2).ok()?;
    if pos + 4 > payload.len() {
        return None;
    }
    let item_type = [
        payload[pos],
        payload[pos + 1],
        payload[pos + 2],
        payload[pos + 3],
    ];
    pos += 4;
    let name = read_cstr(payload, &mut pos);
    let mut content_type = String::new();
    if &item_type == b"mime" {
        content_type = read_cstr(payload, &mut pos);
    }
    Some(Infe {
        id,
        item_type,
        name,
        content_type,
    })
}

fn is_metadata_item(item: &Infe) -> bool {
    if &item.item_type == b"Exif" {
        return true;
    }
    if &item.item_type == b"mime" {
        let ct = item.content_type.to_ascii_lowercase();
        return ct.contains("rdf+xml") || ct.contains("xmp");
    }
    false
}

fn parse_iinf_items(payload: &[u8]) -> Result<Vec<Infe>> {
    if payload.len() < 6 {
        return Err(invalid("truncated iinf box"));
    }
    let version = payload[0];
    let mut pos = 4usize;
    let count_size = if version == 0 { 2 } else { 4 };
    let _count = read_uint(payload, &mut pos, count_size)?;
    let children = parse_boxes(&payload[pos..])?;
    let mut items = Vec::new();
    for child in children {
        if &child.typ == b"infe"
            && let Some(info) = parse_infe(child.payload)
        {
            items.push(info);
        }
    }
    Ok(items)
}

pub fn inspect(data: &[u8]) -> Result<Vec<MetadataEntry>> {
    let top = parse_boxes(data)?;
    let mut entries = Vec::new();
    for boxy in top {
        if &boxy.typ != b"meta" {
            continue;
        }
        if boxy.payload.len() < 4 {
            return Err(invalid("truncated HEIC meta box"));
        }
        let children = parse_boxes(&boxy.payload[4..])?;
        for child in children {
            if &child.typ == b"iinf" {
                for item in parse_iinf_items(child.payload)? {
                    if is_metadata_item(&item) {
                        let kind = if &item.item_type == b"Exif" {
                            "EXIF".to_string()
                        } else {
                            format!("MIME ({})", item.content_type)
                        };
                        entries.push(MetadataEntry {
                            kind: "heic".into(),
                            name: format!("{kind} item #{}", item.id),
                            detail: if item.name.is_empty() {
                                kind
                            } else {
                                format!("{kind} name: {}", item.name)
                            },
                            bytes: 0,
                            strippable: true,
                        });
                    }
                }
            }
        }
    }
    Ok(entries)
}

fn rewrite_iinf(payload: &[u8], removed: &HashSet<u32>) -> Result<(Vec<u8>, Vec<String>, bool)> {
    if payload.len() < 6 {
        return Err(invalid("truncated iinf box"));
    }
    let version = payload[0];
    let count_size = if version == 0 { 2 } else { 4 };
    let mut pos = 4usize;
    let _count = read_uint(payload, &mut pos, count_size)?;
    let children = parse_boxes(&payload[pos..])?;
    let mut kept_children = Vec::new();
    let mut kept_infe = 0usize;
    let mut descriptions = Vec::new();
    let mut changed = false;
    for child in children {
        if &child.typ == b"infe"
            && let Some(item) = parse_infe(child.payload)
        {
            if removed.contains(&item.id) {
                changed = true;
                let label = if &item.item_type == b"Exif" {
                    format!("HEIC EXIF item #{}", item.id)
                } else {
                    format!("HEIC metadata item #{} ({})", item.id, item.content_type)
                };
                descriptions.push(label);
                continue;
            }
            kept_infe += 1;
        }
        kept_children.extend_from_slice(child.raw);
    }
    if !changed {
        return Ok((payload.to_vec(), descriptions, false));
    }
    let mut out = payload[..4].to_vec();
    write_uint(&mut out, kept_infe as u64, count_size);
    out.extend_from_slice(&kept_children);
    Ok((out, descriptions, true))
}

fn rewrite_iloc(payload: &[u8], removed: &HashSet<u32>) -> Result<(Vec<u8>, bool)> {
    if payload.len() < 8 {
        return Err(invalid("truncated iloc box"));
    }
    let version = payload[0];
    if version > 2 {
        return Err(invalid("unsupported iloc version"));
    }
    let offset_size = ((payload[4] >> 4) & 0x0F) as usize;
    let length_size = (payload[4] & 0x0F) as usize;
    let base_offset_size = ((payload[5] >> 4) & 0x0F) as usize;
    let index_size = if version == 1 || version == 2 {
        (payload[5] & 0x0F) as usize
    } else {
        0
    };
    if offset_size > 8 || length_size > 8 || base_offset_size > 8 || index_size > 8 {
        return Err(invalid("unsupported iloc field size"));
    }
    let count_offset = 6usize;
    let count_size = if version < 2 { 2 } else { 4 };
    let mut pos = count_offset;
    let item_count = read_uint(payload, &mut pos, count_size)? as usize;
    let id_size = if version < 2 { 2 } else { 4 };
    let mut kept_entries = Vec::new();
    let mut removed_count = 0usize;
    for _ in 0..item_count {
        let entry_start = pos;
        let id = read_uint(payload, &mut pos, id_size)? as u32;
        let mut construction_method = 0u16;
        if version == 1 || version == 2 {
            construction_method = (read_uint(payload, &mut pos, 2)? & 0x000F) as u16;
        }
        skip(payload, &mut pos, 2)?; // data_reference_index
        skip(payload, &mut pos, base_offset_size)?;
        let extent_count = read_uint(payload, &mut pos, 2)? as usize;
        for _ in 0..extent_count {
            if (version == 1 || version == 2) && construction_method == 1 {
                skip(payload, &mut pos, index_size)?;
            }
            skip(payload, &mut pos, offset_size)?;
            skip(payload, &mut pos, length_size)?;
        }
        let entry_raw = &payload[entry_start..pos];
        if removed.contains(&id) {
            removed_count += 1;
        } else {
            kept_entries.push(entry_raw);
        }
    }
    if removed_count == 0 {
        return Ok((payload.to_vec(), false));
    }
    let mut out = payload[..count_offset].to_vec();
    write_uint(&mut out, kept_entries.len() as u64, count_size);
    for entry in kept_entries {
        out.extend_from_slice(entry);
    }
    Ok((out, true))
}

fn rewrite_iref(payload: &[u8], removed: &HashSet<u32>) -> Result<(Vec<u8>, bool)> {
    if payload.len() < 4 {
        return Err(invalid("truncated iref box"));
    }
    let version = payload[0];
    let id_size = if version == 0 { 2 } else { 4 };
    let children = parse_boxes(&payload[4..])?;
    let mut out_children = Vec::new();
    let mut changed = false;
    for child in children {
        let mut pos = 0usize;
        let from_id = read_uint(child.payload, &mut pos, id_size)? as u32;
        let ref_count = read_uint(child.payload, &mut pos, 2)? as usize;
        let mut refs = Vec::new();
        for _ in 0..ref_count {
            refs.push(read_uint(child.payload, &mut pos, id_size)? as u32);
        }
        if removed.contains(&from_id) {
            changed = true;
            continue;
        }
        let kept: Vec<u32> = refs
            .into_iter()
            .filter(|id| !removed.contains(id))
            .collect();
        if kept.len() != ref_count {
            changed = true;
            let mut new_payload = Vec::new();
            write_uint(&mut new_payload, from_id as u64, id_size);
            write_uint(&mut new_payload, kept.len() as u64, 2);
            for id in kept {
                write_uint(&mut new_payload, id as u64, id_size);
            }
            out_children.extend(make_box(child.typ, &new_payload));
        } else {
            out_children.extend_from_slice(child.raw);
        }
    }
    if !changed {
        return Ok((payload.to_vec(), false));
    }
    let mut out = payload[..4].to_vec();
    out.extend_from_slice(&out_children);
    Ok((out, true))
}

fn rewrite_ipma(payload: &[u8], removed: &HashSet<u32>) -> Result<(Vec<u8>, bool)> {
    if payload.len() < 8 {
        return Err(invalid("truncated ipma box"));
    }
    let version = payload[0];
    let flags = u32::from_be_bytes([0, payload[1], payload[2], payload[3]]);
    let mut pos = 4usize;
    let entry_count = read_uint(payload, &mut pos, 4)? as usize;
    let id_size = if version < 1 { 2 } else { 4 };
    let assoc_size = if flags & 1 != 0 { 2 } else { 1 };
    let mut kept_entries = Vec::new();
    let mut removed_count = 0usize;
    for _ in 0..entry_count {
        let entry_start = pos;
        let id = read_uint(payload, &mut pos, id_size)? as u32;
        let assoc_count = read_uint(payload, &mut pos, 1)? as usize;
        skip(payload, &mut pos, assoc_count * assoc_size)?;
        let raw = &payload[entry_start..pos];
        if removed.contains(&id) {
            removed_count += 1;
        } else {
            kept_entries.push(raw);
        }
    }
    if removed_count == 0 {
        return Ok((payload.to_vec(), false));
    }
    let mut out = payload[..4].to_vec();
    write_uint(&mut out, kept_entries.len() as u64, 4);
    for entry in kept_entries {
        out.extend_from_slice(entry);
    }
    Ok((out, true))
}

fn rewrite_iprp(payload: &[u8], removed: &HashSet<u32>) -> Result<(Vec<u8>, bool)> {
    let children = parse_boxes(payload)?;
    let mut out_children = Vec::new();
    let mut changed = false;
    for child in children {
        if &child.typ == b"ipma" {
            let (new_payload, ch) = rewrite_ipma(child.payload, removed)?;
            if ch {
                changed = true;
                out_children.extend(make_box(child.typ, &new_payload));
            } else {
                out_children.extend_from_slice(child.raw);
            }
        } else {
            out_children.extend_from_slice(child.raw);
        }
    }
    if !changed {
        return Ok((payload.to_vec(), false));
    }
    Ok((out_children, true))
}

fn rewrite_meta(payload: &[u8], removed: &HashSet<u32>) -> Result<(Vec<u8>, Vec<String>, bool)> {
    if payload.len() < 4 {
        return Err(invalid("truncated meta box"));
    }
    let children = parse_boxes(&payload[4..])?;
    let mut out_children = Vec::new();
    let mut descriptions = Vec::new();
    let mut changed = false;
    for child in children {
        let (new_payload, child_changed) = match &child.typ {
            b"iinf" => {
                let (payload, descs, ch) = rewrite_iinf(child.payload, removed)?;
                descriptions.extend(descs);
                (payload, ch)
            }
            b"iloc" => rewrite_iloc(child.payload, removed)?,
            b"iref" => rewrite_iref(child.payload, removed)?,
            b"iprp" => rewrite_iprp(child.payload, removed)?,
            b"pitm" => {
                if child.payload.len() >= 4 {
                    let version = child.payload[0];
                    let mut pos = 4usize;
                    let id_size = if version == 0 { 2 } else { 4 };
                    let primary = read_uint(child.payload, &mut pos, id_size)? as u32;
                    if removed.contains(&primary) {
                        return Err(invalid("primary HEIC item is a metadata item"));
                    }
                }
                (child.payload.to_vec(), false)
            }
            _ => (child.payload.to_vec(), false),
        };
        if child_changed {
            changed = true;
            out_children.extend(make_box(child.typ, &new_payload));
        } else {
            out_children.extend_from_slice(child.raw);
        }
    }
    if !changed {
        return Ok((payload.to_vec(), descriptions, false));
    }
    let mut out = payload[..4].to_vec();
    out.extend_from_slice(&out_children);
    Ok((out, descriptions, true))
}

pub fn strip(data: &[u8]) -> Result<StripOutcome> {
    let top = parse_boxes(data)?;
    let mut out = Vec::with_capacity(data.len());
    let mut removed = Vec::new();
    let mut notes = Vec::new();
    let mut changed = false;
    for boxy in top {
        if &boxy.typ != b"meta" {
            out.extend_from_slice(boxy.raw);
            continue;
        }
        let items = inspect(data)?;
        if items.is_empty() {
            out.extend_from_slice(boxy.raw);
            continue;
        }
        // Collect metadata item IDs from the meta children.
        if boxy.payload.len() < 4 {
            return Err(invalid("truncated meta box"));
        }
        let children = parse_boxes(&boxy.payload[4..])?;
        let mut removed_ids = HashSet::new();
        for child in children {
            if &child.typ == b"iinf" {
                for item in parse_iinf_items(child.payload)? {
                    if is_metadata_item(&item) {
                        removed_ids.insert(item.id);
                    }
                }
            }
        }
        if removed_ids.is_empty() {
            out.extend_from_slice(boxy.raw);
            continue;
        }
        let (new_payload, descs, meta_changed) = rewrite_meta(boxy.payload, &removed_ids)?;
        if meta_changed {
            changed = true;
            removed.extend(descs);
            out.extend(make_box(boxy.typ, &new_payload));
        } else {
            out.extend_from_slice(boxy.raw);
        }
    }
    if changed {
        notes.push("HEIC metadata item references removed; mdat payload untouched".into());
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
