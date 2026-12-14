use crate::error::{VaultError, VaultResult};
use std::collections::{HashMap, HashSet};

/// Maximum allowed compressed Base64 input size in bytes (8 MiB).
pub const MAX_LZ_INPUT_BYTES: usize = 8 * 1024 * 1024;

/// Maximum allowed decompressed output size in bytes (32 MiB) to reject decompression bombs.
pub const MAX_DECOMPRESSED_BYTES: usize = 32 * 1024 * 1024;

const NO_PARENT: u32 = u32::MAX;

const KEY_STR_BASE64: &[u8; 65] =
    b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/=";

#[inline]
fn base64_value(byte: u8) -> VaultResult<u8> {
    match byte {
        b'A'..=b'Z' => Ok(byte - b'A'),
        b'a'..=b'z' => Ok(byte - b'a' + 26),
        b'0'..=b'9' => Ok(byte - b'0' + 52),
        b'+' => Ok(62),
        b'/' => Ok(63),
        b'=' => Ok(64),
        _ => Err(VaultError::validation(format!(
            "invalid Base64 character (0x{byte:02x}) in LZ-String payload"
        ))),
    }
}

#[inline]
fn utf8_byte_cost(unit: u16) -> usize {
    if unit < 0x80 {
        1
    } else if unit < 0x800 {
        2
    } else if (0xD800..=0xDFFF).contains(&unit) {
        // A valid surrogate pair is 2 UTF-16 code units = 4 UTF-8 bytes (2 bytes per unit).
        2
    } else {
        3
    }
}

#[inline]
fn write_bits(
    mut value: u32,
    num_bits: u32,
    data: &mut Vec<u8>,
    data_val: &mut u32,
    data_pos: &mut u32,
) {
    for _ in 0..num_bits {
        *data_val = (*data_val << 1) | (value & 1);
        if *data_pos == 5 {
            *data_pos = 0;
            data.push(KEY_STR_BASE64[*data_val as usize]);
            *data_val = 0;
        } else {
            *data_pos += 1;
        }
        value >>= 1;
    }
}

#[inline]
fn maybe_enlarge(enlarge_in: &mut u64, num_bits: &mut u32) {
    *enlarge_in -= 1;
    if *enlarge_in == 0 {
        *enlarge_in = 1u64 << *num_bits;
        *num_bits += 1;
    }
}

#[derive(Clone, Copy)]
struct WordState {
    code: u32,
    first_char: u16,
    is_single: bool,
}

/// Compresses a UTF-8 string using Pieroxy LZ-String Base64 encoding,
/// producing output byte-for-byte compatible with `LZString.compressToBase64`.
pub fn compress_to_base64(input: &str) -> String {
    let mut single_code: HashMap<u16, u32> = HashMap::new();
    let mut to_create: HashSet<u16> = HashSet::new();
    let mut pair_code: HashMap<(u32, u16), u32> = HashMap::new();
    let mut w: Option<WordState> = None;
    let mut enlarge_in: u64 = 2;
    let mut dict_size: u32 = 3;
    let mut num_bits: u32 = 2;
    let mut data: Vec<u8> = Vec::new();
    let mut data_val: u32 = 0;
    let mut data_pos: u32 = 0;

    let emit_w = |word: WordState,
                  to_create: &mut HashSet<u16>,
                  enlarge_in: &mut u64,
                  num_bits: &mut u32,
                  data: &mut Vec<u8>,
                  data_val: &mut u32,
                  data_pos: &mut u32| {
        if word.is_single && to_create.remove(&word.first_char) {
            if word.first_char < 256 {
                write_bits(0, *num_bits, data, data_val, data_pos);
                write_bits(u32::from(word.first_char), 8, data, data_val, data_pos);
            } else {
                write_bits(1, *num_bits, data, data_val, data_pos);
                write_bits(u32::from(word.first_char), 16, data, data_val, data_pos);
            }
            maybe_enlarge(enlarge_in, num_bits);
        } else {
            write_bits(word.code, *num_bits, data, data_val, data_pos);
        }
        maybe_enlarge(enlarge_in, num_bits);
    };

    for c in input.encode_utf16() {
        let c_code = *single_code.entry(c).or_insert_with(|| {
            let id = dict_size;
            dict_size += 1;
            to_create.insert(c);
            id
        });

        match w {
            None => {
                w = Some(WordState {
                    code: c_code,
                    first_char: c,
                    is_single: true,
                });
            }
            Some(word) => {
                if let Some(&wc_code) = pair_code.get(&(word.code, c)) {
                    w = Some(WordState {
                        code: wc_code,
                        first_char: word.first_char,
                        is_single: false,
                    });
                } else {
                    emit_w(
                        word,
                        &mut to_create,
                        &mut enlarge_in,
                        &mut num_bits,
                        &mut data,
                        &mut data_val,
                        &mut data_pos,
                    );
                    pair_code.insert((word.code, c), dict_size);
                    dict_size += 1;
                    w = Some(WordState {
                        code: c_code,
                        first_char: c,
                        is_single: true,
                    });
                }
            }
        }
    }

    if let Some(word) = w {
        emit_w(
            word,
            &mut to_create,
            &mut enlarge_in,
            &mut num_bits,
            &mut data,
            &mut data_val,
            &mut data_pos,
        );
    }

    // End-of-stream marker (2)
    write_bits(2, num_bits, &mut data, &mut data_val, &mut data_pos);

    // Flush remaining bits in the final 6-bit Base64 char
    loop {
        data_val <<= 1;
        if data_pos == 5 {
            data.push(KEY_STR_BASE64[data_val as usize]);
            break;
        }
        data_pos += 1;
    }

    let padding = match data.len() % 4 {
        0 => 0,
        1 => 3,
        2 => 2,
        3 => 1,
        _ => unreachable!(),
    };
    data.extend(std::iter::repeat_n(b'=', padding));

    // Safety: all bytes pushed into `data` come from `KEY_STR_BASE64`, which is pure ASCII.
    String::from_utf8(data).expect("Base64 output is valid ASCII")
}

