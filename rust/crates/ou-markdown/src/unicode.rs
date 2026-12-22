//! Unicode general-category predicates matching JavaScript's `/[\p{L}\p{N}]/u`
//! and `/[\p{P}\p{S}]/u` classes, backed by `icu_properties` (ICU4X) so no
//! hand-maintained code-point tables drift when `rustc` upgrades Unicode.

use icu_properties::props::{GeneralCategory, GeneralCategoryGroup};
use icu_properties::CodePointMapData;

/// Whether `ch` matches JavaScript's `/[\p{L}\p{N}]/u` (Unicode General
/// Category `Letter` or `Number`), excluding `Other_Alphabetic` marks and
/// symbols that Rust's `char::is_alphanumeric` counts.
pub(crate) fn is_js_word_char(ch: char) -> bool {
    if ch.is_ascii() {
        return ch.is_ascii_alphanumeric();
    }
    let category = CodePointMapData::<GeneralCategory>::new().get(ch);
    GeneralCategoryGroup::Letter.contains(category)
        || GeneralCategoryGroup::Number.contains(category)
}

/// Whether `ch` matches JavaScript's `/[\p{L}\p{N}]/u` when tested on a single
/// UTF-16 code unit (`text[index]`), as `FeedMarkdown.ts` (`escapeSentenceStyle`)
/// and `EmailPlainText.ts` (`WORD_ENDING`) test it: a character past U+FFFF
/// yields a lone surrogate half in JavaScript and never matches.
pub(crate) fn is_js_word_code_unit(ch: char) -> bool {
    u16::try_from(u32::from(ch)).is_ok() && is_js_word_char(ch)
}

/// Whether `ch` matches JavaScript's `/[\p{P}\p{S}]/u` (Unicode General
/// Category `Punctuation` or `Symbol`), as `SlowMarkdown.ts`
/// (`PUNCTUATION_OR_SYMBOL`) tests what a backslash escapes for `marked`.
pub(crate) fn is_js_punctuation_or_symbol(ch: char) -> bool {
    if ch.is_ascii() {
        return ch.is_ascii_punctuation();
    }
    let category = CodePointMapData::<GeneralCategory>::new().get(ch);
    GeneralCategoryGroup::Punctuation.contains(category)
        || GeneralCategoryGroup::Symbol.contains(category)
}
