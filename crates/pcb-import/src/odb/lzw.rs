//! Pure-Rust Unix `compress` (`.Z`, LZW `0x1f 0x9d`) decompressor.
//!
//! Required for real-world Cadence Allegro ODB++ exports that store `features.Z`
//! and other large layer files in Unix `.Z` format.

use thiserror::Error;

/// First two magic bytes of a Unix `compress` (`.Z`) stream.
pub const Z_MAGIC: [u8; 2] = [0x1f, 0x9d];

const INITIAL_BITS: usize = 9;
const MIN_MAX_BITS: usize = 9;
const MAX_MAX_BITS: usize = 16;
const CLEAR_CODE: u16 = 256;
const BLOCK_MODE_MASK: u8 = 0x80;
const MAX_BITS_MASK: u8 = 0x1f;

/// Maximum decompressed output size guard (512 MiB) against malformed streams.
const MAX_OUTPUT_BYTES: usize = 512 * 1024 * 1024;

#[derive(Debug, Error, PartialEq, Eq)]
pub enum LzwError {
    #[error("truncated .Z stream (expected at least 3 header bytes)")]
    TruncatedHeader,
    #[error("invalid .Z magic bytes: {0:02x} {1:02x} (expected 1f 9d)")]
    InvalidMagic(u8, u8),
    #[error("unsupported .Z max_bits={0} (must be 9..=16)")]
    InvalidMaxBits(usize),
    #[error("corrupt .Z stream: invalid LZW code {code} (table size {table_len})")]
    InvalidCode { code: u16, table_len: usize },
    #[error("decompressed .Z output exceeded safety limit ({MAX_OUTPUT_BYTES} bytes)")]
    OutputLimitExceeded,
}

/// LSB-first chunked bit reader matching Unix `compress` / `unlzw` block alignment.
///
/// Unix `compress` reads `code_size` bytes at a time (8 codes per chunk) and
/// discards any unused bits in the current chunk whenever `code_size` increases
/// or a CLEAR code (`256`) resets `code_size` to 9.
struct CompressBitReader<'a> {
    input: &'a [u8],
    byte_pos: usize,
    chunk: [u8; 16],
    chunk_bits: usize,
    chunk_bit_pos: usize,
}

impl<'a> CompressBitReader<'a> {
    fn new(input: &'a [u8]) -> Self {
        Self {
            input,
            byte_pos: 3,
            chunk: [0u8; 16],
            chunk_bits: 0,
            chunk_bit_pos: 0,
        }
    }

    fn discard_chunk(&mut self) {
        self.chunk_bit_pos = self.chunk_bits;
    }

    fn read_code(&mut self, code_size: usize) -> Option<u16> {
        if self.chunk_bit_pos + code_size > self.chunk_bits {
            let remaining = self.input.len().saturating_sub(self.byte_pos);
            let to_read = remaining.min(code_size);
            if to_read * 8 < code_size {
                return None;
            }
            self.chunk[..to_read]
                .copy_from_slice(&self.input[self.byte_pos..self.byte_pos + to_read]);
            self.byte_pos += to_read;
            self.chunk_bits = to_read * 8;
            self.chunk_bit_pos = 0;
        }

        let bit_offset = self.chunk_bit_pos;
        self.chunk_bit_pos += code_size;

        let byte_idx = bit_offset / 8;
        let bit_in_byte = bit_offset % 8;

        let mut acc = (self.chunk[byte_idx] as u32) >> bit_in_byte;
        let mut bits_loaded = 8 - bit_in_byte;
        let mut next_byte = byte_idx + 1;
        while bits_loaded < code_size {
            acc |= (self.chunk[next_byte] as u32) << bits_loaded;
            bits_loaded += 8;
            next_byte += 1;
        }

        let mask = (1u32 << code_size) - 1;
        Some((acc & mask) as u16)
    }
}

