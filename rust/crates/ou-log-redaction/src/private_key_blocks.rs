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
}
