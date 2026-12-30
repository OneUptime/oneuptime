//! How much text may be made of what others wrote. A short template that names a long value many
//! times, or what the one before it made, asks for more than any memory holds.

use serde::Serialize;
use serde_json::Value;
use std::io;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

const MEGABYTE: usize = 1024 * 1024;

/// How much what a template names may add to the text that is made of it, in MB: three times the
/// longest body a monitor reads, which is the longest value there is.
pub const MAX_FILLED_MB: usize = 16;

/// How many steps count as one byte of text ([`TextRoom::look_through`]).
const STEPS_OF_A_BYTE: usize = 8;

/// The room there is for text that is made. Everything one request makes counts into the same one,
/// so it is shared by reference.
#[derive(Debug)]
pub struct TextRoom {
    megabytes: usize,
    left: AtomicUsize,
    was_short: AtomicBool,
}

impl TextRoom {
    /// Room for `megabytes` MB of text.
    pub const fn of_megabytes(megabytes: usize) -> Self {
        Self {
            megabytes,
            left: AtomicUsize::new(megabytes.saturating_mul(MEGABYTE)),
            was_short: AtomicBool::new(false),
        }
    }

    /// Whether there was room for all that asked for some.
    ///
    /// # Errors
    /// When there was not, also where nobody was told at once.
    pub fn check(&self) -> Result<(), TextTooLong> {
        if self.was_short.load(Ordering::Relaxed) {
            Err(self.too_long())
        } else {
            Ok(())
        }
    }

    /// Takes the room `bytes` more need. Ask before they are made.
    ///
    /// # Errors
    /// When there is not that much left. What is left stays as it is, for a shorter text.
    pub fn take(&self, bytes: usize) -> Result<(), TextTooLong> {
        let left = |left: usize| left.checked_sub(bytes);
        self.left
            .try_update(Ordering::Relaxed, Ordering::Relaxed, left)
            .map(drop)
            .map_err(|_| self.too_long())
    }

    /// Takes the room for `steps`, the keys and the letters that are read to find what a template
    /// names. When there is not that much left, nothing is left afterwards: a name that is looked
    /// for in a part of its places only would find the wrong value.
    ///
    /// # Errors
    /// When there is not that much left.
    pub fn look_through(&self, steps: usize) -> Result<(), TextTooLong> {
        self.take(steps / STEPS_OF_A_BYTE + 1)
            .inspect_err(|_| self.left.store(0, Ordering::Relaxed))
    }

    /// [`Self::take`] of what `value` is as indented JSON.
    ///
    /// # Errors
    /// When there is not that much left. An eighth of it is taken, as `value` was counted up to it.
    pub fn take_json(&self, value: &impl Serialize) -> Result<(), TextTooLong> {
        let mut counted = Counted::up_to(self.left(), None);
        let is_counted = serde_json::to_writer_pretty(&mut counted, value).is_ok();
        self.take_counted(is_counted, &counted)
    }

    /// [`Self::take`] of what a copy of `value` is in memory.
    ///
    /// # Errors
    /// As [`Self::take_json`]'s.
    pub fn take_value(&self, value: &impl Serialize) -> Result<(), TextTooLong> {
        let mut counted = Counted::up_to(self.left(), Some(JsonMemory::default()));
        let is_counted = serde_json::to_writer(&mut counted, value).is_ok();
        self.take_counted(is_counted, &counted)
    }

    /// [`Self::take`] of what the text `json` is in memory once it is read as JSON: a hundred
    /// times its length where its values are nearly empty.
    ///
    /// # Errors
    /// As [`Self::take_json`]'s.
    pub fn take_value_of(&self, json: impl AsRef<[u8]>) -> Result<(), TextTooLong> {
        let mut counted = Counted::up_to(self.left(), Some(JsonMemory::default()));
        let is_counted = io::Write::write_all(&mut counted, json.as_ref()).is_ok();
        self.take_counted(is_counted, &counted)
    }

    /// Whether what the text `json` is in memory once it is read fits into a room of this size.
    /// It takes nothing: what is read is gone again.
    ///
    /// # Errors
    /// When it does not fit.
    pub fn fits_value_of(&self, json: impl AsRef<[u8]>) -> Result<(), TextTooLong> {
        let most = self.megabytes.saturating_mul(MEGABYTE);
        let mut counted = Counted::up_to(most, Some(JsonMemory::default()));
        io::Write::write_all(&mut counted, json.as_ref()).map_err(|_| self.too_long())
    }

