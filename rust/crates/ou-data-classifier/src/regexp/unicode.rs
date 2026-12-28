//! The Unicode classes the detectors are written with: `\p{L}`, `\p{M}`, `\p{N}`, `\p{Nd}` and
//! the Latin script.

use super::character_set::CharacterSet;
use icu_properties::props::{GeneralCategory, GeneralCategoryGroup, Script};
use icu_properties::CodePointMapData;

/// The characters of a property as a pattern names it - `L`, `sc=Latin` - or none for one that
/// no detector is written with.
pub fn property_set(name: &str) -> Option<CharacterSet> {
    let categories = CodePointMapData::<GeneralCategory>::new();
    let group = match name {
        "L" => GeneralCategoryGroup::Letter,
        "M" => GeneralCategoryGroup::Mark,
        "N" => GeneralCategoryGroup::Number,
        "Nd" => GeneralCategoryGroup::DecimalNumber,
        "sc=Latin" | "Script=Latin" => {
            let latin = CodePointMapData::<Script>::new()
                .iter_ranges_for_value(Script::Latin)
                .map(|range| (*range.start(), *range.end()));
            return Some(CharacterSet::from_ranges(latin));
        }
        _ => return None,
    };
    let members = categories
        .iter_ranges_for_group(group)
        .map(|range| (*range.start(), *range.end()));
    Some(CharacterSet::from_ranges(members))
}

/// The group of general categories a code point belongs to one of.
fn is_in(group: GeneralCategoryGroup, code_point: u32) -> bool {
    group.contains(CodePointMapData::<GeneralCategory>::new().get32(code_point))
}

/// `/^\p{L}$/u`: a letter of any script.
pub fn is_letter(code_point: u32) -> bool {
    match code_point {
        0..=0x7f => matches!(code_point, 0x41..=0x5a | 0x61..=0x7a),
        _ => is_in(GeneralCategoryGroup::Letter, code_point),
    }
}

/// `/^\p{M}$/u`: a mark on a letter.
pub fn is_mark(code_point: u32) -> bool {
    code_point > 0x7f && is_in(GeneralCategoryGroup::Mark, code_point)
}

/// `/^\p{N}$/u`: a number of any script.
pub fn is_number(code_point: u32) -> bool {
    match code_point {
        0..=0x7f => matches!(code_point, 0x30..=0x39),
        _ => is_in(GeneralCategoryGroup::Number, code_point),
    }
}

/// `/^\p{Script=Latin}$/u`: a character of the Latin script.
pub fn is_latin(code_point: u32) -> bool {
    match code_point {
        0..=0x7f => is_letter(code_point),
        _ => CodePointMapData::<Script>::new().get32(code_point) == Script::Latin,
    }
}

/// `/^[\p{Script=Han}\p{Script=Hiragana}\p{Script=Katakana}ー々]$/u`: a character of the scripts
/// Japanese is written in, or katakana's prolonged sound mark.
pub fn is_of_japanese_script(code_point: u32) -> bool {
    code_point == 0x30fc
        || (code_point > 0x7f
            && matches!(
                CodePointMapData::<Script>::new().get32(code_point),
                Script::Han | Script::Hiragana | Script::Katakana
            ))
}

/// `/^\p{Nd}$/u`: a decimal digit of any script.
pub fn is_decimal_digit(code_point: u32) -> bool {
    match code_point {
        0..=0x7f => matches!(code_point, 0x30..=0x39),
        _ => is_in(GeneralCategoryGroup::DecimalNumber, code_point),
    }
}

/// `/^[\p{L}\p{N}]$/u`: a letter or a number of any script.
pub fn is_letter_or_number(code_point: u32) -> bool {
    match code_point {
        0..=0x7f => matches!(code_point, 0x30..=0x39 | 0x41..=0x5a | 0x61..=0x7a),
        _ => {
            is_in(GeneralCategoryGroup::Letter, code_point)
                || is_in(GeneralCategoryGroup::Number, code_point)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_property_holds_its_characters() {
        let has = |name: &str, character: char| {
            property_set(name).is_some_and(|set| set.has(u32::from(character)))
        };
        assert!(has("L", 'é') && has("L", '张') && !has("L", '1') && !has("L", '\u{301}'));
        assert!(has("M", '\u{301}') && !has("M", 'e'));
        assert!(has("Nd", '٣') && !has("Nd", '½') && has("N", '½'));
        assert!(has("sc=Latin", 'é') && !has("sc=Latin", 'п') && !has("sc=Latin", '1'));
        assert_eq!(property_set("Script=Latin"), property_set("sc=Latin"));
        assert_eq!(property_set("Emoji"), None);
    }

    #[test]
    fn a_character_is_told_by_its_category() {
        assert!(is_letter(u32::from('я')) && is_letter(0x41) && !is_letter(0x30));
        assert!(is_decimal_digit(u32::from('４')) && !is_decimal_digit(u32::from('四')));
        assert!(is_letter_or_number(u32::from('²')) && !is_letter_or_number(u32::from('-')));
        assert!(is_number(u32::from('½')) && is_mark(0x301) && !is_mark(0x61));
        assert!(is_latin(u32::from('é')) && is_latin(0x41) && !is_latin(u32::from('п')));
        for japanese in ['注', 'の', 'カ', 'ー', '々', '𠮷'] {
            assert!(is_of_japanese_script(u32::from(japanese)), "{japanese}");
        }
        assert!(!is_of_japanese_script(u32::from('한')) && !is_of_japanese_script(0x41));
        // Half a character is neither.
        assert!(!is_letter_or_number(0xd83d) && !is_letter(0xdc00));
    }
}
