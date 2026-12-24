//! A server's answer, looked through with a loop before the driver reads it.

use thiserror::Error;

/// The longest message a MongoDB server sends (its `maxMessageSizeBytes`), which the driver reads.
pub(crate) const MAX_MESSAGE_BYTES: usize = 48 * 1024 * 1024;
/// What every message begins with: its length, its number, the number it answers, its kind.
pub(crate) const HEADER_BYTES: usize = 16;
/// The kind of the only message the driver reads, an `OP_MSG`.
const OP_MSG: [u8; 4] = 2013_i32.to_le_bytes();
/// As deep as a MongoDB server nests what it sends: 180 levels of a document it keeps, and what it
/// puts around them.
pub(crate) const MAX_LEVELS: usize = 200;

/// Why an answer does not get to the driver.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub(crate) enum Refusal {
    #[error("answered with documents nested deeper than {MAX_LEVELS} levels")]
    TooDeep,
    #[error("sent an answer that cannot be read")]
    Unreadable,
}

/// Checks a whole `message`: that it is an `OP_MSG` of one document, no deeper than
/// [`MAX_LEVELS`]. Every byte is accounted for, so the driver finds the same documents in it.
pub(crate) fn check(message: &[u8]) -> Result<(), Refusal> {
    let document = message
        .get(HEADER_BYTES - OP_MSG.len()..)
        .and_then(|rest| rest.strip_prefix(&OP_MSG))
        // Its flags, then its one section, of the kind that is a document.
        .and_then(|rest| rest.get(4..))
        .and_then(|sections| sections.strip_prefix(&[0]))
        .ok_or(Refusal::Unreadable)?;
    match document.len() - end_of(document)? {
        // A checksum may follow.
        0 | 4 => Ok(()),
        _ => Err(Refusal::Unreadable),
    }
}

/// Where the BSON document `bytes` begin with ends, once everything in it is walked through.
fn end_of(bytes: &[u8]) -> Result<usize, Refusal> {
    let mut reader = Reader { bytes, at: 0 };
    let end = reader.document()?;
    // The ends of the documents around the next field.
    let mut around = vec![end];
    while let Some(innermost) = around.last() {
        let kind = reader.byte()?;
        if kind == 0 {
            if reader.at != *innermost {
                return Err(Refusal::Unreadable);
            }
            around.pop();
            continue;
        }
        reader.name()?;
        match kind {
            // A document and an array.
            0x03 | 0x04 => around.push(reader.document()?),
            // Code with its variables, the length of both first.
            0x0F => {
                let end = reader.document()?;
                reader.string()?;
                let variables = reader.document()?;
                if variables != end {
                    return Err(Refusal::Unreadable);
                }
                around.push(variables);
            }
            // A string, code and a symbol.
            0x02 | 0x0D | 0x0E => reader.string()?,
            // Bytes, with a byte that says what they are.
            0x05 => {
                let length = reader.length()?;
                reader.skip(1)?;
                reader.skip(length)?;
            }
            // A regular expression and its options.
            0x0B => {
                reader.name()?;
                reader.name()?;
            }
            // A pointer: a collection and an id.
            0x0C => {
                reader.string()?;
                reader.skip(12)?;
            }
            _ => reader.skip(length_of(kind).ok_or(Refusal::Unreadable)?)?,
        }
        if around.len() > MAX_LEVELS {
            return Err(Refusal::TooDeep);
        }
    }
    Ok(end)
}

/// The length of a value of `kind`, where all of them have the same.
fn length_of(kind: u8) -> Option<usize> {
    Some(match kind {
        // Undefined, null, and the keys below and above all others.
        0x06 | 0x0A | 0x7F | 0xFF => 0,
        // A yes or no.
        0x08 => 1,
        // A number of 32 bits.
        0x10 => 4,
        // A number of 64 bits, with or without a fraction, a date and a timestamp.
        0x01 | 0x09 | 0x11 | 0x12 => 8,
        // An id.
        0x07 => 12,
        // A decimal number.
        0x13 => 16,
        _ => return None,
    })
}

