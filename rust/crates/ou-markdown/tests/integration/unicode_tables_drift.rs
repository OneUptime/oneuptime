//! Guards that `ou-markdown` derives Unicode word & punctuation classes from
//! `icu_properties` (never hand-maintained BMP tables that drift across
//! `rustc`/Node Unicode upgrades) and reuses `ou_config::js::trim` without
//! duplicate helpers (#13853).

use icu_properties::props::{GeneralCategory, GeneralCategoryGroup};
use icu_properties::CodePointMapData;
use ou_markdown::{
    get_inline_character_count, get_marked_line_work, EmailPlainText, FeedMarkdown, MarkdownArg,
};
use std::fs;
use std::path::Path;

fn collect_rs_files(dir: &Path, out: &mut Vec<std::path::PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_rs_files(&path, out);
        } else if path.extension().and_then(|e| e.to_str()) == Some("rs") {
            out.push(path);
        }
    }
}

#[test]
fn no_hand_maintained_unicode_tables_or_duplicate_js_trim_remain_in_src() {
    let src_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    collect_rs_files(&src_dir, &mut files);
    assert!(
        !files.is_empty(),
        "expected source files in {}",
        src_dir.display()
    );

    for path in files {
        let read = fs::read_to_string(&path);
        assert!(read.is_ok(), "failed reading {}", path.display());
        let Ok(content) = read else {
            continue;
        };
        assert!(
            !content.contains("ALPHABETIC_MARKS"),
            "{} must not define hardcoded ALPHABETIC_MARKS table",
            path.display()
        );
        assert!(
            !content.contains("ALPHABETIC_NEITHER_LETTER_NOR_NUMBER"),
            "{} must not define hardcoded ALPHABETIC_NEITHER_LETTER_NOR_NUMBER table",
            path.display()
        );
        assert!(
            !content.contains("fn js_trim("),
            "{} must import ou_config::js::trim instead of defining js_trim",
            path.display()
        );
        assert!(
            !content.contains("fn is_js_whitespace("),
            "{} must import ou_config::js::is_whitespace instead of defining is_js_whitespace",
            path.display()
        );
    }
}

#[test]
fn icu_properties_word_and_punctuation_classes_match_unicode_general_categories() {
    let gc = CodePointMapData::<GeneralCategory>::new();

    // Every BMP code point classified differently by `char::is_alphanumeric`
    // vs ICU4X `Letter | Number` must be an `Other_Alphabetic` Mark/Symbol or
    // a newly-assigned code point from a newer `rustc` Unicode release (never
    // a missed Letter or Number).
    let mut other_alphabetic_marks_and_symbols = 0usize;
    for cp in 0u32..=0xFFFF {
        let Some(ch) = char::from_u32(cp) else {
            continue;
        };
        let cat = gc.get(ch);
        let icu_is_word = GeneralCategoryGroup::Letter.contains(cat)
            || GeneralCategoryGroup::Number.contains(cat);
        if ch.is_alphanumeric() && !icu_is_word {
            assert!(
                GeneralCategoryGroup::Mark.contains(cat)
                    || GeneralCategoryGroup::Symbol.contains(cat)
                    || cat == GeneralCategory::Unassigned,
                "unexpected drift at U+{cp:04X}: rust is_alphanumeric=true, icu GeneralCategory={cat:?}"
            );
            if GeneralCategoryGroup::Mark.contains(cat)
                || GeneralCategoryGroup::Symbol.contains(cat)
            {
                other_alphabetic_marks_and_symbols += 1;
            }
        }
        // Conversely, ICU4X must never mark a non-alphanumeric ASCII/BMP char as Letter|Number
        // except when ICU4X is on a newer Unicode table than rustc (Unassigned in rustc).
        if icu_is_word {
            assert!(
                ch.is_alphanumeric(),
                "unexpected ICU Letter|Number at U+{cp:04X} ({cat:?}) where rust is_alphanumeric=false"
            );
        }
    }
    // Sanity floor: hundreds of Other_Alphabetic marks & symbols exist in BMP
    // (Devanagari vowel signs, Arabic harakat, circled letters, etc.).
    assert!(
        other_alphabetic_marks_and_symbols > 100,
        "expected >100 BMP Other_Alphabetic marks/symbols, got {other_alphabetic_marks_and_symbols}"
    );
}

#[test]
fn email_plain_text_and_feed_markdown_exclude_other_alphabetic_marks_and_symbols() {
    // Devanagari vowel sign AA (U+093E, Mc), Arabic fathatan (U+064B, Mn),
    // Circled Latin Capital A (U+24B6, So), and non-BMP Deseret Letter (U+10400, Lu):
    // none matches JS `/[\p{L}\p{N}]/u` on a single UTF-16 code unit.
    for ch in ['\u{093E}', '\u{064B}', '\u{24B6}', '\u{10400}'] {
        let html = format!(r#"<p class="st-DetailCard-label">x{ch}</p><div>value</div>"#);
        assert_eq!(
            EmailPlainText::from_html(&html, None),
            format!("x{ch} value"),
            "EmailPlainText must not insert colon after U+{:04X}",
            u32::from(ch)
        );
        let value = format!("{ch}_{ch}");
        let md = FeedMarkdown::template(&["", ""], &[MarkdownArg::Text(&value)]);
        assert_eq!(
            md.as_str(),
            format!("{ch}\\_{ch}"),
            "FeedMarkdown must escape underscore beside U+{:04X}",
            u32::from(ch)
        );
    }

    // Genuine BMP Letter & Number (Latin, CJK, Roman numeral Nl U+2160, Arabic-Indic digit Nd):
    for ch in ['a', '7', 'é', '中', '\u{2160}', '\u{0661}'] {
        let html = format!(r#"<p class="st-DetailCard-label">x{ch}</p><div>value</div>"#);
        assert_eq!(
            EmailPlainText::from_html(&html, None),
            format!("x{ch}: value"),
            "EmailPlainText must insert colon after U+{:04X}",
            u32::from(ch)
        );
        let value = format!("{ch}_{ch}");
        let md = FeedMarkdown::template(&["", ""], &[MarkdownArg::Text(&value)]);
        assert_eq!(
            md.as_str(),
            format!("{ch}_{ch}"),
            "FeedMarkdown must keep intra-word underscore for U+{:04X}",
            u32::from(ch)
        );
    }
}

#[test]
fn slow_markdown_uses_full_code_points_for_word_and_punctuation_classes() {
    // Non-BMP letter (U+10400): SlowMarkdown's isWordCharacterAt reads surrogate pairs whole.
    let non_bmp_word = "\u{10400}_\u{10400}";
    assert_eq!(get_inline_character_count(non_bmp_word, false, false), 0);
    // Devanagari vowel sign U+093E is a Mark (Mc), not Letter/Number, so underscore counts.
    let mark_underscore = "\u{093E}_\u{093E}";
    assert_eq!(get_inline_character_count(mark_underscore, false, false), 1);
    // Escaped punctuation/symbols in marked: ASCII, BMP symbol, BMP punctuation, non-BMP emoji.
    for (sample, expected_masked) in [
        ("\\*", 1),
        ("\\€", 1),
        ("\\«", 1),
        ("\\😀", 1),
        ("\\\u{24B6}", 1), // Circled letter is Symbol_Other (So) -> escaped by marked
        ("\\a", 0),
        ("\\\u{093E}", 0), // Combining mark is neither Punctuation nor Symbol
    ] {
        let work = get_marked_line_work(sample, 0, sample.len(), false, false);
        assert_eq!(
            work.masked_items, expected_masked,
            "sample={sample:?} got {work:?}"
        );
    }
}