    /// How much of it is taken.
    pub fn taken(&self) -> usize {
        self.megabytes.saturating_mul(MEGABYTE) - self.left()
    }

    fn take_counted(&self, is_counted: bool, counted: &Counted) -> Result<(), TextTooLong> {
        if is_counted {
            return self.take(counted.bytes);
        }
        let _ = self.take(self.left() / STEPS_OF_A_BYTE);
        Err(self.too_long())
    }

    fn left(&self) -> usize {
        self.left.load(Ordering::Relaxed)
    }

    fn too_long(&self) -> TextTooLong {
        self.was_short.store(true, Ordering::Relaxed);
        TextTooLong {
            megabytes: self.megabytes,
        }
    }
}

/// There was no room for a text ([`TextRoom`]). It reads as what the text would have been: "more
/// than 64 MB of text".
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("more than {megabytes} MB of text")]
pub struct TextTooLong {
    megabytes: usize,
}

/// Counts the JSON written to it, or with `memory` what it is in memory, and stops what writes
/// once that is more than `most`.
#[derive(Debug)]
struct Counted {
    bytes: usize,
    most: usize,
    memory: Option<JsonMemory>,
}

impl Counted {
    fn up_to(most: usize, memory: Option<JsonMemory>) -> Self {
        Self {
            bytes: 0,
            most,
            memory,
        }
    }
}

