//! Reads DER where something has to be known before OpenSSL reads it.

use openssl::base64::decode_block;

pub(crate) const INTEGER: u8 = 0x02;
/// The name of an algorithm or of a use (an OID).
pub(crate) const NAME: u8 = 0x06;
pub(crate) const LIST: u8 = 0x30;
const SET: u8 = 0x31;

/// What the lines of base64 `text` hold.
pub(crate) fn of_base64(text: &str) -> Option<Vec<u8>> {
    let text: String = text.split_whitespace().collect();
    decode_block(&text).ok()
}

/// The number `bytes` stand for, or the highest there is if it is higher.
pub(crate) fn number(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0, |number: u64, byte| {
        number.saturating_mul(256).saturating_add(u64::from(*byte))
    })
}

/// Every element of `der`, its tag and what it holds, in the order they begin: those of a list
/// come right after the list, which has nothing here itself. `None` where it is no DER.
pub(crate) fn elements(mut der: &[u8]) -> Option<Vec<(u8, &[u8])>> {
    const HOLDS_OTHERS: u8 = 0x20;
    const LONG_TAG: u8 = 0x1f;
    /// Of a tag that means what the list it stands in says.
    const OF_ITS_LIST: u8 = 0x80;
    let mut elements = Vec::new();
    while let Some((&tag, rest)) = der.split_first() {
        let (&size, rest) = rest.split_first()?;
        let (length, rest) = match size {
            0..=0x7f => (usize::from(size), rest),
            _ => {
                let (length, rest) = rest.split_at_checked(usize::from(size & 0x7f))?;
                (usize::try_from(number(length)).ok()?, rest)
            }
        };
        let holds_others = tag & HOLDS_OTHERS != 0;
        // OpenSSL reads a string in pieces too, whatever the pieces are. DER has none.
        let is_list = [LIST, SET].contains(&tag) || tag & OF_ITS_LIST != 0;
        if tag & LONG_TAG == LONG_TAG || (holds_others && !is_list) {
            return None;
        }
        if holds_others {
            elements.push((tag, &[][..]));
            der = rest;
            continue;
        }
        let (content, rest) = rest.split_at_checked(length)?;
        elements.push((tag, content));
        der = rest;
    }
    Some(elements)
}

#[cfg(test)]
mod tests {
    use super::{elements, number};

    /// Some elements: the tag and what it holds.
    type Elements = Vec<(u8, &'static [u8])>;

    #[test]
    fn elements_are_found_wherever_they_stand() {
        let rows: [(&[u8], Elements); 5] = [
            (&[], vec![]),
            (
                &[2, 1, 5, 0x30, 4, 2, 2, 1, 0, 4, 0],
                vec![(2, &[5]), (0x30, &[]), (2, &[1, 0]), (4, &[])],
            ),
            // A length in two bytes, and one that is not told but marked at its end.
            (&[0x30, 0x81, 3, 2, 1, 9], vec![(0x30, &[]), (2, &[9])]),
            (
                &[0x30, 0x80, 2, 1, 9, 0, 0],
                vec![(0x30, &[]), (2, &[9]), (0, &[])],
            ),
            (&[0xa0, 3, 6, 1, 7], vec![(0xa0, &[]), (6, &[7])]),
        ];
        for (der, expected) in rows {
            assert_eq!(elements(der), Some(expected), "{der:?}");
        }
        for broken in [
            &[2][..],
            &[2, 5, 1],
            &[0x30, 0x82, 1],
            &[0x3f, 1, 0],
            // A string in pieces, of which one looks like a number.
            &[0x24, 3, 2, 1, 0],
        ] {
            assert_eq!(elements(broken), None, "{broken:?}");
        }
    }

    #[test]
    fn a_number_of_any_length_is_read() {
        for (bytes, expected) in [
            (&[][..], 0),
            (&[1, 0], 256),
            (&[1, 0, 0, 0, 0, 0, 0, 0, 0], u64::MAX),
        ] {
            assert_eq!(number(bytes), expected, "{bytes:?}");
        }
    }
}
