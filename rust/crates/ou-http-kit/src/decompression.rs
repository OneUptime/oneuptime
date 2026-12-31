//! Bounded HTTP response decompression matching browser and Node `zlib`/axios behavior (#21666):
//! - Case-insensitive `Content-Encoding` parsing (`gzip`, `GZIP`, `x-gzip`, `deflate`, `br`)
//! - Multi-member gzip streams (RFC 1952) and non-gzip trailing bytes after a complete member
//! - Optional tolerant EOF on truncated gzip streams (for probe monitors matching browser behavior)
//! - `deflate` trying RFC 1950 zlib wrapper first and falling back to RFC 1951 raw deflate
//! - Brotli (`br`) decoding
//! - Strict output byte ceiling and chunk callback for memory/budget enforcement against zip bombs

use flate2::bufread::GzDecoder;
use flate2::read::{DeflateDecoder, ZlibDecoder};
use http::{header, HeaderMap};
use std::io::{self, Cursor, Read};

/// Default `Accept-Encoding` header sent when callers do not specify one.
pub const DEFAULT_ACCEPT_ENCODING: &str = "gzip, deflate, br";

/// Why bounded decompression failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DecompressError {
    /// Decompressed output exceeded the allowed byte limit.
    TooLarge {
        /// Bytes accumulated when the limit was exceeded.
        received: usize,
    },
    /// Shared cumulative response budget was exhausted.
    BudgetSpent {
        /// Bytes accumulated before the budget ran out.
        received: usize,
    },
    /// Process-wide answer memory cap was reached.
    NoMemory {
        /// Bytes accumulated before memory ran out.
        received: usize,
    },
    /// Compressed payload was invalid (e.g. corrupt header or truncated stream).
    InvalidData(String),
}

/// Parses all `Content-Encoding` headers into lowercased, trimmed coding tokens,
/// omitting blank entries and `"identity"`.
pub fn parse_content_encodings(headers: &HeaderMap) -> Vec<String> {
    let mut encodings = Vec::new();
    for value in headers.get_all(header::CONTENT_ENCODING) {
        let Ok(text) = value.to_str() else {
            continue;
        };
        for part in text.split(',') {
            let coding = part.trim().to_ascii_lowercase();
            if !coding.is_empty() && coding != "identity" {
                encodings.push(coding);
            }
        }
    }
    encodings
}

/// Returns `true` when `encodings` is non-empty and every coding is supported by
/// [`decompress_bounded`] (`gzip`, `x-gzip`, `deflate`, `br`).
pub fn has_supported_encoding(encodings: &[String]) -> bool {
    !encodings.is_empty()
        && encodings
            .iter()
            .all(|coding| matches!(coding.as_str(), "gzip" | "x-gzip" | "deflate" | "br"))
}

/// Action returned by the chunk callback passed to [`decompress_bounded`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChunkControl {
    /// Keep all bytes of this chunk and continue decompressing.
    Continue,
    /// Keep only the first `usize` bytes of this chunk and stop decompressing early.
    StopAfter(usize),
}

/// Hard limit on stacked `Content-Encoding` layers (e.g. `gzip, br`) to prevent CPU and
/// memory amplification from hostile multi-layer responses.
pub const MAX_CONTENT_ENCODING_LAYERS: usize = 4;

/// Hard limit on concatenated RFC 1952 gzip members in a single stream to prevent CPU
/// exhaustion from thousands of zero-output empty gzip members.
pub const MAX_GZIP_MEMBERS: usize = 64;

/// Decompresses `raw` according to `encodings` (applied in reverse order per RFC 9110),
/// enforcing `max_bytes` on every decoding stage, a cumulative byte budget across intermediate
/// layers, and invoking `on_chunk` on each chunk emitted by the final stage.
///
/// When `tolerant_eof` is `true`, a truncated compressed stream that already produced bytes
/// ends cleanly (matching browser and Node probe behavior for truncated gzip responses).
pub fn decompress_bounded<F>(
    raw: &[u8],
    encodings: &[String],
    max_bytes: usize,
    tolerant_eof: bool,
    mut on_chunk: F,
) -> Result<Vec<u8>, DecompressError>
where
    F: FnMut(&[u8], usize) -> Result<ChunkControl, DecompressError>,
{
    if raw.is_empty() || !has_supported_encoding(encodings) {
        return Ok(raw.to_vec());
    }
    if encodings.len() > MAX_CONTENT_ENCODING_LAYERS {
        return Err(DecompressError::InvalidData(format!(
            "too many Content-Encoding layers (maximum {MAX_CONTENT_ENCODING_LAYERS})"
        )));
    }

    let mut current: Vec<u8> = raw.to_vec();
    let total_layers = encodings.len();
    let mut cumulative_intermediate = 0usize;
    for (idx, encoding) in encodings.iter().rev().enumerate() {
        let is_final = idx + 1 == total_layers;
        current = if is_final {
            decode_one_layer(&current, encoding, max_bytes, tolerant_eof, &mut on_chunk)?
        } else {
            let mut intermediate_guard = |chunk: &[u8], written: usize| {
                let total = cumulative_intermediate.saturating_add(chunk.len());
                if total > max_bytes {
                    return Err(DecompressError::TooLarge { received: total });
                }
                cumulative_intermediate = total;
                if ou_runtime::answer_memory::hold(written.saturating_add(chunk.len())).is_err() {
                    return Err(DecompressError::NoMemory {
                        received: written.saturating_add(chunk.len()),
                    });
                }
                Ok(ChunkControl::Continue)
            };
            decode_one_layer(
                &current,
                encoding,
                max_bytes,
                tolerant_eof,
                &mut intermediate_guard,
            )?
        };
    }
    Ok(current)
}

