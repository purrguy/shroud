use shroud_common::{MetadataEntry, Result, ShroudError, StripOutcome};

struct Boxy<'a> {
    typ: [u8; 4],
    raw: &'a [u8],
    payload: &'a [u8],
    start: usize,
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
            start: pos,
        });
        pos = end;
    }
    Ok(boxes)
}

fn make_box(typ: [u8; 4], payload: &[u8]) -> Vec<u8> {
    if payload.len() + 8 <= u32::MAX as usize {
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

fn fourcc(typ: &[u8; 4]) -> String {
    let printable = typ.iter().all(|b| (0x20..=0x7E).contains(b));
    if printable {
        String::from_utf8_lossy(typ).to_string()
    } else {
        format!("{:02X}{:02X}{:02X}{:02X}", typ[0], typ[1], typ[2], typ[3])
    }
}

fn is_container(typ: &[u8; 4]) -> bool {
    matches!(
        typ,
        b"moov"
            | b"trak"
            | b"mdia"
            | b"minf"
            | b"stbl"
            | b"edts"
            | b"dinf"
            | b"mvex"
            | b"moof"
            | b"traf"
            | b"mfra"
    )
}

fn is_xmp_uuid(payload: &[u8]) -> bool {
    const XMP_UUID: [u8; 16] = [
        0xBE, 0x7A, 0xCF, 0xCB, 0x97, 0xA9, 0x42, 0xE8, 0x9C, 0x71, 0x99, 0x94, 0x91, 0xE3, 0xAF,
        0xAC,
    ];
    if payload.len() < 16 {
        return false;
    }
    if payload[..16] == XMP_UUID {
        return true;
    }
    let text = &payload[16..];
    text.windows(25).any(|window| {
        window == b"http://ns.adobe.com/xap/" || window == b"http://ns.adobe.com/xmp/"
    }) || payload
        .windows(28)
        .any(|window| window == b"http://ns.adobe.com/xap/1.0/")
}

fn inspect_boxes(data: &[u8], entries: &mut Vec<MetadataEntry>) -> Result<()> {
    for boxy in parse_boxes(data)? {
        let name = fourcc(&boxy.typ);
        if &boxy.typ == b"udta" {
            let mut child_names = Vec::new();
            if let Ok(children) = parse_boxes(boxy.payload) {
                for child in children {
                    child_names.push(fourcc(&child.typ));
                }
            }
            let detail = if child_names.is_empty() {
                "user data box".to_string()
            } else {
                format!("user data: {}", child_names.join(", "))
            };
            entries.push(MetadataEntry {
                kind: "mp4".into(),
                name: "udta".into(),
                detail,
                bytes: boxy.raw.len() as u64,
                strippable: true,
            });
        } else if &boxy.typ == b"meta" {
            entries.push(MetadataEntry {
                kind: "mp4".into(),
                name: "meta".into(),
                detail: "metadata box".into(),
                bytes: boxy.raw.len() as u64,
                strippable: true,
            });
        } else if &boxy.typ == b"uuid" && is_xmp_uuid(boxy.payload) {
            entries.push(MetadataEntry {
                kind: "mp4".into(),
                name: "uuid".into(),
                detail: "XMP metadata".into(),
                bytes: boxy.raw.len() as u64,
                strippable: true,
            });
        } else if is_container(&boxy.typ) {
            inspect_boxes(boxy.payload, entries)?;
        } else {
            let _ = name;
        }
    }
    Ok(())
}

pub fn inspect(data: &[u8]) -> Result<Vec<MetadataEntry>> {
    let mut entries = Vec::new();
    inspect_boxes(data, &mut entries)?;
    Ok(entries)
}

fn rewrite_boxes(data: &[u8], changed: &mut bool, removed: &mut Vec<String>) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    for boxy in parse_boxes(data)? {
        let name = fourcc(&boxy.typ);
        if &boxy.typ == b"udta" || &boxy.typ == b"meta" {
            *changed = true;
            removed.push(name);
            continue;
        }
        if &boxy.typ == b"uuid" && is_xmp_uuid(boxy.payload) {
            *changed = true;
            removed.push("uuid XMP".into());
            continue;
        }
        if is_container(&boxy.typ) {
            let before = *changed;
            let new_payload = rewrite_boxes(boxy.payload, changed, removed)?;
            if *changed != before || new_payload != boxy.payload {
                out.extend(make_box(boxy.typ, &new_payload));
            } else {
                out.extend_from_slice(boxy.raw);
            }
        } else {
            out.extend_from_slice(boxy.raw);
        }
    }
    Ok(out)
}

fn mdat_ranges(boxes: &[Boxy<'_>]) -> Vec<(usize, usize)> {
    boxes
        .iter()
        .filter(|boxy| &boxy.typ == b"mdat")
        .map(|boxy| (boxy.start, boxy.start + boxy.raw.len()))
        .collect()
}

fn adjust_offset(offset: u64, old_mdats: &[(usize, usize)], new_mdats: &[(usize, usize)]) -> u64 {
    for (index, (old_start, old_end)) in old_mdats.iter().enumerate() {
        if offset >= *old_start as u64 && offset < *old_end as u64 {
            if let Some((new_start, _)) = new_mdats.get(index) {
                let delta = *new_start as i128 - *old_start as i128;
                let adjusted = offset as i128 + delta;
                if adjusted >= 0 {
                    return adjusted as u64;
                }
            }
            break;
        }
    }
    offset
}

fn patch_chunk_offset_box(
    typ: [u8; 4],
    payload: &[u8],
    old_mdats: &[(usize, usize)],
    new_mdats: &[(usize, usize)],
    wide: bool,
) -> Result<(Vec<u8>, bool)> {
    if payload.len() < 8 {
        return Err(invalid("truncated chunk offset box"));
    }
    let count = u32::from_be_bytes([payload[4], payload[5], payload[6], payload[7]]) as usize;
    let entry_size = if wide { 8usize } else { 4usize };
    let entries_end = 8usize
        .checked_add(count.saturating_mul(entry_size))
        .ok_or_else(|| invalid("chunk offset table overflow"))?;
    if entries_end > payload.len() {
        return Err(invalid("truncated chunk offset table"));
    }
    let mut out = payload.to_vec();
    let mut changed = false;
    for index in 0..count {
        let pos = 8 + index * entry_size;
        let old = if wide {
            u64::from_be_bytes([
                payload[pos],
                payload[pos + 1],
                payload[pos + 2],
                payload[pos + 3],
                payload[pos + 4],
                payload[pos + 5],
                payload[pos + 6],
                payload[pos + 7],
            ])
        } else {
            u32::from_be_bytes([
                payload[pos],
                payload[pos + 1],
                payload[pos + 2],
                payload[pos + 3],
            ]) as u64
        };
        let adjusted = adjust_offset(old, old_mdats, new_mdats);
        if adjusted != old {
            changed = true;
            if wide {
                out[pos..pos + 8].copy_from_slice(&adjusted.to_be_bytes());
            } else {
                if adjusted > u32::MAX as u64 {
                    return Err(invalid("32-bit chunk offset overflow"));
                }
                out[pos..pos + 4].copy_from_slice(&(adjusted as u32).to_be_bytes());
            }
        }
    }
    let _ = typ;
    Ok((out, changed))
}

fn patch_chunk_offsets(
    data: &[u8],
    old_mdats: &[(usize, usize)],
    new_mdats: &[(usize, usize)],
) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(data.len());
    for boxy in parse_boxes(data)? {
        if &boxy.typ == b"stco" || &boxy.typ == b"co64" {
            let wide = &boxy.typ == b"co64";
            let (new_payload, changed) =
                patch_chunk_offset_box(boxy.typ, boxy.payload, old_mdats, new_mdats, wide)?;
            if changed {
                out.extend(make_box(boxy.typ, &new_payload));
            } else {
                out.extend_from_slice(boxy.raw);
            }
        } else if is_container(&boxy.typ) {
            let new_payload = patch_chunk_offsets(boxy.payload, old_mdats, new_mdats)?;
            if new_payload != boxy.payload {
                out.extend(make_box(boxy.typ, &new_payload));
            } else {
                out.extend_from_slice(boxy.raw);
            }
        } else {
            out.extend_from_slice(boxy.raw);
        }
    }
    Ok(out)
}

pub fn strip(data: &[u8]) -> Result<StripOutcome> {
    let old_boxes = parse_boxes(data)?;
    let old_mdats = mdat_ranges(&old_boxes);
    let mut changed = false;
    let mut removed = Vec::new();
    let out = rewrite_boxes(data, &mut changed, &mut removed)?;
    if !changed {
        return Ok(StripOutcome {
            bytes: data.to_vec(),
            removed: Vec::new(),
            notes: Vec::new(),
        });
    }
    let new_boxes = parse_boxes(&out)?;
    let new_mdats = mdat_ranges(&new_boxes);
    if old_mdats.len() != new_mdats.len() {
        return Err(invalid(
            "mdat box structure changed during metadata removal",
        ));
    }
    let patched = patch_chunk_offsets(&out, &old_mdats, &new_mdats)?;
    Ok(StripOutcome {
        bytes: patched,
        removed,
        notes: vec![
            "mdat payload bytes kept identical; chunk offset tables adjusted for shifted mdat"
                .into(),
        ],
    })
}
