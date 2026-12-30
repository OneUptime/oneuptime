//! Node's `Common/Utils/PrivateKeyBlocks`: the PEM private key blocks in a text, each from its
//! `BEGIN` line to the first `END` line after it, found in time in line with the text's length
//! however many `BEGIN` lines it holds with no `END` after them: a `BEGIN` with no `END` after
//! it ends the search.

use std::ops::Range;
use std::sync::LazyLock;

use regex_automata::meta::Regex;
use regex_automata::Input;

/// What every block's first line starts with.
const HEADER_START: &str = "-----BEGIN ";

/// `PRIVATE_KEY_HEADER` and `PRIVATE_KEY_FOOTER`. Both are constants that compile; one that
/// did not would find nothing.
static LINES: LazyLock<Option<(Regex, Regex)>> = LazyLock::new(|| {
    Some((
        Regex::new(r"-----BEGIN (?:[A-Z0-9]+ )*PRIVATE KEY-----").ok()?,
        Regex::new(r"-----END (?:[A-Z0-9]+ )*PRIVATE KEY-----").ok()?,
    ))
});

/// A text with its private key blocks replaced (`ReplacedPrivateKeyBlocks`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplacedPrivateKeyBlocks {
    pub text: String,
    /// How many blocks were replaced.
    pub count: usize,
}

/// `findPrivateKeyBlocks`: where each block is, as byte ranges of `text`, in order.
pub fn find_private_key_blocks(text: &str) -> Vec<Range<usize>> {
    let mut blocks = Vec::new();
    let Some((header, footer)) = LINES.as_ref().filter(|_| text.contains(HEADER_START)) else {
        return blocks;
    };
    let mut position = 0;
    while let Some(begin) = header.find(Input::new(text).range(position..)) {
        let Some(end) = footer.find(Input::new(text).range(begin.end()..)) else {
            break;
        };
        position = end.end();
        blocks.push(begin.start()..position);
    }
    blocks
}

/// `replacePrivateKeyBlocks`: `text` with each block replaced by `replacement`.
pub fn replace_private_key_blocks(text: &str, replacement: &str) -> ReplacedPrivateKeyBlocks {
    let blocks = find_private_key_blocks(text);
    let mut kept = String::with_capacity(text.len());
    let mut position = 0;
    for block in &blocks {
        kept.push_str(&text[position..block.start]);
        kept.push_str(replacement);
        position = block.end;
    }
    kept.push_str(&text[position..]);
    ReplacedPrivateKeyBlocks {
        text: kept,
        count: blocks.len(),
    }
}

/// Returns true when `b` is a standard PEM base64 character (`A-Z`, `a-z`, `0-9`, `+`, `/`, `=`).
fn is_pem_base64_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'=')
}

/// Returns true when `trimmed` is an RFC 1421 PEM encapsulation header line that can precede the
/// base64 body of an encrypted private key (e.g. `Proc-Type: 4,ENCRYPTED`, `DEK-Info: ...`).
fn is_pem_encapsulation_header_line(trimmed: &str) -> bool {
    let Some((name, value)) = trimmed.split_once(':') else {
        return false;
    };
    let name = name.trim();
    !name.is_empty()
        && !value.trim().is_empty()
        && (name.eq_ignore_ascii_case("Proc-Type")
            || name.eq_ignore_ascii_case("DEK-Info")
            || name.eq_ignore_ascii_case("Content-Domain")
            || name.eq_ignore_ascii_case("Originator-Certificate")
            || name.eq_ignore_ascii_case("Issuer-Certificate")
            || name.eq_ignore_ascii_case("MIC-Info")
            || name.eq_ignore_ascii_case("Key-Info"))
}

/// Returns true when `trimmed` is a single multi-line PEM base64 payload line (optionally cut
/// off with `...` or `…`) or a partial/truncated `-----END...` footer marker.
fn is_pem_body_or_partial_end_line(trimmed: &str) -> bool {
    if trimmed.is_empty() {
        return false;
    }
    if trimmed.starts_with("-----END") || trimmed.starts_with("----") {
        return trimmed
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | ' '));
    }
    let body = trimmed
        .strip_suffix("...")
        .or_else(|| trimmed.strip_suffix('…'))
        .unwrap_or(trimmed);
    !body.is_empty() && body.bytes().all(is_pem_base64_char)
}

