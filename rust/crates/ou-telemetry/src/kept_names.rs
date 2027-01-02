//! How much is kept of a name or an id that a sender chose.
//!
//! ClickHouse orders its tables by them, and holds the key of each part of a table as it is, in
//! the memory of the server that all projects share; and the cache that all projects share holds
//! some of them in its keys. So a sender must not say how long a name is.

use sha2::{Digest, Sha256};
use std::borrow::Cow;

/// The most characters that are kept of a name or an id.
pub const MAX_NAME_CHARACTERS: usize = 512;

/// The longest name that is in the key of a cache as it is, in bytes.
const MAX_BYTES_IN_A_KEY: usize = 256;

/// What is kept of `name`: all of it, or its first [`MAX_NAME_CHARACTERS`] characters.
pub fn kept_name(name: &str) -> &str {
    match name.char_indices().nth(MAX_NAME_CHARACTERS) {
        Some((end, _)) => &name[..end],
        None => name,
    }
}

/// `name` in the key of a cache: itself, and a longer one's digest, which no other name has.
pub(crate) fn in_a_key(name: &str) -> Cow<'_, str> {
    if name.len() <= MAX_BYTES_IN_A_KEY {
        return Cow::Borrowed(name);
    }
    let digest = hex::encode(Sha256::digest(name.as_bytes()));
    Cow::Owned(format!("sha256:{digest}"))
}
