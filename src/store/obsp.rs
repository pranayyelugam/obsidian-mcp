use std::collections::BTreeMap;
use std::io::{Read, Seek, SeekFrom};

use crate::error::{VaultError, VaultResult};
use crate::store::models::{OBSP_FORMAT_VERSION, ObspFooter, ScratchpadBlob};

pub const OBSP_HEADER_MAGIC: &[u8; 8] = b"OBSPv1\0\0";
pub const OBSP_HEADER_LEN: usize = 16;
pub const OBSP_TRAILER_MAGIC: &[u8; 4] = b"OBSP";
pub const OBSP_TRAILER_LEN: usize = 48;

pub const OBSP_RECORD_KIND_SCRATCHPAD_BLOB: u8 = 1;
pub const OBSP_RECORD_FRAME_HEADER_LEN: usize = 40;

/// Write the 16-byte `OBSPv1` header into `buf`.
pub fn write_obsp_header(buf: &mut Vec<u8>) {
    buf.extend_from_slice(OBSP_HEADER_MAGIC);
    buf.extend_from_slice(&0_u32.to_le_bytes()); // flags
    buf.extend_from_slice(&0_u32.to_le_bytes()); // reserved
}

/// Validate the 16-byte `OBSPv1` header at the start of an in-memory buffer or reader.
pub fn validate_obsp_header_bytes(header: &[u8]) -> VaultResult<()> {
    if header.len() < OBSP_HEADER_LEN {
        return Err(VaultError::internal("corrupt OBSP store: truncated header"));
    }
    if &header[..8] != OBSP_HEADER_MAGIC {
        return Err(VaultError::internal("corrupt OBSP store: bad header magic"));
    }
    Ok(())
}

/// Append a single framed [`ScratchpadBlob`] record to `buf`.
///
/// Returns `(payload_offset, payload_len, payload_blake3)` where `payload_offset` points
/// directly to the `postcard`-encoded payload bytes (immediately after the 40-byte frame header).
pub fn append_obsp_frame(
    buf: &mut Vec<u8>,
    blob: &ScratchpadBlob,
) -> VaultResult<(u64, u32, [u8; 32])> {
    let payload = postcard::to_allocvec(blob)
        .map_err(|e| VaultError::internal(format!("failed to encode scratchpad blob: {e}")))?;
    let payload_len = u32::try_from(payload.len())
        .map_err(|_| VaultError::limit_exceeded("scratchpad blob exceeds 4 GiB OBSP limit"))?;
    let payload_blake3 = *blake3::hash(&payload).as_bytes();

    buf.extend_from_slice(&payload_len.to_le_bytes());
    buf.push(OBSP_RECORD_KIND_SCRATCHPAD_BLOB);
    buf.extend_from_slice(&[0_u8; 3]);
    buf.extend_from_slice(&payload_blake3);

    let payload_offset = buf.len() as u64;
    buf.extend_from_slice(&payload);

    Ok((payload_offset, payload_len, payload_blake3))
}

/// Encode and append `footer` plus the 48-byte `OBSP` trailer to `buf`.
///
/// Returns `(footer_offset, updated_footer_with_merkle)`.
pub fn append_obsp_footer_and_trailer(
    buf: &mut Vec<u8>,
    footer: &ObspFooter,
) -> VaultResult<(u64, ObspFooter)> {
    let mut finalized = footer.clone();
    finalized.format_version = OBSP_FORMAT_VERSION;
    finalized.merkle_root = finalized.compute_merkle_root();

    let footer_bytes = postcard::to_allocvec(&finalized)
        .map_err(|e| VaultError::internal(format!("failed to encode OBSP footer: {e}")))?;
    let footer_len = u32::try_from(footer_bytes.len())
        .map_err(|_| VaultError::limit_exceeded("OBSP footer exceeds 4 GiB limit"))?;
    let footer_offset = buf.len() as u64;
    let footer_blake3 = *blake3::hash(&footer_bytes).as_bytes();

    buf.extend_from_slice(&footer_bytes);
    buf.extend_from_slice(&footer_offset.to_le_bytes());
    buf.extend_from_slice(&footer_len.to_le_bytes());
    buf.extend_from_slice(&footer_blake3);
    buf.extend_from_slice(OBSP_TRAILER_MAGIC);

    Ok((footer_offset, finalized))
}

/// Read and integrity-verify the [`ObspFooter`] index in O(1) seeks.
pub fn read_footer<R: Read + Seek>(reader: &mut R, total_len: u64) -> VaultResult<ObspFooter> {
    let (footer, _) = read_footer_with_offset(reader, total_len)?;
    Ok(footer)
}