/// Scans forward from `header_end` (immediately after `-----BEGIN ... PRIVATE KEY-----`) when no
/// matching `-----END ...-----` marker is present, returning the byte index where the truncated
/// private key payload ends.
fn find_truncated_private_key_end(text: &str, header_end: usize) -> usize {
    let rest = &text[header_end..];
    let first_nl = rest.find('\n');
    let first_line_raw = match first_nl {
        Some(idx) => &rest[..idx],
        None => rest,
    };
    let first_line_trimmed = first_line_raw.trim_end_matches('\r').trim();
    if !first_line_trimmed.is_empty() {
        // Inline single-line or JSON-escaped (`\n`) payload immediately after the header.
        let bytes = rest.as_bytes();
        let mut end = 0usize;
        let mut cursor = 0usize;
        while cursor < bytes.len() {
            if bytes[cursor] == b'\n' || bytes[cursor] == b'\r' {
                break;
            }
            if bytes[cursor] == b' ' || bytes[cursor] == b'\t' {
                cursor += 1;
                continue;
            }
            if bytes[cursor] == b'\\'
                && bytes
                    .get(cursor + 1)
                    .is_some_and(|n| matches!(*n, b'n' | b'r'))
            {
                cursor += 2;
                end = cursor;
                continue;
            }
            if rest[cursor..].starts_with("-----END") {
                cursor += "-----END".len();
                while cursor < bytes.len()
                    && (bytes[cursor].is_ascii_alphanumeric()
                        || matches!(bytes[cursor], b'-' | b' '))
                {
                    cursor += 1;
                }
                end = cursor;
                continue;
            }
            if rest[cursor..].starts_with("...") && end > 0 {
                cursor += 3;
                end = cursor;
                break;
            }
            if rest[cursor..].starts_with('…') && end > 0 {
                cursor += '…'.len_utf8();
                end = cursor;
                break;
            }
            if is_pem_base64_char(bytes[cursor]) {
                let tok_start = cursor;
                while cursor < bytes.len() && is_pem_base64_char(bytes[cursor]) {
                    cursor += 1;
                }
                let token = &rest[tok_start..cursor];
                let looks_like_b64 = end == 0
                    || token.len() >= 16
                    || token
                        .bytes()
                        .any(|b| matches!(b, b'+' | b'/' | b'=' | b'0'..=b'9'));
                if looks_like_b64 {
                    end = cursor;
                    continue;
                }
                break;
            }
            break;
        }
        if first_nl.is_none() || end < first_line_raw.len() {
            return header_end + end;
        }
    }

    let mut consumed_end = header_end;
    let mut pos = match first_nl {
        Some(idx) => header_end + idx + 1,
        None => return consumed_end,
    };

    while pos < text.len() {
        let line_start = pos;
        let line_end = match text[pos..].find('\n') {
            Some(rel) => pos + rel,
            None => text.len(),
        };
        let next_pos = if line_end < text.len() {
            line_end + 1
        } else {
            line_end
        };
        let trimmed = text[line_start..line_end].trim_end_matches('\r').trim();

        if trimmed.is_empty() {
            // Encrypted PEM (RFC 1421) places a blank line between headers (`DEK-Info:`) and
            // the base64 body. Only continue across a blank line if the next non-empty line is
            // unmistakably PEM base64 material or a partial `-----END` footer.
            let mut peek = next_pos;
            let mut next_is_pem_body = false;
            while peek < text.len() {
                let p_end = match text[peek..].find('\n') {
                    Some(rel) => peek + rel,
                    None => text.len(),
                };
                let p_trimmed = text[peek..p_end].trim_end_matches('\r').trim();
                if !p_trimmed.is_empty() {
                    next_is_pem_body = is_pem_body_or_partial_end_line(p_trimmed)
                        && (p_trimmed.starts_with("-----END")
                            || p_trimmed.len() >= 16
                            || p_trimmed
                                .bytes()
                                .any(|b| matches!(b, b'+' | b'/' | b'=' | b'0'..=b'9')));
                    break;
                }
                peek = if p_end < text.len() { p_end + 1 } else { p_end };
            }
            if next_is_pem_body {
                pos = next_pos;
                continue;
            }
            break;
        }

        if is_pem_encapsulation_header_line(trimmed) || is_pem_body_or_partial_end_line(trimmed) {
            consumed_end = line_end;
            pos = next_pos;
            continue;
        }

        break;
    }

    consumed_end
}