impl io::Write for Counted {
    fn write(&mut self, json: &[u8]) -> io::Result<usize> {
        // A text is handed over whole: it is counted in parts, to stop early in a long one.
        for part in json.chunks(MEGABYTE) {
            self.bytes += match &mut self.memory {
                Some(memory) => part.iter().map(|byte| memory.of(*byte)).sum(),
                None => part.len(),
            };
            if self.bytes > self.most {
                return Err(io::ErrorKind::WriteZero.into());
            }
        }
        Ok(json.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// About what JSON is in memory once it is read, worked out from its bytes one after another.
/// Measured, not less than what a `serde_json::Value` is.
#[derive(Debug, Default)]
struct JsonMemory {
    is_in_text: bool,
    is_escaped: bool,
    is_new_object: bool,
}

impl JsonMemory {
    /// One more value of a list or an object, with the room a list keeps for more of them.
    const VALUE: usize = 64;
    /// The room a list has from its first value on.
    const LIST: usize = 128;
    /// The room an object has from its first field on, for eleven.
    const OBJECT: usize = 640;
    /// What a field of an object takes beside its key and its value.
    const FIELD: usize = 48;
    /// What a text takes beside its letters.
    const TEXT: usize = 32;

    fn of(&mut self, byte: u8) -> usize {
        if self.is_in_text {
            let ends = byte == b'"' && !self.is_escaped;
            self.is_escaped = byte == b'\\' && !self.is_escaped;
            self.is_in_text = !ends;
            return 1;
        }
        let is_first_field = self.is_new_object && byte == b'"';
        if !byte.is_ascii_whitespace() {
            self.is_new_object = byte == b'{';
            self.is_in_text = byte == b'"';
        }
        match byte {
            b'"' if is_first_field => Self::OBJECT + Self::TEXT,
            b'"' => Self::TEXT,
            b':' => Self::FIELD,
            b'[' => Self::LIST,
            b',' => Self::VALUE,
            _ => 0,
        }
    }
}

/// About what `value` is in memory, with the room its lists and objects keep for more.
pub fn json_memory(value: &Value) -> usize {
    let mut bytes = 0;
    let mut left = vec![value];
    while let Some(value) = left.pop() {
        bytes += JsonMemory::VALUE;
        match value {
            Value::String(text) => bytes += JsonMemory::TEXT + text.len(),
            Value::Array(items) => {
                bytes += JsonMemory::LIST;
                left.extend(items);
            }
            Value::Object(fields) if !fields.is_empty() => {
                bytes += JsonMemory::OBJECT;
                for (key, value) in fields {
                    bytes += JsonMemory::TEXT + key.len() + JsonMemory::FIELD;
                    left.push(value);
                }
            }
            _ => {}
        }
    }
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_text_that_is_only_looked_at_takes_nothing() {
        let room = TextRoom::of_megabytes(1);
        let taken = MEGABYTE - 2;
        assert_eq!(room.take(taken), Ok(()));
        assert_eq!(room.fits_value_of("[1, 2]"), Ok(()));
        assert_eq!(room.check(), Ok(()));
        // Each number of a list takes more in memory than in the text.
        let long = format!("[{}1]", "1,".repeat(20_000));
        assert!(room.fits_value_of(long).is_err());
        assert!(room.check().is_err());
        assert_eq!(room.taken(), taken);
    }

    #[test]
    fn no_more_text_is_made_than_there_is_room_for() {
        let room = TextRoom::of_megabytes(1);
        assert_eq!(room.take(MEGABYTE - 2), Ok(()));
        assert_eq!(room.check(), Ok(()));

        let too_long = room.take(3);
        assert_eq!(too_long, Err(TextTooLong { megabytes: 1 }));
        assert_eq!(room.check(), too_long);
        assert_eq!(room.take(usize::MAX), too_long);
        // Two bytes are left, for a shorter text.
        assert_eq!(room.take(2), Ok(()));
        assert_eq!(room.take(0), Ok(()));
        assert_eq!(room.take(1), too_long);

        let said = too_long.map_err(|error| error.to_string());
        assert_eq!(said, Err("more than 1 MB of text".to_string()));
    }

    #[test]
    fn what_is_read_to_find_a_name_takes_room_too() {
        let room = TextRoom::of_megabytes(1);
        assert_eq!(room.look_through(8_000), Ok(()));
        assert_eq!(room.taken(), 1_001);
        assert_eq!(room.look_through(0), Ok(()));
        assert_eq!(room.taken(), 1_002);
        assert_eq!(room.check(), Ok(()));

        // Where it does not suffice, no other name is looked up either.
        let too_long = Err(TextTooLong { megabytes: 1 });
        assert_eq!(room.look_through(8 * MEGABYTE), too_long);
        assert_eq!(room.look_through(0), too_long);
        assert_eq!((room.left(), room.check()), (0, too_long));
    }

    #[test]
    fn a_value_takes_the_room_of_its_json_with_its_indentation() {
        let nested = (0..100).fold(json!([1, 2]), |value, _| json!([value]));
        let written = serde_json::to_string_pretty(&nested).unwrap_or_default();
        let room = TextRoom::of_megabytes(1);
        assert_eq!(room.take_json(&nested), Ok(()));
        let left = MEGABYTE - written.len();
        assert_eq!(room.left(), left);

        // Too long, it takes what it was to count it.
        let long = json!(["a", "b".repeat(2 * MEGABYTE)]);
        assert!(room.take_json(&long).is_err());
        assert_eq!(room.left(), left - left / 8);
    }

    /// What each value takes in memory was measured in an optimized build, five megabytes of them
    /// in one list.
    #[test]
    fn json_takes_the_room_its_values_have_in_memory() -> Result<(), serde_json::Error> {
        let record = |fields: usize| {
            let fields = (0..fields).map(|n| format!(r#""field{n:02}":"value {n:02}""#));
            format!("{{{}}}", fields.collect::<Vec<_>>().join(","))
        };
        for (value, measured) in [
            ("1".to_string(), 32),
            ("{}".to_string(), 32),
            (r#""a""#.to_string(), 64),
            ("[1]".to_string(), 167),
            (r#"{"a":1}"#.to_string(), 704),
            (r#"{"a":{"a":1}}"#.to_string(), 1_375),
            (record(11), 1_376),
            (record(12), 2_817),
            (record(50), 8_452),
        ] {
            let list = format!("[{}]", vec![value.as_str(); 1_000].join(","));
            let room = TextRoom::of_megabytes(16);
            assert_eq!(room.take_value_of(&list), Ok(()));
            let each = (16 * MEGABYTE - room.left()) / 1_000;
            assert!(
                (measured..=3 * measured).contains(&each),
                "{value}: {each} bytes, measured {measured}"
            );

            // The value itself takes what its text does.
            let read: Value = serde_json::from_str(&list)?;
            let same = TextRoom::of_megabytes(16);
            assert_eq!(same.take_value(&read), Ok(()));
            assert_eq!(same.left(), room.left(), "{value}");
            let each = json_memory(&read) / 1_000;
            assert!(
                (measured..=3 * measured).contains(&each),
                "{value}: {each} bytes, measured {measured}"
            );
        }
        // Quotes, brackets and backslashes in a text are letters.
        let text = r#""\\\"{[,:\\""#;
        let room = TextRoom::of_megabytes(1);
        assert_eq!(room.take_value_of(text), Ok(()));
        assert_eq!(room.left(), MEGABYTE - JsonMemory::TEXT - text.len() + 1);
        assert!(room.take_value_of("[".repeat(MEGABYTE)).is_err());
        Ok(())
    }
}