/// Decompress a Unix `compress` (`.Z`) byte slice into raw bytes.
pub fn decompress_z(input: &[u8]) -> Result<Vec<u8>, LzwError> {
    if input.len() < 3 {
        return Err(LzwError::TruncatedHeader);
    }
    if input[0] != Z_MAGIC[0] || input[1] != Z_MAGIC[1] {
        return Err(LzwError::InvalidMagic(input[0], input[1]));
    }

    let flags = input[2];
    let max_bits = (flags & MAX_BITS_MASK) as usize;
    if !(MIN_MAX_BITS..=MAX_MAX_BITS).contains(&max_bits) {
        return Err(LzwError::InvalidMaxBits(max_bits));
    }
    let block_mode = (flags & BLOCK_MODE_MASK) != 0;
    let max_table_size = 1usize << max_bits;
    let first_free: usize = if block_mode { 257 } else { 256 };

    let mut prefix = vec![0u16; max_table_size];
    let mut suffix = vec![0u8; max_table_size];
    for (i, slot) in suffix.iter_mut().take(256).enumerate() {
        *slot = i as u8;
    }

    let mut code_size = INITIAL_BITS;
    let mut max_code: usize = (1usize << code_size) - 1;
    let mut next_code: usize = first_free;

    let mut reader = CompressBitReader::new(input);
    let mut out = Vec::with_capacity(input.len().saturating_mul(2));
    let mut stack = Vec::with_capacity(1024);

    // Read the first code (if the stream is empty after the 3-byte header, return empty vec).
    let Some(first_code) = reader.read_code(code_size) else {
        return Ok(out);
    };
    if first_code >= 256 {
        return Err(LzwError::InvalidCode {
            code: first_code,
            table_len: 256,
        });
    }
    let mut old_code = first_code;
    let mut fin_char = first_code as u8;
    out.push(fin_char);

    loop {
        if next_code > max_code && code_size < max_bits {
            code_size += 1;
            max_code = (1usize << code_size) - 1;
            reader.discard_chunk();
        }

        let Some(code) = reader.read_code(code_size) else {
            break;
        };

        if block_mode && code == CLEAR_CODE {
            next_code = first_free;
            code_size = INITIAL_BITS;
            max_code = (1usize << code_size) - 1;
            reader.discard_chunk();

            let Some(fresh) = reader.read_code(code_size) else {
                break;
            };
            if fresh >= 256 {
                return Err(LzwError::InvalidCode {
                    code: fresh,
                    table_len: 256,
                });
            }
            old_code = fresh;
            fin_char = fresh as u8;
            out.push(fin_char);
            continue;
        }

        let code_usize = code as usize;
        if code_usize > next_code {
            return Err(LzwError::InvalidCode {
                code,
                table_len: next_code,
            });
        }

        stack.clear();
        let mut cur = if code_usize == next_code {
            // Special KwKwK case: code not yet in dictionary.
            stack.push(fin_char);
            old_code
        } else {
            code
        };

        while cur >= 256 {
            let idx = cur as usize;
            stack.push(suffix[idx]);
            cur = prefix[idx];
        }
        fin_char = cur as u8;
        stack.push(fin_char);

        if out.len().saturating_add(stack.len()) > MAX_OUTPUT_BYTES {
            return Err(LzwError::OutputLimitExceeded);
        }
        out.extend(stack.iter().rev());

        if next_code < max_table_size {
            prefix[next_code] = old_code;
            suffix[next_code] = fin_char;
            next_code += 1;
        }
        old_code = code;
    }

    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Minimal Unix `compress` (`.Z`) encoder for clean-room roundtrip unit tests.
    fn compress_z_test_helper(
        data: &[u8],
        max_bits: usize,
        block_mode: bool,
        clear_after: Option<usize>,
    ) -> Vec<u8> {
        use std::collections::HashMap;

        let mut out = vec![
            Z_MAGIC[0],
            Z_MAGIC[1],
            (max_bits as u8) | if block_mode { BLOCK_MODE_MASK } else { 0 },
        ];
        if data.is_empty() {
            return out;
        }

        let max_table_size = 1usize << max_bits;
        let first_free: usize = if block_mode { 257 } else { 256 };
        let mut dict: HashMap<(u16, u8), u16> = HashMap::new();
        let mut next_code = first_free;
        let mut code_size = INITIAL_BITS;
        let mut max_code = (1usize << code_size) - 1;

        let mut chunk = [0u8; 16];
        let mut chunk_bit_pos = 0usize;

        let flush_chunk = |out: &mut Vec<u8>,
                           chunk: &mut [u8; 16],
                           chunk_bit_pos: &mut usize,
                           cs: usize,
                           pad_full: bool| {
            if *chunk_bit_pos == 0 {
                return;
            }
            let bytes = if pad_full {
                cs
            } else {
                (*chunk_bit_pos).div_ceil(8)
            };
            out.extend_from_slice(&chunk[..bytes]);
            *chunk = [0u8; 16];
            *chunk_bit_pos = 0;
        };

        let write_code = |out: &mut Vec<u8>,
                          chunk: &mut [u8; 16],
                          chunk_bit_pos: &mut usize,
                          code: u16,
                          cs: usize| {
            for b in 0..cs {
                if ((code >> b) & 1) != 0 {
                    let pos = *chunk_bit_pos + b;
                    chunk[pos / 8] |= 1 << (pos % 8);
                }
            }
            *chunk_bit_pos += cs;
            if *chunk_bit_pos == cs * 8 {
                out.extend_from_slice(&chunk[..cs]);
                *chunk = [0u8; 16];
                *chunk_bit_pos = 0;
            }
        };

        let mut prefix = data[0] as u16;
        let mut emitted = 0usize;

        for &byte in &data[1..] {
            if let Some(&existing) = dict.get(&(prefix, byte)) {
                prefix = existing;
                continue;
            }

            write_code(&mut out, &mut chunk, &mut chunk_bit_pos, prefix, code_size);
            emitted += 1;

            // Match Unix `compress.c`: `output()` checks `free_ent > maxcode` BEFORE the
            // new dictionary entry is inserted, so the code size bumps one code later.
            if next_code > max_code && code_size < max_bits {
                flush_chunk(&mut out, &mut chunk, &mut chunk_bit_pos, code_size, true);
                code_size += 1;
                max_code = (1usize << code_size) - 1;
            }

            if next_code < max_table_size {
                dict.insert((prefix, byte), next_code as u16);
                next_code += 1;
            }

            if block_mode && clear_after == Some(emitted) {
                write_code(
                    &mut out,
                    &mut chunk,
                    &mut chunk_bit_pos,
                    CLEAR_CODE,
                    code_size,
                );
                flush_chunk(&mut out, &mut chunk, &mut chunk_bit_pos, code_size, true);
                dict.clear();
                next_code = first_free;
                code_size = INITIAL_BITS;
                max_code = (1usize << code_size) - 1;
                prefix = byte as u16;
                continue;
            }

            prefix = byte as u16;
        }

        write_code(&mut out, &mut chunk, &mut chunk_bit_pos, prefix, code_size);
        flush_chunk(&mut out, &mut chunk, &mut chunk_bit_pos, code_size, false);
        out
    }

    #[test]
    fn rejects_invalid_header_and_magic() {
        assert_eq!(decompress_z(&[]), Err(LzwError::TruncatedHeader));
        assert_eq!(decompress_z(&[0x1f, 0x9d]), Err(LzwError::TruncatedHeader));
        assert_eq!(
            decompress_z(&[0x1f, 0x8b, 0x08]),
            Err(LzwError::InvalidMagic(0x1f, 0x8b))
        );
        assert_eq!(
            decompress_z(&[0x1f, 0x9d, 0x88]),
            Err(LzwError::InvalidMaxBits(8))
        );
        assert_eq!(
            decompress_z(&[0x1f, 0x9d, 0x91]),
            Err(LzwError::InvalidMaxBits(17))
        );
    }

    #[test]
    fn decompresses_empty_payload() {
        assert_eq!(decompress_z(&[0x1f, 0x9d, 0x90]).unwrap(), b"");
    }

    #[test]
    fn roundtrips_short_and_kwkwk_strings() {
        let samples: &[&[u8]] = &[
            b"A",
            b"ABABABABABABABABABABABAB",
            b"TOBEORNOTTOBEORTOBEORNOT",
            b"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            b"UNITS=MM\n$0 r50\nP 1.25 2.50 0 P 0 0\n",
        ];
        for &sample in samples {
            let compressed = compress_z_test_helper(sample, 16, true, None);
            let decoded = decompress_z(&compressed).unwrap();
            assert_eq!(decoded, sample);
        }
    }

    #[test]
    fn roundtrips_bit_width_growth_9_to_11_bits() {
        // Generate > 1000 distinct patterns to force 9 -> 10 -> 11 bit transitions.
        let mut payload = Vec::new();
        for i in 0..800u32 {
            payload.extend_from_slice(format!("P {i}.123 {}.456 0 P 0 0\n", i * 3).as_bytes());
        }
        let compressed = compress_z_test_helper(&payload, 16, true, None);
        let decoded = decompress_z(&compressed).unwrap();
        assert_eq!(decoded, payload);
    }

    #[test]
    fn roundtrips_block_mode_clear_code_256() {
        let mut payload = Vec::new();
        for i in 0..400u32 {
            payload.extend_from_slice(format!("L {i} 0 {i} 10 0 P 0\n").as_bytes());
        }
        let compressed = compress_z_test_helper(&payload, 12, true, Some(300));
        let decoded = decompress_z(&compressed).unwrap();
        assert_eq!(decoded, payload);
    }

    #[test]
    fn roundtrips_non_block_mode_9bit_cap() {
        let payload = b"The quick brown fox jumps over the lazy dog. ".repeat(40);
        let compressed = compress_z_test_helper(&payload, 9, false, None);
        let decoded = decompress_z(&compressed).unwrap();
        assert_eq!(decoded, payload);
    }
}