fn decode_one_layer<F>(
    input: &[u8],
    encoding: &str,
    max_bytes: usize,
    tolerant_eof: bool,
    on_chunk: &mut F,
) -> Result<Vec<u8>, DecompressError>
where
    F: FnMut(&[u8], usize) -> Result<ChunkControl, DecompressError>,
{
    match encoding {
        "gzip" | "x-gzip" => decode_gzip_members(input, max_bytes, tolerant_eof, on_chunk),
        "deflate" => decode_deflate_with_raw_fallback(input, max_bytes, tolerant_eof, on_chunk),
        "br" => {
            let mut reader = brotli::Decompressor::new(Cursor::new(input), 4096);
            read_bounded_stream(&mut reader, max_bytes, tolerant_eof, on_chunk)
        }
        _ => Ok(input.to_vec()),
    }
}

/// Decodes one or more concatenated gzip members (RFC 1952).
/// Stops cleanly when trailing bytes after at least one complete member do not begin with
/// the gzip magic header (`0x1f 0x8b`), matching browsers and the Node probe.
fn decode_gzip_members<F>(
    input: &[u8],
    max_bytes: usize,
    tolerant_eof: bool,
    on_chunk: &mut F,
) -> Result<Vec<u8>, DecompressError>
where
    F: FnMut(&[u8], usize) -> Result<ChunkControl, DecompressError>,
{
    if input.len() < 2 || input[0] != 0x1f || input[1] != 0x8b {
        return Err(DecompressError::InvalidData(
            "incorrect header check".to_string(),
        ));
    }

    let mut out = Vec::new();
    let mut pos = 0usize;
    let mut members = 0usize;
    let mut buf = [0u8; 8192];

    while pos < input.len() {
        let rest = &input[pos..];
        if rest.len() < 2 || rest[0] != 0x1f || rest[1] != 0x8b {
            if members > 0 {
                // Non-gzip trailing data after at least one complete member (e.g. HTML cache comment).
                break;
            }
            return Err(DecompressError::InvalidData(
                "incorrect header check".to_string(),
            ));
        }

        let mut decoder = GzDecoder::new(Cursor::new(rest));
        let mut stopped_early = false;
        loop {
            match decoder.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    let keep = accept_chunk(&buf[..n], &mut out, max_bytes, on_chunk)?;
                    if !keep {
                        stopped_early = true;
                        break;
                    }
                }
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                Err(err)
                    if err.kind() == io::ErrorKind::UnexpectedEof
                        && tolerant_eof
                        && !out.is_empty() =>
                {
                    return Ok(out);
                }
                Err(err) => {
                    return Err(DecompressError::InvalidData(zlib_error_message(&err)));
                }
            }
        }
        if stopped_early {
            break;
        }
        let consumed = usize::try_from(decoder.into_inner().position()).unwrap_or(0);
        if consumed == 0 {
            break;
        }
        pos = pos.saturating_add(consumed);
        members += 1;
        if members >= MAX_GZIP_MEMBERS && pos < input.len() {
            return Err(DecompressError::InvalidData(format!(
                "too many concatenated gzip members (maximum {MAX_GZIP_MEMBERS})"
            )));
        }
    }

    Ok(out)
}