struct BitReader {
    bytes: Vec<u8>,
    val: u8,
    position: u8,
    index: usize,
}

impl BitReader {
    fn new(input: &str) -> VaultResult<Self> {
        if input.len() > MAX_LZ_INPUT_BYTES {
            return Err(VaultError::limit_exceeded(format!(
                "compressed LZ-String input ({} bytes) exceeds {} byte limit",
                input.len(),
                MAX_LZ_INPUT_BYTES
            )));
        }

        let mut bytes = Vec::with_capacity(input.len());
        let mut seen_padding = false;
        for ch in input.chars() {
            if ch.is_whitespace() {
                continue;
            }
            if !ch.is_ascii() {
                return Err(VaultError::validation(
                    "non-ASCII character in LZ-String Base64 payload",
                ));
            }
            let b = ch as u8;
            let v = base64_value(b)?;
            if v == 64 {
                seen_padding = true;
            } else if seen_padding {
                return Err(VaultError::validation(
                    "unexpected Base64 data after '=' padding in LZ-String payload",
                ));
            }
            bytes.push(b);
        }

        if bytes.is_empty() {
            return Err(VaultError::validation("empty LZ-String Base64 payload"));
        }

        let first = base64_value(bytes[0])?;
        if first == 64 {
            return Err(VaultError::validation(
                "unexpected '=' padding at start of LZ-String Base64 payload",
            ));
        }

        Ok(Self {
            bytes,
            val: first,
            position: 32,
            index: 1,
        })
    }

    fn read_bits(&mut self, n: u32) -> VaultResult<u32> {
        let mut bits: u32 = 0;
        let maxpower: u64 = 1u64 << n;
        let mut power: u64 = 1;

        while power != maxpower {
            if self.position == 0 {
                if self.index >= self.bytes.len() {
                    return Err(VaultError::validation("truncated LZ-String Base64 stream"));
                }
                let next_val = base64_value(self.bytes[self.index])?;
                if next_val == 64 {
                    return Err(VaultError::validation(
                        "truncated LZ-String Base64 stream before padding",
                    ));
                }
                self.val = next_val;
                self.position = 32;
                self.index += 1;
            }

            let resb = (self.val & self.position) != 0;
            self.position >>= 1;
            if resb {
                bits |= power as u32;
            }
            power <<= 1;
        }

        Ok(bits)
    }
}

#[derive(Clone, Copy)]
struct DictNode {
    parent: u32,
    unit: u16,
    first_unit: u16,
    utf16_len: usize,
    utf8_cost: usize,
}

