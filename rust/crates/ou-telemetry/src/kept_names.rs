//! How much is kept of a name or an id that a sender chose.
//!
//! ClickHouse orders its tables by them, and holds the key of each part of a table as it is, in
//! the memory of the server that all projects share. So a sender must not say how long a name is.

/// The most characters that are kept of a name or an id.
pub const MAX_NAME_CHARACTERS: usize = 512;

/// What is kept of `name`: all of it, or its first [`MAX_NAME_CHARACTERS`] characters.
pub fn kept_name(name: &str) -> &str {
    match name.char_indices().nth(MAX_NAME_CHARACTERS) {
        Some((end, _)) => &name[..end],
        None => name,
    }
}