/// Decodes `Content-Encoding: deflate` by attempting RFC 1950 zlib first, then falling back
/// to RFC 1951 raw deflate when the stream does not start with a valid zlib header.
fn decode_deflate_with_raw_fallback<F>(
    input: &[u8],
    max_bytes: usize,
    tolerant_eof: bool,
    on_chunk: &mut F,
) -> Result<Vec<u8>, DecompressError>
where
    F: FnMut(&[u8], usize) -> Result<ChunkControl, DecompressError>,
{
    let mut zlib = ZlibDecoder::new(Cursor::new(input));
    let mut probe = [0u8; 8192];
    match read_first_nonzero(&mut zlib, &mut probe) {
        Ok(0) => Ok(Vec::new()),
        Ok(first_len) => {
            let mut out = Vec::new();
            let keep = accept_chunk(&probe[..first_len], &mut out, max_bytes, on_chunk)?;
            if keep {
                continue_bounded_stream(&mut zlib, &mut out, max_bytes, tolerant_eof, on_chunk)?;
            }
            Ok(out)
        }
        Err(err)
            if matches!(
                err.kind(),
                io::ErrorKind::InvalidInput | io::ErrorKind::InvalidData
            ) =>
        {
            let mut raw = DeflateDecoder::new(Cursor::new(input));
            read_bounded_stream(&mut raw, max_bytes, tolerant_eof, on_chunk)
        }
        Err(err) => Err(DecompressError::InvalidData(zlib_error_message(&err))),
    }
}

fn read_first_nonzero(reader: &mut impl Read, buf: &mut [u8]) -> io::Result<usize> {
    loop {
        match reader.read(buf) {
            Ok(n) => return Ok(n),
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(err),
        }
    }
}

fn read_bounded_stream<R, F>(
    reader: &mut R,
    max_bytes: usize,
    tolerant_eof: bool,
    on_chunk: &mut F,
) -> Result<Vec<u8>, DecompressError>
where
    R: Read,
    F: FnMut(&[u8], usize) -> Result<ChunkControl, DecompressError>,
{
    let mut out = Vec::new();
    continue_bounded_stream(reader, &mut out, max_bytes, tolerant_eof, on_chunk)?;
    Ok(out)
}

fn continue_bounded_stream<R, F>(
    reader: &mut R,
    out: &mut Vec<u8>,
    max_bytes: usize,
    tolerant_eof: bool,
    on_chunk: &mut F,
) -> Result<(), DecompressError>
where
    R: Read,
    F: FnMut(&[u8], usize) -> Result<ChunkControl, DecompressError>,
{
    let mut buf = [0u8; 8192];
    loop {
        match reader.read(&mut buf) {
            Ok(0) => return Ok(()),
            Ok(n) => {
                if !accept_chunk(&buf[..n], out, max_bytes, on_chunk)? {
                    return Ok(());
                }
            }
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err)
                if err.kind() == io::ErrorKind::UnexpectedEof
                    && tolerant_eof
                    && !out.is_empty() =>
            {
                return Ok(());
            }
            Err(err) => {
                return Err(DecompressError::InvalidData(zlib_error_message(&err)));
            }
        }
    }
}

fn accept_chunk<F>(
    chunk: &[u8],
    out: &mut Vec<u8>,
    max_bytes: usize,
    on_chunk: &mut F,
) -> Result<bool, DecompressError>
where
    F: FnMut(&[u8], usize) -> Result<ChunkControl, DecompressError>,
{
    let control = on_chunk(chunk, out.len())?;
    let slice = match control {
        ChunkControl::Continue => chunk,
        ChunkControl::StopAfter(end) => &chunk[..end.min(chunk.len())],
    };
    let received = out.len().saturating_add(slice.len());
    if received > max_bytes {
        return Err(DecompressError::TooLarge { received });
    }
    out.extend_from_slice(slice);
    Ok(matches!(control, ChunkControl::Continue))
}