fn reconstruct_entry(
    dictionary: &[DictNode],
    idx: usize,
    extra_unit: Option<u16>,
    scratch: &mut Vec<u16>,
) -> VaultResult<()> {
    let base_node = dictionary
        .get(idx)
        .copied()
        .ok_or_else(|| VaultError::validation("corrupted LZ-String dictionary index"))?;
    let total_len = base_node
        .utf16_len
        .checked_add(usize::from(extra_unit.is_some()))
        .ok_or_else(|| VaultError::limit_exceeded("LZ-String entry length overflow"))?;
    scratch.resize(total_len, 0);
    let mut cur = idx as u32;
    for pos in (0..base_node.utf16_len).rev() {
        let node = dictionary
            .get(cur as usize)
            .ok_or_else(|| VaultError::validation("corrupted LZ-String dictionary chain"))?;
        scratch[pos] = node.unit;
        cur = node.parent;
    }
    if cur != NO_PARENT {
        return Err(VaultError::validation(
            "corrupted LZ-String dictionary chain length",
        ));
    }
    if let Some(u) = extra_unit {
        scratch[base_node.utf16_len] = u;
    }
    Ok(())
}

/// Decompresses a Pieroxy LZ-String Base64 payload (stripping whitespace/newlines),
/// enforcing [`MAX_DECOMPRESSED_BYTES`] to reject decompression bombs with [`ErrorCode::LimitExceeded`].
pub fn decompress_from_base64(input: &str) -> VaultResult<String> {
    let mut reader = BitReader::new(input)?;

    let mut dictionary: Vec<DictNode> = vec![
        DictNode {
            parent: NO_PARENT,
            unit: 0,
            first_unit: 0,
            utf16_len: 1,
            utf8_cost: 1,
        },
        DictNode {
            parent: NO_PARENT,
            unit: 1,
            first_unit: 1,
            utf16_len: 1,
            utf8_cost: 1,
        },
        DictNode {
            parent: NO_PARENT,
            unit: 2,
            first_unit: 2,
            utf16_len: 1,
            utf8_cost: 1,
        },
        DictNode {
            parent: NO_PARENT,
            unit: 0,
            first_unit: 0,
            utf16_len: 0,
            utf8_cost: 0,
        },
    ];
    let mut enlarge_in: u64 = 4;
    let mut dict_size: usize = 4;
    let mut num_bits: u32 = 3;

    let first_code = reader.read_bits(2)?;
    let first_char: u16 = match first_code {
        0 => reader.read_bits(8)? as u16,
        1 => reader.read_bits(16)? as u16,
        2 => return Ok(String::new()),
        _ => {
            return Err(VaultError::validation(
                "invalid LZ-String stream header code",
            ));
        }
    };

    let first_cost = utf8_byte_cost(first_char);
    if first_cost > MAX_DECOMPRESSED_BYTES {
        return Err(VaultError::limit_exceeded(
            "decompressed LZ-String output exceeds 32 MiB limit",
        ));
    }

    dictionary[3] = DictNode {
        parent: NO_PARENT,
        unit: first_char,
        first_unit: first_char,
        utf16_len: 1,
        utf8_cost: first_cost,
    };
    let mut w_idx: u32 = 3;
    let mut result: Vec<u16> = vec![first_char];
    let mut scratch: Vec<u16> = Vec::new();
    let mut total_utf8_bytes: usize = first_cost;

    loop {
        if num_bits > 30 {
            return Err(VaultError::limit_exceeded(
                "LZ-String bit width exceeded safe bounds",
            ));
        }

        let c_code = reader.read_bits(num_bits)? as usize;
        let idx = match c_code {
            0 => {
                let ch = reader.read_bits(8)? as u16;
                let cost = utf8_byte_cost(ch);
                if dictionary.len() >= (u32::MAX as usize) {
                    return Err(VaultError::limit_exceeded(
                        "LZ-String dictionary capacity exceeded",
                    ));
                }
                dictionary.push(DictNode {
                    parent: NO_PARENT,
                    unit: ch,
                    first_unit: ch,
                    utf16_len: 1,
                    utf8_cost: cost,
                });
                dict_size += 1;
                maybe_enlarge(&mut enlarge_in, &mut num_bits);
                dict_size - 1
            }
            1 => {
                let ch = reader.read_bits(16)? as u16;
                let cost = utf8_byte_cost(ch);
                if dictionary.len() >= (u32::MAX as usize) {
                    return Err(VaultError::limit_exceeded(
                        "LZ-String dictionary capacity exceeded",
                    ));
                }
                dictionary.push(DictNode {
                    parent: NO_PARENT,
                    unit: ch,
                    first_unit: ch,
                    utf16_len: 1,
                    utf8_cost: cost,
                });
                dict_size += 1;
                maybe_enlarge(&mut enlarge_in, &mut num_bits);
                dict_size - 1
            }
            2 => break,
            other => other,
        };

        let w_node = dictionary[w_idx as usize];
        let (entry_len, entry_cost, entry_first_unit, is_kwkwk) = if idx < dictionary.len() {
            let node = dictionary[idx];
            (node.utf16_len, node.utf8_cost, node.first_unit, false)
        } else if idx == dict_size {
            let len = w_node.utf16_len.saturating_add(1);
            let cost = w_node
                .utf8_cost
                .saturating_add(utf8_byte_cost(w_node.first_unit));
            (len, cost, w_node.first_unit, true)
        } else {
            return Err(VaultError::validation(format!(
                "corrupted LZ-String dictionary reference {idx} (dict_size={dict_size})"
            )));
        };

        let new_utf8_bytes = total_utf8_bytes.saturating_add(entry_cost);
        let new_units_len = result.len().saturating_add(entry_len);
        if new_utf8_bytes > MAX_DECOMPRESSED_BYTES || new_units_len > MAX_DECOMPRESSED_BYTES {
            return Err(VaultError::limit_exceeded(format!(
                "decompressed LZ-String output exceeds {} byte limit",
                MAX_DECOMPRESSED_BYTES
            )));
        }

        if is_kwkwk {
            reconstruct_entry(
                &dictionary,
                w_idx as usize,
                Some(entry_first_unit),
                &mut scratch,
            )?;
        } else {
            reconstruct_entry(&dictionary, idx, None, &mut scratch)?;
        }

        result.extend_from_slice(&scratch);
        total_utf8_bytes = new_utf8_bytes;

        if dictionary.len() >= (u32::MAX as usize) {
            return Err(VaultError::limit_exceeded(
                "LZ-String dictionary capacity exceeded",
            ));
        }
        let dict_len = w_node.utf16_len.saturating_add(1);
        let dict_cost = w_node
            .utf8_cost
            .saturating_add(utf8_byte_cost(entry_first_unit));
        dictionary.push(DictNode {
            parent: w_idx,
            unit: entry_first_unit,
            first_unit: w_node.first_unit,
            utf16_len: dict_len,
            utf8_cost: dict_cost,
        });
        dict_size += 1;

        maybe_enlarge(&mut enlarge_in, &mut num_bits);
        w_idx = u32::try_from(idx).map_err(|_| {
            VaultError::limit_exceeded("LZ-String dictionary index exceeded u32 bounds")
        })?;
    }

    let decoded = String::from_utf16(&result).map_err(|_| {
        VaultError::validation("decompressed LZ-String output contains invalid UTF-16 surrogates")
    })?;
    if decoded.len() > MAX_DECOMPRESSED_BYTES {
        return Err(VaultError::limit_exceeded(format!(
            "decompressed LZ-String output ({} bytes) exceeds {} byte limit",
            decoded.len(),
            MAX_DECOMPRESSED_BYTES
        )));
    }
    Ok(decoded)
}

