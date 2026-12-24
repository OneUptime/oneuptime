//! What the storages files are written to call things: a bucket, a container, a region, a folder
//! and the keys to them. Backups and audit log exports are held to the same names.

use crate::js;
use ou_db_pg::DbError;

const MAX_FOLDER_LENGTH: usize = 512;

/// A folder inside a bucket (`describeFolderProblem`): some storage would read a `.` or `..`
/// part as a path of its own.
pub(crate) fn check_folder(folder: &str) -> Result<(), DbError> {
    if js::length(folder) > MAX_FOLDER_LENGTH {
        return Err(DbError::BadData(format!(
            "Folder can be at most {MAX_FOLDER_LENGTH} characters long."
        )));
    }
    if folder.bytes().any(|b| b < 32 || b == 127 || b == b'\\') {
        return Err(DbError::BadData(
            "Folder cannot hold a backslash or a control character.".to_string(),
        ));
    }
    if folder.split('/').any(|part| matches!(part, "." | "..")) {
        return Err(DbError::BadData(
            "Folder cannot hold a \".\" or \"..\" part.".to_string(),
        ));
    }
    Ok(())
}

pub(crate) fn has_control_or_space(value: &str) -> bool {
    value.bytes().any(|b| b <= 32 || b == 127)
}

fn is_lowercase_or_digit(byte: u8) -> bool {
    byte.is_ascii_lowercase() || byte.is_ascii_digit()
}

/// A name of 3 to `longest` lowercase letters, digits and `others`, from and to a letter or
/// digit.
fn is_name(value: &str, longest: usize, others: &[u8]) -> bool {
    let is_edge = |edge: Option<&u8>| edge.is_some_and(|byte| is_lowercase_or_digit(*byte));
    let bytes = value.as_bytes();
    (3..=longest).contains(&bytes.len())
        && is_edge(bytes.first())
        && is_edge(bytes.last())
        && bytes
            .iter()
            .all(|byte| is_lowercase_or_digit(*byte) || others.contains(byte))
}

pub(crate) fn is_amazon_s3_bucket(value: &str) -> bool {
    is_name(value, 63, b".-") && !value.contains("..")
}

pub(crate) fn is_cloud_storage_bucket(value: &str) -> bool {
    let longest = if value.contains('.') { 222 } else { 63 };
    is_name(value, longest, b"-_.")
}

/// A bucket of another S3-compatible storage: rules differ - MinIO and Ceph take upper case and
/// underscores in older buckets - so only what can never be one is refused.
pub(crate) fn is_s3_compatible_bucket(value: &str) -> bool {
    (1..=255).contains(&js::length(value))
        && !value.contains(['/', '\\'])
        && !has_control_or_space(value)
}

pub(crate) fn is_region(value: &str) -> bool {
    (1..=50).contains(&value.len())
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

pub(crate) fn is_azure_account(value: &str) -> bool {
    is_name(value, 24, b"")
}

pub(crate) fn is_azure_container(value: &str) -> bool {
    is_name(value, 63, b"-") && !value.contains("--")
}

/// A shared access signature: the query of an address, signed.
pub(crate) fn is_sas_token(value: &str) -> bool {
    let token = value.strip_prefix('?').unwrap_or(value);
    let is_signature = |part: &str| part.len() > 4 && part.starts_with("sig=");
    !has_control_or_space(token) && token.split('&').any(is_signature)
}

/// An access key as Azure's portal shows it: base64.
pub(crate) fn is_azure_access_key(value: &str) -> bool {
    let length = value.len();
    let is_of_base64 = |(at, byte): (usize, u8)| {
        byte.is_ascii_alphanumeric()
            || matches!(byte, b'+' | b'/')
            || (byte == b'=' && at + 2 >= length)
    };
    length >= 16 && length.is_multiple_of(4) && value.bytes().enumerate().all(is_of_base64)
}