fn zlib_error_message(err: &io::Error) -> String {
    if matches!(
        err.kind(),
        io::ErrorKind::InvalidInput | io::ErrorKind::InvalidData
    ) {
        "incorrect header check".to_string()
    } else {
        err.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::write::{DeflateEncoder, GzEncoder, ZlibEncoder};
    use flate2::Compression;
    use http::HeaderValue;
    use std::io::Write;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn gzip_bytes(data: &[u8]) -> io::Result<Vec<u8>> {
        let mut enc = GzEncoder::new(Vec::new(), Compression::default());
        enc.write_all(data)?;
        enc.finish()
    }

    #[test]
    fn parses_case_insensitive_content_encodings_and_x_gzip() {
        let mut headers = HeaderMap::new();
        headers.append(header::CONTENT_ENCODING, HeaderValue::from_static("GZIP"));
        assert_eq!(parse_content_encodings(&headers), vec!["gzip"]);
        assert!(has_supported_encoding(&parse_content_encodings(&headers)));

        headers.insert(
            header::CONTENT_ENCODING,
            HeaderValue::from_static("identity, X-Gzip, br"),
        );
        assert_eq!(parse_content_encodings(&headers), vec!["x-gzip", "br"]);
        assert!(has_supported_encoding(&parse_content_encodings(&headers)));

        headers.insert(
            header::CONTENT_ENCODING,
            HeaderValue::from_static("unknown-coding"),
        );
        assert!(!has_supported_encoding(&parse_content_encodings(&headers)));
    }

    #[test]
    fn decompresses_multi_member_gzip_trailing_comment_and_truncated_gzip() -> TestResult {
        let m1 = gzip_bytes(b"one")?;
        let m2 = gzip_bytes(b"two")?;
        let combined = [m1.as_slice(), m2.as_slice()].concat();
        let decoded = decompress_bounded(&combined, &["gzip".into()], 1024, false, |_, _| {
            Ok(ChunkControl::Continue)
        })
        .map_err(|e| format!("{e:?}"))?;
        assert_eq!(decoded, b"onetwo");

        let with_comment = [m1.as_slice(), b"<!-- cached -->"].concat();
        let decoded_comment =
            decompress_bounded(&with_comment, &["x-gzip".into()], 1024, true, |_, _| {
                Ok(ChunkControl::Continue)
            })
            .map_err(|e| format!("{e:?}"))?;
        assert_eq!(decoded_comment, b"one");

        let whole = gzip_bytes(b"all healthy")?;
        let truncated = &whole[..whole.len() - 8];
        let tolerant = decompress_bounded(truncated, &["gzip".into()], 1024, true, |_, _| {
            Ok(ChunkControl::Continue)
        })
        .map_err(|e| format!("{e:?}"))?;
        assert_eq!(tolerant, b"all healthy");

        let bad = decompress_bounded(b"not gzip!", &["gzip".into()], 1024, true, |_, _| {
            Ok(ChunkControl::Continue)
        });
        assert!(matches!(bad, Err(DecompressError::InvalidData(_))));
        Ok(())
    }

    #[test]
    fn decompresses_zlib_deflate_raw_deflate_brotli_and_enforces_limit() -> TestResult {
        let mut zlib = ZlibEncoder::new(Vec::new(), Compression::default());
        zlib.write_all(b"hello zlib")?;
        let zlib_bytes = zlib.finish()?;
        let out = decompress_bounded(&zlib_bytes, &["deflate".into()], 1024, false, |_, _| {
            Ok(ChunkControl::Continue)
        })
        .map_err(|e| format!("{e:?}"))?;
        assert_eq!(out, b"hello zlib");

        let mut raw = DeflateEncoder::new(Vec::new(), Compression::default());
        raw.write_all(b"hello raw deflate")?;
        let raw_bytes = raw.finish()?;
        let out_raw = decompress_bounded(&raw_bytes, &["deflate".into()], 1024, false, |_, _| {
            Ok(ChunkControl::Continue)
        })
        .map_err(|e| format!("{e:?}"))?;
        assert_eq!(out_raw, b"hello raw deflate");

        let mut br = Vec::new();
        {
            let mut writer = brotli::CompressorWriter::new(&mut br, 4096, 4, 20);
            writer.write_all(b"hello brotli")?;
        }
        let out_br = decompress_bounded(&br, &["br".into()], 1024, false, |_, _| {
            Ok(ChunkControl::Continue)
        })
        .map_err(|e| format!("{e:?}"))?;
        assert_eq!(out_br, b"hello brotli");

        let bomb = gzip_bytes(&vec![b'A'; 4096])?;
        let limited = decompress_bounded(&bomb, &["gzip".into()], 100, false, |_, _| {
            Ok(ChunkControl::Continue)
        });
        assert!(matches!(limited, Err(DecompressError::TooLarge { .. })));

        // Reject excessive stacked Content-Encoding layers.
        let five_layers: Vec<String> = (0..5).map(|_| "gzip".to_string()).collect();
        let too_many_layers = decompress_bounded(&bomb, &five_layers, 1024, false, |_, _| {
            Ok(ChunkControl::Continue)
        });
        assert!(matches!(
            too_many_layers,
            Err(DecompressError::InvalidData(_))
        ));

        // Reject excessive concatenated gzip members (> MAX_GZIP_MEMBERS).
        let member = gzip_bytes(b"a")?;
        let mut many_members = Vec::new();
        for _ in 0..=MAX_GZIP_MEMBERS {
            many_members.extend_from_slice(&member);
        }
        let too_many_members =
            decompress_bounded(&many_members, &["gzip".into()], 4096, false, |_, _| {
                Ok(ChunkControl::Continue)
            });
        assert!(matches!(
            too_many_members,
            Err(DecompressError::InvalidData(_))
        ));
        Ok(())
    }
}