/// Wraps a string at 256-character intervals separated by `\n`,
/// matching Obsidian Excalidraw `compressed-json` block formatting.
pub fn wrap_256(s: &str) -> String {
    if s.is_empty() {
        return String::new();
    }
    let mut out = String::with_capacity(s.len() + s.len() / 256);
    let mut count = 0usize;
    for ch in s.chars() {
        if count == 256 {
            out.push('\n');
            count = 0;
        }
        out.push(ch);
        count += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::ErrorCode;

    #[test]
    fn round_trip_empty_string() {
        let compressed = compress_to_base64("");
        assert_eq!(compressed, "Q===");
        let decompressed = decompress_from_base64(&compressed).unwrap();
        assert_eq!(decompressed, "");
    }

    #[test]
    fn round_trip_ascii() {
        let samples = [
            "a",
            "Hello, World!",
            "The quick brown fox jumps over the lazy dog 0123456789.",
            r#"{"type":"excalidraw","version":2,"elements":[{"id":"abc","type":"rectangle"}]}"#,
        ];
        for sample in samples {
            let compressed = compress_to_base64(sample);
            let decompressed = decompress_from_base64(&compressed).unwrap();
            assert_eq!(decompressed, sample);
        }
    }

    #[test]
    fn round_trip_unicode_and_emoji() {
        let samples = [
            "こんにちは世界 🌍🚀✨",
            "Ελληνικά • Русский • العربية • 中文 • 👨‍👩‍👧‍👦",
            "Auth → JWT 🔑 ⇒ Vault ✅ (café naïve résumé)",
        ];
        for sample in samples {
            let compressed = compress_to_base64(sample);
            let decompressed = decompress_from_base64(&compressed).unwrap();
            assert_eq!(decompressed, sample);
        }
    }

    #[test]
    fn known_js_compatible_vectors() {
        // Verified against Pieroxy lz-string LZString.compressToBase64
        assert_eq!(compress_to_base64(""), "Q===");
        assert_eq!(compress_to_base64("a"), "IZA=");
        assert_eq!(
            compress_to_base64("Hello, World!"),
            "BIUwNmD2A0AEDqkBOYAmBCIA"
        );
        assert_eq!(
            decompress_from_base64("BIUwNmD2A0AEDqkBOYAmBCIA").unwrap(),
            "Hello, World!"
        );
        assert_eq!(decompress_from_base64("IZA=").unwrap(), "a");
        assert_eq!(compress_to_base64("🌍"), "jwblh9o=");
        assert_eq!(decompress_from_base64("jwblh9o=").unwrap(), "🌍");
        assert_eq!(
            compress_to_base64("こんにちは世界 🌍🚀✨"),
            "soMmSGTWDIhgyPYMhocoMq4AJA8G4WH3C8G4AL3AU5EA"
        );
        assert_eq!(
            decompress_from_base64("soMmSGTWDIhgyPYMhocoMq4AJA8G4WH3C8G4AL3AU5EA").unwrap(),
            "こんにちは世界 🌍🚀✨"
        );
    }

    #[test]
    fn strips_whitespace_and_newlines_when_decompressing() {
        let input = "This is a moderately long repeated payload for wrapping! ".repeat(20);
        let compressed = compress_to_base64(&input);
        let wrapped = wrap_256(&compressed);
        let with_crlf = wrapped.replace('\n', "\r\n  ");
        let decompressed = decompress_from_base64(&with_crlf).unwrap();
        assert_eq!(decompressed, input);
    }

    #[test]
    fn wrap_256_splits_at_256_chars() {
        let short = "abc";
        assert_eq!(wrap_256(short), "abc");

        let exact = "x".repeat(256);
        assert_eq!(wrap_256(&exact), exact);

        let multi = "y".repeat(520);
        let wrapped = wrap_256(&multi);
        let lines: Vec<&str> = wrapped.split('\n').collect();
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0].len(), 256);
        assert_eq!(lines[1].len(), 256);
        assert_eq!(lines[2].len(), 8);
    }

    #[test]
    fn rejects_invalid_inputs() {
        assert_eq!(
            decompress_from_base64("").unwrap_err().code,
            ErrorCode::ValidationError
        );
        assert_eq!(
            decompress_from_base64("   \r\n ").unwrap_err().code,
            ErrorCode::ValidationError
        );
        assert_eq!(
            decompress_from_base64("$$$invalid$$$").unwrap_err().code,
            ErrorCode::ValidationError
        );
        assert_eq!(
            decompress_from_base64("BIUwNmD").unwrap_err().code,
            ErrorCode::ValidationError
        );
    }

    #[test]
    fn rejects_decompression_bomb_over_32_mib() {
        // Compress 33 MiB of repeated 'A's — compresses to a few kilobytes of LZ-String Base64,
        // but decompresses above MAX_DECOMPRESSED_BYTES and must fail with LimitExceeded.
        let bomb_payload = "A".repeat(MAX_DECOMPRESSED_BYTES + 1024);
        let compressed = compress_to_base64(&bomb_payload);
        assert!(compressed.len() < 128 * 1024);

        let err = decompress_from_base64(&compressed).unwrap_err();
        assert_eq!(err.code, ErrorCode::LimitExceeded);
    }

    #[test]
    fn rejects_invalid_header_code_and_oversized_compressed_input() {
        // Header code 3 ('w' = 48 = 0b110000 -> first two bits read LSB-first are 3)
        let err = decompress_from_base64("w===").unwrap_err();
        assert_eq!(err.code, ErrorCode::ValidationError);

        let oversized = "A".repeat(MAX_LZ_INPUT_BYTES + 1);
        let err = decompress_from_base64(&oversized).unwrap_err();
        assert_eq!(err.code, ErrorCode::LimitExceeded);
    }

    #[test]
    fn round_trip_kwkwk_and_long_repetitive_patterns() {
        let samples = [
            "abababababababababababab",
            "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            &"0123456789abcdef".repeat(200),
        ];
        for sample in samples {
            let compressed = compress_to_base64(sample);
            let decompressed = decompress_from_base64(&compressed).unwrap();
            assert_eq!(decompressed, sample);
        }
    }
}
