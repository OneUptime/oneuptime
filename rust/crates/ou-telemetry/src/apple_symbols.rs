//! A binary's symbols as OneUptime keeps them, and the function an offset into the binary falls
//! in (#9922): Node's `Common/Utils/Telemetry/AppleSymbols.ts`, the part ingest reads.
//!
//! A table is text: the header, where the binary's text ends (hex), then each symbol by rising
//! offset, as its distance from the one before (hex) and its name. The dSYM upload writes it
//! (`ou_ingest::dsym`, which re-exports these); ingest reads it back to name a crash's frames
//! ([`crate::apple_symbolication`]).

/// The first line of a stored table.
pub const APPLE_SYMBOLS_HEADER: &str = "oneuptime-apple-symbols 1";
/// The most symbols a table holds.
pub const MAX_APPLE_SYMBOLS: usize = 2_000_000;
/// JavaScript's `Number.MAX_SAFE_INTEGER`: no offset past it is kept.
pub const MAX_SAFE_INTEGER: u64 = (1 << 53) - 1;
/// The most significant hex digits `parseInt` reads as a finite number.
const MAX_FINITE_HEX_DIGITS: usize = 256;

/// A binary's symbol table: its symbols' offsets from the start of the binary, rising, their
/// names, and where its text ends (`0` when unknown).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppleSymbolTable {
    /// Each symbol's offset, rising.
    pub offsets: Vec<u64>,
    /// Each symbol's name, beside its offset.
    pub names: Vec<String>,
    /// Where the binary's text ends; no frame at or past it is named.
    pub text_end_offset: u64,
}

/// The symbol a frame's offset falls in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppleSymbolMatch {
    /// The symbol's name.
    pub name: String,
    /// How far into the symbol the offset is.
    pub symbol_offset: u64,
}

/// A binary UUID as Node keeps it: 32 hex digits, upper-case, dashed 8-4-4-4-12; dashes, braces
/// and white space around them are read past. `None` when it is no UUID (Node's
/// `normalizeAppleDebugId`).
pub fn normalize_apple_debug_id(value: &str) -> Option<String> {
    let hex: String = value
        .chars()
        .filter(|&c| !matches!(c, '-' | '{' | '}') && !is_js_space(c))
        .collect();
    if hex.len() != 32 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let hex = hex.to_ascii_uppercase();
    Some(format!(
        "{}-{}-{}-{}-{}",
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..]
    ))
}

/// Reads a symbol table as Node's `decodeAppleSymbols` does: `None` when it is not one; reading
/// stops at the first line that is not a symbol.
pub fn decode_apple_symbols(text: &str) -> Option<AppleSymbolTable> {
    let mut lines = text.split('\n');
    if lines.next() != Some(APPLE_SYMBOLS_HEADER) {
        return None;
    }
    let (negative, text_end_offset) = parse_int_hex(lines.next()?)?;
    if negative && text_end_offset > 0 {
        return None;
    }
    let mut table = AppleSymbolTable {
        offsets: Vec::new(),
        names: Vec::new(),
        text_end_offset,
    };
    let mut offset: u64 = 0;
    for (index, line) in lines.enumerate() {
        let Some(space) = line.find(' ').filter(|&at| at > 0 && at + 1 < line.len()) else {
            if line.is_empty() {
                continue;
            }
            break;
        };
        let Some((negative, delta)) = parse_int_hex(&line[..space]) else {
            break;
        };
        if (negative && delta > 0) || (index > 0 && delta == 0) {
            break;
        }
        offset = offset.saturating_add(delta);
        if offset > MAX_SAFE_INTEGER {
            break;
        }
        table.offsets.push(offset);
        table.names.push(line[space + 1..].to_string());
        if table.offsets.len() >= MAX_APPLE_SYMBOLS {
            break;
        }
    }
    Some(table)
}

/// The symbol an offset into the binary falls in: Node's `lookupAppleSymbol`.
pub fn lookup_apple_symbol(table: &AppleSymbolTable, offset: u64) -> Option<AppleSymbolMatch> {
    if table.text_end_offset > 0 && offset >= table.text_end_offset {
        return None;
    }
    let index = table
        .offsets
        .partition_point(|&start| start <= offset)
        .checked_sub(1)?;
    Some(AppleSymbolMatch {
        name: table.names.get(index)?.clone(),
        symbol_offset: offset - table.offsets.get(index)?,
    })
}

/// What JavaScript's `parseInt(text, 16)` reads: white space, a sign, an optional `0x`, then
/// hex digits up to the first that is not one. `None` where it reads `NaN` or `Infinity`; the
/// sign beside the value, which saturates past `u64::MAX`.
pub fn parse_int_hex(text: &str) -> Option<(bool, u64)> {
    let text = text.trim_start_matches(is_js_space);
    let (negative, text) = match text.as_bytes().first() {
        Some(b'-') => (true, &text[1..]),
        Some(b'+') => (false, &text[1..]),
        _ => (false, text),
    };
    let text = text
        .strip_prefix("0x")
        .or_else(|| text.strip_prefix("0X"))
        .unwrap_or(text);
    let digits = text.bytes().take_while(u8::is_ascii_hexdigit).count();
    let significant = text[..digits].trim_start_matches('0').len();
    if digits == 0 || significant > MAX_FINITE_HEX_DIGITS {
        return None;
    }
    let value = text[..digits]
        .chars()
        .filter_map(|c| c.to_digit(16))
        .fold(0u64, |value, digit| {
            value.saturating_mul(16).saturating_add(u64::from(digit))
        });
    Some((negative, value))
}

/// JavaScript's white space and line terminators, which `trim`, `parseInt` and `\s` read past.
pub fn is_js_space(c: char) -> bool {
    matches!(
        c,
        '\t' | '\n' | '\u{b}' | '\u{c}' | '\r' | ' ' | '\u{a0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200a}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202f}'
                | '\u{205f}'
                | '\u{3000}'
                | '\u{feff}'
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_frame_is_named_by_the_symbol_it_falls_in_and_none_past_the_text() {
        let Some(table) = decode_apple_symbols(
            "oneuptime-apple-symbols 1\n3000\n1000 _main\n800 $s5MyApp18CartViewControllerC8checkoutyyF",
        ) else {
            return;
        };
        assert_eq!(table.offsets, vec![0x1000, 0x1800]);
        assert_eq!(lookup_apple_symbol(&table, 0x0fff), None);
        assert_eq!(
            lookup_apple_symbol(&table, 0x1004),
            Some(AppleSymbolMatch {
                name: "_main".to_string(),
                symbol_offset: 4
            })
        );
        assert_eq!(
            lookup_apple_symbol(&table, 0x1900).map(|found| found.name),
            Some("$s5MyApp18CartViewControllerC8checkoutyyF".to_string())
        );
        assert_eq!(lookup_apple_symbol(&table, 0x3000), None);
    }

    #[test]
    fn uuids_are_read_as_node_reads_them() {
        assert_eq!(
            normalize_apple_debug_id("70b89f27-1634-3580-a695-57cdb41d7743").as_deref(),
            Some("70B89F27-1634-3580-A695-57CDB41D7743")
        );
        assert_eq!(
            normalize_apple_debug_id(" {70B89F2716343580A69557CDB41D7743} ").as_deref(),
            Some("70B89F27-1634-3580-A695-57CDB41D7743")
        );
        assert_eq!(normalize_apple_debug_id("70B89F27"), None);
        assert_eq!(
            normalize_apple_debug_id("Z0B89F27-1634-3580-A695-57CDB41D7743"),
            None
        );
    }
}
