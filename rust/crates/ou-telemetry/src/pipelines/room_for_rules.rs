//! How much a project's rules may add to a record.
//!
//! Scrub rules, pipelines and metric rules write texts of the project's own into the records they
//! match, and each reads what those before it wrote. What they add is counted, so that a record
//! stays in proportion to what was sent.

use crate::unpacked::{note_rules_held_back, texts_bytes, PART_BYTES, RECORD_BYTES};
use serde_json::Value;
use std::collections::BTreeMap;
use std::io;

/// How many times what a record comes to itself its rules may add to it.
const TIMES_A_RECORD: usize = 16;

/// The most they may add to any record.
const MOST_ADDED_BYTES: usize = 32 * 1024 * 1024;

/// What a project's rules may still add to a record.
#[derive(Debug)]
pub(super) struct RoomForRules {
    left: usize,
    is_held_back: bool,
}

impl RoomForRules {
    /// The room in a record whose texts take `texts` bytes.
    pub(super) fn in_a_record(texts: usize) -> Self {
        let record = RECORD_BYTES.saturating_add(texts);
        Self {
            left: record.saturating_mul(TIMES_A_RECORD).min(MOST_ADDED_BYTES),
            is_held_back: false,
        }
    }

    /// Whether there is room for `bytes` more, which they then take.
    pub(super) fn take(&mut self, bytes: usize) -> bool {
        let left = self.left.checked_sub(bytes);
        self.is_held_back |= left.is_none();
        self.left = left.unwrap_or(self.left);
        left.is_some()
    }

    /// A copy of a rule's `text`, if there is room for it.
    pub(super) fn copy(&mut self, text: &str) -> Option<String> {
        self.take(text.len()).then(|| text.to_string())
    }

    /// Writes an attribute if there is room for it, over one that is there only if it `replaces`.
    /// Its key is given in parts, which are put together only if there is room.
    pub(super) fn write(
        &mut self,
        attributes: &mut BTreeMap<String, String>,
        key: &[&str],
        value: impl AsRef<str> + Into<String>,
        replaces: bool,
    ) {
        let key_bytes: usize = key.iter().map(|part| part.len()).sum();
        if !self.take(2 * PART_BYTES + key_bytes + value.as_ref().len()) {
            return;
        }
        let key = key.concat();
        if replaces || !attributes.contains_key(&key) {
            attributes.insert(key, value.into());
        }
    }

    /// Says in the log that the rules of a project were held back, if they were.
    pub(super) fn say(&self, project_id: &str) {
        if self.is_held_back {
            note_rules_held_back(project_id);
        }
    }
}

/// What the keys and values of `attributes` take.
pub(super) fn bytes_of_attributes(attributes: &BTreeMap<String, String>) -> usize {
    texts_bytes(
        attributes
            .iter()
            .flat_map(|(key, value)| [key.as_str(), value.as_str()]),
    )
}

/// How long the JSON text of `values` is.
pub(super) fn bytes_of_json(values: &[Value]) -> usize {
    struct Length(usize);
    impl io::Write for Length {
        fn write(&mut self, text: &[u8]) -> io::Result<usize> {
            self.0 += text.len();
            Ok(text.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let mut length = Length(0);
    // Nothing is written anywhere, so nothing can fail.
    let _ = serde_json::to_writer(&mut length, values);
    length.0
}
