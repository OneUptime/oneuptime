//! `crypto`, and texts as bytes in other encodings.

use super::doors::Given;
use crate::crypto_host::{
    compute_hash_bytes, compute_hmac_bytes, random_bytes, random_bytes_size_error, random_int,
    HashAlgorithm, MAX_CRYPTO_INPUT_CHARS, MAX_RANDOM_BYTES,
};
use crate::error::SandboxError;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use base64::Engine as _;
use encoding_rs::Encoding;
use ou_js_engine::Answer;
use ou_js_values::number::number_to_js_string;

fn error(message: String) -> SandboxError {
    SandboxError::RuntimeError(message)
}

/// Refuses texts that are too long for `createHash`, or for `createHmac` if `kind` is `hmac`.
pub(super) fn check_size(kind: &str, characters: f64) -> Result<Answer, SandboxError> {
    if characters <= MAX_CRYPTO_INPUT_CHARS as f64 {
        return Ok(Answer::nothing());
    }
    let method = if kind == "hmac" {
        "createHmac"
    } else {
        "createHash"
    };
    Err(error(format!(
        "crypto.{method} input exceeds maximum allowed size ({MAX_CRYPTO_INPUT_CHARS} characters)."
    )))
}

/// The algorithm by one of the names Node.js knows it by.
pub(super) fn algorithm(kind: &str, name: &str) -> Result<HashAlgorithm, SandboxError> {
    HashAlgorithm::parse(name).map_err(|_| {
        error(if kind == "hmac" {
            format!("TypeError: Invalid digest: {name}")
        } else {
            "Digest method not supported".to_string()
        })
    })
}

/// The hash of the given data, or its HMAC with a `key`, in the encoding that was asked for. Any
/// encoding that Node.js does not know gives the bytes.
pub(super) fn digest(given: Given<'_>, key: Option<&[u8]>) -> Result<Answer, SandboxError> {
    let data = given.bytes(2);
    let kind = if key.is_some() { "hmac" } else { "hash" };
    // Enforce the crypto input limit in Rust even if the JS prelude size check is bypassed.
    if data.len() > MAX_CRYPTO_INPUT_CHARS.saturating_mul(4) {
        check_size(kind, (MAX_CRYPTO_INPUT_CHARS + 1) as f64)?;
    }
    if let Some(k) = key {
        if k.len() > MAX_CRYPTO_INPUT_CHARS.saturating_mul(4) {
            check_size(kind, (MAX_CRYPTO_INPUT_CHARS + 1) as f64)?;
        }
    }
    let algorithm = algorithm(kind, &given.text(0))?;
    let digest = match key {
        Some(key) => compute_hmac_bytes(algorithm, key, data)?,
        None => compute_hash_bytes(algorithm, data),
    };
    Ok(match encoded(&digest, &given.text(1)) {
        Some(text) => Answer::from(text),
        None => Answer::Bytes(digest),
    })
}

/// Bytes as a text in one of the encodings of a `Buffer`.
pub(super) fn encoded(bytes: &[u8], encoding: &str) -> Option<String> {
    Some(match encoding.to_lowercase().as_str() {
        "utf8" | "utf-8" => String::from_utf8_lossy(bytes).into_owned(),
        "latin1" | "binary" => bytes.iter().map(|&byte| char::from(byte)).collect(),
        "ascii" => bytes.iter().map(|&byte| char::from(byte & 0x7f)).collect(),
        "utf16le" | "utf-16le" | "ucs2" | "ucs-2" => char::decode_utf16(
            bytes
                .as_chunks::<2>()
                .0
                .iter()
                .map(|pair| u16::from_le_bytes(*pair)),
        )
        .map(|unit| unit.unwrap_or('\u{fffd}'))
        .collect(),
        "base64" => STANDARD.encode(bytes),
        "base64url" => URL_SAFE_NO_PAD.encode(bytes),
        "hex" => hex::encode(bytes),
        _ => return None,
    })
}

/// `crypto.randomBytes(size).toString()`
pub(super) fn random_hex(size: f64) -> Result<String, SandboxError> {
    if size.fract() != 0.0 || !(0.0..=MAX_RANDOM_BYTES as f64).contains(&size) {
        return Err(random_bytes_size_error());
    }
    random_bytes(size as usize).map(hex::encode)
}

/// `crypto.randomInt(least, most)`
pub(super) fn random_number(least: f64, most: f64) -> Result<f64, SandboxError> {
    let least = safe_integer("min", least)?;
    let most = safe_integer("max", most)?;
    Ok(random_int(least, most)? as f64)
}

fn safe_integer(name: &str, number: f64) -> Result<i64, SandboxError> {
    if number.fract() == 0.0 && number.abs() <= 9_007_199_254_740_991.0 {
        return Ok(number as i64);
    }
    Err(error(format!(
        "TypeError: The \"{name}\" argument must be a safe integer. Received type number ({})",
        number_to_js_string(number)
    )))
}

/// The encoding that a `TextDecoder` is asked for by one of its names.
pub(super) fn encoding(name: &str) -> Result<&'static Encoding, SandboxError> {
    Encoding::for_label(name.as_bytes()).ok_or_else(|| {
        error(format!(
            "RangeError: The \"{name}\" encoding is not supported"
        ))
    })
}

/// Bytes in the encoding `name` as text. Bytes that are none in it are an error if `is_strict`. The
/// mark at the beginning that names the encoding is left out unless the script `keeps_mark`.
pub(super) fn decoded(
    name: &str,
    bytes: &[u8],
    is_strict: bool,
    keeps_mark: bool,
) -> Result<String, SandboxError> {
    let encoding = encoding(name)?;
    let (text, has_errors) = if keeps_mark {
        encoding.decode_without_bom_handling(bytes)
    } else {
        encoding.decode_with_bom_removal(bytes)
    };
    if is_strict && has_errors {
        let name = encoding.name().to_lowercase();
        return Err(error(format!(
            "TypeError: The encoded data was not valid for encoding {name}"
        )));
    }
    Ok(text.into_owned())
}
