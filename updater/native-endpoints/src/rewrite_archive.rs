use flate2::bufread::DeflateDecoder;
use serde_json::{json, Value};
use std::io::Read;

fn number(input: &mut &[u8]) -> Option<u64> {
    let first = *input.first()?;
    let extra = first.leading_ones() as usize;
    let bits = 7usize.saturating_sub(extra);
    let mut tail = [0; 8];
    tail[..extra].copy_from_slice(input.get(1..=extra)?);
    *input = input.get(extra + 1..)?;
    let bias: u64 = (1..=extra).map(|i| 1u64 << (7 * i)).sum();
    let high = u64::from_le_bytes(tail);
    if high > u64::MAX >> bits {
        return None;
    }
    ((high << bits) | u64::from(first & ((1 << bits) - 1))).checked_add(bias)
}

fn joaat(bytes: &[u8]) -> u32 {
    let mut hash = 0u32;
    for &byte in bytes {
        hash = hash.wrapping_add(u32::from(byte));
        hash = hash.wrapping_add(hash << 10);
        hash ^= hash >> 6;
    }
    hash = hash.wrapping_add(hash << 3);
    hash ^= hash >> 11;
    hash.wrapping_add(hash << 15)
}

fn offset_rows(mut archive: &[u8]) -> Option<Option<Vec<Value>>> {
    let _timestamp = number(&mut archive)?;
    let size = number(&mut archive)?;
    if size > 16 * 1024 * 1024 {
        return None;
    }
    let mut unpacked = Vec::new();
    DeflateDecoder::new(archive).take(size + 1).read_to_end(&mut unpacked).ok()?;
    if unpacked.len() as u64 != size {
        return None;
    }
    let key = joaat(b"OpenWF/vv/off/GameHttpRequest_body.json");
    let mut records = unpacked.as_slice();
    let mut selected = None;
    while !records.is_empty() {
        let record_key = u32::from_le_bytes(records.get(..4)?.try_into().ok()?);
        records = &records[4..];
        let len = usize::try_from(number(&mut records)?).ok()?;
        let mut data = records.get(..len)?;
        records = &records[len..];
        if record_key == key {
            let mut rows = Vec::new();
            while !data.is_empty() {
                rows.push(json!({"minimumVersion": number(&mut data)?, "bodyOffset": number(&mut data)?}));
            }
            selected = Some(rows);
        }
    }
    Some(selected)
}

pub(super) fn hotfix(bytes: &[u8]) -> Value {
    let Some(header) = bytes.get(..5) else {
        return json!({"status": "invalid-header"});
    };
    let title_matches = header[..4] == joaat(b"OpenWF Bootstrapper v0.13.6").to_le_bytes();
    match offset_rows(&bytes[5..]) {
        Some(entries) => json!({
            "status": "archive-records-decoded", "reviewedBootstrapperTitleMatches": title_matches,
            "bodyOffsetRows": entries, "activeArchiveAcceptance": "unverified"
        }),
        None => json!({"status": "archive-decode-unresolved", "reviewedBootstrapperTitleMatches": title_matches}),
    }
}

pub(super) fn reviewed_builtin(bytes: &[u8]) -> Value {
    // Archive prefix from owf_archive_data.inc for the pinned deployment DLL.
    const PREFIX: [u8; 12] = [0xf4, 0xa7, 0xe0, 0x5b, 0x0b, 0xdd, 0x7d, 0x21, 0xec, 0x7d, 0x09, 0x78];
    let mut matches = bytes.windows(PREFIX.len()).enumerate().filter(|(_, slice)| *slice == PREFIX);
    if let Some((offset, _)) = matches.next() {
        if matches.next().is_none() {
            if let Some(entries) = offset_rows(&bytes[offset..]) {
                return json!({"status": "archive-records-decoded", "fileOffset": offset, "bodyOffsetRows": entries});
            }
        }
    }
    json!({"status": "archive-location-or-decode-unresolved"})
}