/// Replaces PEM private key blocks (`-----BEGIN ... PRIVATE KEY-----...-----END ... PRIVATE KEY-----`),
/// including truncated blocks whose closing `-----END ...-----` marker was cut off (e.g., due to
/// log/event summary truncation). Non-private PEM blocks such as certificates are preserved.
pub fn replace_private_key_blocks_including_truncated(
    text: &str,
    replacement: &str,
) -> ReplacedPrivateKeyBlocks {
    if !text.contains(HEADER_START) {
        return ReplacedPrivateKeyBlocks {
            text: text.to_string(),
            count: 0,
        };
    }
    let mut out = String::with_capacity(text.len());
    let mut cursor = 0usize;
    let mut count = 0usize;
    while cursor < text.len() {
        let Some(begin_rel) = text[cursor..].find(HEADER_START) else {
            out.push_str(&text[cursor..]);
            break;
        };
        let begin_idx = cursor + begin_rel;
        let after_begin = begin_idx + HEADER_START.len();
        let Some(header_end_rel) = text[after_begin..].find("-----") else {
            out.push_str(&text[cursor..]);
            break;
        };
        let label = &text[after_begin..after_begin + header_end_rel];
        let header_end = after_begin + header_end_rel + "-----".len();
        if !label.contains('\n')
            && !label.contains('\r')
            && label.len() <= 64
            && label.to_ascii_uppercase().contains("PRIVATE KEY")
        {
            let end_marker = format!("-----END {label}-----");
            if let Some(end_rel) = text[header_end..].find(&end_marker) {
                out.push_str(&text[cursor..begin_idx]);
                out.push_str(replacement);
                count += 1;
                cursor = header_end + end_rel + end_marker.len();
                continue;
            }
            let truncated_end = find_truncated_private_key_end(text, header_end);
            out.push_str(&text[cursor..begin_idx]);
            out.push_str(replacement);
            count += 1;
            cursor = truncated_end;
            continue;
        }
        out.push_str(&text[cursor..header_end]);
        cursor = header_end;
    }
    ReplacedPrivateKeyBlocks { text: out, count }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A block's first line, made up at run time.
    const BEGIN: &str = concat!("-----BEGIN", " ");

    fn block(kind: &str, body: &str) -> String {
        format!("{BEGIN}{kind}PRIVATE KEY-----\n{body}\n-----END {kind}PRIVATE KEY-----")
    }

    #[test]
    fn each_block_runs_to_the_first_end_after_its_begin() {
        let text = format!(
            "a {} b {} c",
            block("RSA ", "MIIx"),
            block("ENCRYPTED ", "MIIy")
        );
        let blocks = find_private_key_blocks(&text);
        assert_eq!(blocks.len(), 2);
        assert_eq!(
            replace_private_key_blocks(&text, "[gone]"),
            ReplacedPrivateKeyBlocks {
                text: "a [gone] b [gone] c".to_string(),
                count: 2,
            }
        );
    }

    #[test]
    fn a_begin_with_no_end_after_it_ends_the_search() {
        let open = format!("{BEGIN}PRIVATE KEY-----");
        let text = format!("{open} x -----END PUBLIC KEY----- y");
        assert!(find_private_key_blocks(&text).is_empty());
        let text = format!("{} {open} then {}", block("", "z"), block("", "w"));
        assert_eq!(
            replace_private_key_blocks(&text, "-").text,
            "- -".to_string()
        );
        let text = format!("{} {open} open", block("", "z"));
        assert_eq!(
            replace_private_key_blocks(&text, "-").text,
            format!("- {open} open")
        );
        assert_eq!(replace_private_key_blocks("plain", "-").count, 0);
        assert!(find_private_key_blocks(&format!("{BEGIN}CERTIFICATE-----")).is_empty());
    }

    #[test]
    fn replaces_truncated_private_key_blocks_without_end_marker() {
        let truncated_rsa = format!(
            "load failed: {BEGIN}RSA PRIVATE KEY-----\nMIIEpAIBAAKCAQEAchunk1\nMIIEpAIBAAKCAQEAchunk2"
        );
        let replaced = replace_private_key_blocks_including_truncated(&truncated_rsa, "[REDACTED]");
        assert_eq!(replaced.text, "load failed: [REDACTED]");
        assert_eq!(replaced.count, 1);

        let with_trailing = format!(
            "err:\n{BEGIN}EC PRIVATE KEY-----\nMHcCAQEEIPsecretEcLineOne123456==\n\nNext event: ok"
        );
        let replaced = replace_private_key_blocks_including_truncated(&with_trailing, "[REDACTED]");
        assert_eq!(replaced.text, "err:\n[REDACTED]\n\nNext event: ok");
        assert_eq!(replaced.count, 1);

        let cert = format!("{BEGIN}CERTIFICATE-----\nMIIBIjAN\n-----END CERTIFICATE-----");
        let kept = replace_private_key_blocks_including_truncated(&cert, "[REDACTED]");
        assert_eq!(kept.text, cert);
        assert_eq!(kept.count, 0);
    }
}