/// A place in bytes of BSON.
struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl Reader<'_> {
    fn skip(&mut self, count: usize) -> Result<(), Refusal> {
        self.at = self.end(self.at, count)?;
        Ok(())
    }

    /// `count` bytes after `from`, if there are as many.
    fn end(&self, from: usize, count: usize) -> Result<usize, Refusal> {
        from.checked_add(count)
            .filter(|end| *end <= self.bytes.len())
            .ok_or(Refusal::Unreadable)
    }

    fn byte(&mut self) -> Result<u8, Refusal> {
        let byte = *self.bytes.get(self.at).ok_or(Refusal::Unreadable)?;
        self.at += 1;
        Ok(byte)
    }

    fn length(&mut self) -> Result<usize, Refusal> {
        let length = self
            .bytes
            .get(self.at..)
            .and_then(|rest| rest.first_chunk::<4>())
            .and_then(|length| usize::try_from(i32::from_le_bytes(*length)).ok())
            .ok_or(Refusal::Unreadable)?;
        self.at += 4;
        Ok(length)
    }

    /// Reads the length a document begins with: where it ends.
    fn document(&mut self) -> Result<usize, Refusal> {
        let start = self.at;
        let length = self.length()?;
        self.end(start, length)
    }

    fn string(&mut self) -> Result<(), Refusal> {
        let length = self.length()?;
        self.skip(length)
    }

    /// A name, or any other text a zero ends.
    fn name(&mut self) -> Result<(), Refusal> {
        while self.byte()? != 0 {}
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{message, nested_answer};
    use mongodb::bson::spec::BinarySubtype;
    use mongodb::bson::{
        doc, oid::ObjectId, Binary, Bson, DateTime, Decimal128, Document, JavaScriptCodeWithScope,
        Regex, Timestamp,
    };

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn bytes_of(document: &Document) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
        let mut bytes = Vec::new();
        document.to_writer(&mut bytes)?;
        Ok(bytes)
    }

    /// A document with a value of every kind there is.
    fn every_kind() -> Result<Document, Box<dyn std::error::Error>> {
        Ok(doc! {
            "double": 1.5,
            "text": "a \u{0} in the middle",
            "document": { "list": [1_i32, { "deeper": [] }, "x"] },
            "bytes": Binary { subtype: BinarySubtype::Generic, bytes: vec![0, 3, 4, 0] },
            "old bytes": Binary { subtype: BinarySubtype::BinaryOld, bytes: vec![0; 9] },
            "undefined": Bson::Undefined,
            "id": ObjectId::from_bytes([3; 12]),
            "yes": true,
            "date": DateTime::from_millis(1_700_000_000_000),
            "null": Bson::Null,
            "pattern": Regex { pattern: "^a".try_into()?, options: "i".try_into()? },
            "code": Bson::JavaScriptCode("return 1".to_string()),
            "symbol": Bson::Symbol("name".to_string()),
            "code with variables": JavaScriptCodeWithScope {
                code: "return a".to_string(),
                scope: doc! { "a": { "b": 1_i32 } },
            },
            "int": 7_i32,
            "timestamp": Timestamp { time: 1, increment: 2 },
            "long": 7_i64,
            "decimal": Decimal128::from_bytes([1; 16]),
            "least": Bson::MinKey,
            "most": Bson::MaxKey,
            "": "a field without a name",
        })
    }

    #[test]
    fn an_answer_with_a_value_of_every_kind_passes() -> TestResult {
        let bytes = bytes_of(&every_kind()?)?;
        assert_eq!(end_of(&bytes), Ok(bytes.len()));
        assert_eq!(check(&message(1, &bytes)), Ok(()));
        // With a checksum after it.
        let mut checked = message(1, &bytes);
        checked.extend_from_slice(&[1, 2, 3, 4]);
        assert_eq!(check(&checked), Ok(()));
        Ok(())
    }

    #[test]
    fn an_answer_nested_as_deep_as_mongodb_nests_passes_and_one_level_more_does_not() -> TestResult
    {
        // The answer itself is the first level.
        let deepest = nested_answer(&doc! { "ok": 1.0 }, MAX_LEVELS - 1)?;
        assert_eq!(check(&message(1, &deepest)), Ok(()));
        let deeper = nested_answer(&doc! { "ok": 1.0 }, MAX_LEVELS)?;
        assert_eq!(check(&message(1, &deeper)), Err(Refusal::TooDeep));
        Ok(())
    }

    #[test]
    fn an_answer_nested_without_end_is_refused_with_a_loop() -> TestResult {
        let answer = message(1, &nested_answer(&doc! {}, 1_000_000)?);
        let refused = ou_testkit::on_a_server_thread(move || check(&answer))?;
        assert_eq!(refused, Err(Refusal::TooDeep));
        Ok(())
    }

    /// How deep `value` nests, itself the first level when it is a document or a list.
    fn levels(value: &Bson) -> usize {
        let inside = match value {
            Bson::Document(document) => document.values().map(levels).max(),
            Bson::Array(list) => list.iter().map(levels).max(),
            Bson::JavaScriptCodeWithScope(code) => code.scope.values().map(levels).max(),
            _ => return 0,
        };
        1 + inside.unwrap_or(0)
    }

    /// An answer with a wrong length somewhere: the driver would go on at another byte than the
    /// one the server means, here in the middle of bytes that are documents nested too deeply.
    #[test]
    fn a_wrong_length_leads_the_driver_to_nothing_deeper_than_the_check_found() -> TestResult {
        let hidden = nested_answer(&doc! {}, MAX_LEVELS + 50)?;
        let mut document = every_kind()?;
        document.insert(
            "hidden",
            Binary {
                subtype: BinarySubtype::Generic,
                bytes: hidden.clone(),
            },
        );
        let bytes = bytes_of(&document)?;
        assert_eq!(end_of(&bytes), Ok(bytes.len()));
        let mut read = 0;
        for at in 0..bytes.len() - hidden.len() {
            for value in [0, 1, 3, 4, 5, 6, 0x0F, 0x20, 0x7F, 0xFF] {
                let mut changed = bytes.clone();
                changed[at] = value;
                if check(&message(1, &changed)).is_err() {
                    continue;
                }
                let Ok(document) = Document::from_reader(&mut changed.as_slice()) else {
                    continue;
                };
                read += 1;
                let levels = levels(&Bson::Document(document));
                assert!(levels <= MAX_LEVELS, "{value} at {at}: {levels} levels");
            }
        }
        assert!(read > 0);
        Ok(())
    }

    #[test]
    fn an_answer_whose_lengths_do_not_fit_is_refused() -> TestResult {
        let bytes = bytes_of(&every_kind()?)?;
        for cut in 0..bytes.len() {
            assert_eq!(end_of(&bytes[..cut]), Err(Refusal::Unreadable), "{cut}");
        }

        // The length before code and its variables says where the next field begins.
        let code = bytes_of(&doc! {
            "c": JavaScriptCodeWithScope { code: "1".to_string(), scope: doc! {} },
            "next": 1_i32,
        })?;
        assert_eq!(end_of(&code), Ok(code.len()));
        let mut longer = code.clone();
        longer[7] += 1;
        assert_eq!(end_of(&longer), Err(Refusal::Unreadable));
        Ok(())
    }

    #[test]
    fn a_message_of_another_kind_is_refused() -> TestResult {
        let document = bytes_of(&doc! { "ok": 1.0 })?;
        let whole = message(1, &document);
        assert_eq!(check(&whole), Ok(()));
        for (at, value) in [
            // An OP_COMPRESSED, which the driver would unpack.
            (12, 0xDC),
            // A section that is a list of documents.
            (20, 1),
        ] {
            let mut other = whole.clone();
            other[at] = value;
            assert_eq!(check(&other), Err(Refusal::Unreadable), "{value} at {at}");
        }
        let mut two = whole.clone();
        two.push(0);
        two.extend_from_slice(&document);
        assert_eq!(check(&two), Err(Refusal::Unreadable));
        assert_eq!(check(&whole[..19]), Err(Refusal::Unreadable));
        assert_eq!(check(&[]), Err(Refusal::Unreadable));
        Ok(())
    }
}
