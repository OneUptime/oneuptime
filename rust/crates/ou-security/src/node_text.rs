//! Text read the way Node reads it, for answers that must match the Node services.

/// `ObjectID.isValidUUID` (`Types/ObjectID.ts`): the hyphenated form only, hex
/// digits in any case. `Uuid::parse_str` also takes the simple, braced and URN
/// forms, which Node refuses.
pub(crate) fn is_hyphenated_uuid(id: &str) -> bool {
    id.len() == 36
        && id.bytes().enumerate().all(|(at, b)| match at {
            8 | 13 | 18 | 23 => b == b'-',
            _ => b.is_ascii_hexdigit(),
        })
}