/// Read and integrity-verify the [`ObspFooter`] along with its `footer_offset` byte position.
pub fn read_footer_with_offset<R: Read + Seek>(
    reader: &mut R,
    total_len: u64,
) -> VaultResult<(ObspFooter, u64)> {
    let min_len = (OBSP_HEADER_LEN + OBSP_TRAILER_LEN) as u64;
    if total_len < min_len {
        return Err(VaultError::internal(format!(
            "corrupt OBSP store: file length {total_len} smaller than minimum {min_len}"
        )));
    }

    let trailer_pos = total_len - OBSP_TRAILER_LEN as u64;
    reader
        .seek(SeekFrom::Start(trailer_pos))
        .map_err(|e| VaultError::internal(format!("failed to seek OBSP trailer: {e}")))?;

    let mut trailer = [0_u8; OBSP_TRAILER_LEN];
    reader
        .read_exact(&mut trailer)
        .map_err(|e| VaultError::internal(format!("failed to read OBSP trailer: {e}")))?;

    if &trailer[44..48] != OBSP_TRAILER_MAGIC {
        return Err(VaultError::internal(
            "corrupt OBSP store: invalid trailer magic",
        ));
    }

    let footer_offset = u64::from_le_bytes(trailer[0..8].try_into().unwrap_or([0; 8]));
    let footer_len = u32::from_le_bytes(trailer[8..12].try_into().unwrap_or([0; 4]));
    let mut expected_blake3 = [0_u8; 32];
    expected_blake3.copy_from_slice(&trailer[12..44]);

    let footer_end = footer_offset
        .checked_add(u64::from(footer_len))
        .ok_or_else(|| VaultError::internal("corrupt OBSP store: footer offset overflow"))?;
    if footer_offset < OBSP_HEADER_LEN as u64 || footer_end > trailer_pos {
        return Err(VaultError::internal(
            "corrupt OBSP store: footer bounds out of range",
        ));
    }

    reader
        .seek(SeekFrom::Start(footer_offset))
        .map_err(|e| VaultError::internal(format!("failed to seek OBSP footer: {e}")))?;

    let mut footer_bytes = vec![0_u8; footer_len as usize];
    reader
        .read_exact(&mut footer_bytes)
        .map_err(|e| VaultError::internal(format!("failed to read OBSP footer: {e}")))?;

    let actual_blake3 = blake3::hash(&footer_bytes);
    if actual_blake3.as_bytes() != &expected_blake3 {
        return Err(VaultError::internal(
            "corrupt OBSP store: footer BLAKE3 mismatch",
        ));
    }

    let footer: ObspFooter = postcard::from_bytes(&footer_bytes).map_err(|e| {
        VaultError::internal(format!("corrupt OBSP store: decode footer failed: {e}"))
    })?;

    if footer.format_version != OBSP_FORMAT_VERSION {
        return Err(VaultError::internal(format!(
            "unsupported OBSP format version: {}",
            footer.format_version
        )));
    }

    Ok((footer, footer_offset))
}

/// Fetch and integrity-verify a single [`ScratchpadBlob`] in O(1) via seek + `read_exact`.
pub fn read_scratchpad_blob_at<R: Read + Seek>(
    reader: &mut R,
    offset: u64,
    len: u32,
    expected_blake3: &[u8; 32],
) -> VaultResult<ScratchpadBlob> {
    if offset < (OBSP_HEADER_LEN + OBSP_RECORD_FRAME_HEADER_LEN) as u64 || len == 0 {
        return Err(VaultError::internal(
            "corrupt OBSP blob pointer: invalid offset or zero length",
        ));
    }

    reader
        .seek(SeekFrom::Start(offset))
        .map_err(|e| VaultError::internal(format!("failed to seek OBSP blob: {e}")))?;

    let mut buf = vec![0_u8; len as usize];
    reader
        .read_exact(&mut buf)
        .map_err(|e| VaultError::internal(format!("failed to read OBSP blob: {e}")))?;

    let actual = blake3::hash(&buf);
    if actual.as_bytes() != expected_blake3 {
        return Err(VaultError::internal(
            "corrupt OBSP blob: BLAKE3 verification failed",
        ));
    }

    postcard::from_bytes::<ScratchpadBlob>(&buf)
        .map_err(|e| VaultError::internal(format!("corrupt OBSP blob: decode failed: {e}")))
}

/// Encode a clean, compacted OBSPv1 binary image with zero dead bytes.
///
/// Updates every [`ScratchpadMeta`](crate::store::models::ScratchpadMeta) in the returned
/// [`ObspFooter`] with exact `blob_offset`, `blob_len`, `blob_blake3`, resets `dead_bytes = 0`,
/// sets `live_blob_bytes`, and recomputes `merkle_root`.
pub fn encode_obsp_image(
    footer: &ObspFooter,
    blobs: &BTreeMap<String, ScratchpadBlob>,
) -> VaultResult<(Vec<u8>, ObspFooter)> {
    let mut buf = Vec::with_capacity(OBSP_HEADER_LEN + OBSP_TRAILER_LEN + 256);
    write_obsp_header(&mut buf);

    let mut next_footer = footer.clone();
    let mut live_blob_bytes: u64 = 0;

    for (id, meta) in &mut next_footer.scratchpads {
        let blob = blobs.get(id).ok_or_else(|| {
            VaultError::internal(format!(
                "missing scratchpad blob '{id}' during OBSP image compaction"
            ))
        })?;
        let (offset, len, hash) = append_obsp_frame(&mut buf, blob)?;
        meta.blob_offset = offset;
        meta.blob_len = len;
        meta.blob_blake3 = hash;
        live_blob_bytes = live_blob_bytes.saturating_add(u64::from(len));
    }

    next_footer.dead_bytes = 0;
    next_footer.live_blob_bytes = live_blob_bytes;

    let (_, finalized_footer) = append_obsp_footer_and_trailer(&mut buf, &next_footer)?;
    Ok((buf, finalized_footer))
}
