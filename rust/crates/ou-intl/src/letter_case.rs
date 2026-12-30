//! `toLocaleUpperCase` and `toLocaleLowerCase`: Turkish, Azeri, Lithuanian and Greek have rules
//! of their own, all other languages none.

use icu_normalizer::{ComposingNormalizerBorrowed, DecomposingNormalizerBorrowed};
use icu_properties::props::CanonicalCombiningClass;
use icu_properties::CodePointMapData;

use crate::locale::requested;
use crate::value::{Error, Value};

/// The languages of a request that has rules of its own.
fn language(locales: &Value) -> Result<String, Error> {
    Ok(requested(locales)?
        .into_iter()
        .next()
        .map(|locale| locale.language)
        .unwrap_or_default())
}

/// `text.toLocaleUpperCase(locales)`
pub(crate) fn upper(text: &str, locales: &Value) -> Result<String, Error> {
    Ok(match language(locales)?.as_str() {
        "tr" | "az" => text.replace('i', "\u{130}").to_uppercase(),
        "lt" => lithuanian_upper(text),
        "el" => greek_upper(text),
        _ => text.to_uppercase(),
    })
}

/// `text.toLocaleLowerCase(locales)`
pub(crate) fn lower(text: &str, locales: &Value) -> Result<String, Error> {
    Ok(match language(locales)?.as_str() {
        "tr" | "az" => turkish_lower(text),
        "lt" => lithuanian_lower(text),
        _ => text.to_lowercase(),
    })
}

/// Turkish and Azeri lowercase following Unicode SpecialCasing `Before_Dot`:
/// `I` followed by U+0307 (with no intervening ccc=0 or ccc=230 marks) becomes `i` and drops
/// that dot above; otherwise `I` becomes dotless `\u{131}`, and `\u{130}` becomes `i`.
fn turkish_lower(text: &str) -> String {
    let ccc = CodePointMapData::<CanonicalCombiningClass>::new();
    let chars: Vec<char> = text.chars().collect();
    let mut skip_dot = vec![false; chars.len()];
    let mut out = String::with_capacity(text.len());
    for (idx, &letter) in chars.iter().enumerate() {
        if skip_dot[idx] {
            continue;
        }
        match letter {
            'I' => {
                let mut dot_pos = None;
                for (j, &next) in chars.iter().enumerate().skip(idx + 1) {
                    if next == '\u{307}' {
                        dot_pos = Some(j);
                        break;
                    }
                    let class = ccc.get(next);
                    if class == CanonicalCombiningClass::NotReordered
                        || class == CanonicalCombiningClass::Above
                    {
                        break;
                    }
                }
                if let Some(pos) = dot_pos {
                    skip_dot[pos] = true;
                    out.push('i');
                } else {
                    out.push('\u{131}');
                }
            }
            '\u{130}' => out.push('i'),
            other => out.extend(other.to_lowercase()),
        }
    }
    out
}

/// Leaves out the dot that Lithuanian writes over a small i with an accent
/// (Unicode SpecialCasing `After_Soft_Dotted`: intervening marks with ccc 0 or 230 end context).
fn lithuanian_upper(text: &str) -> String {
    let ccc = CodePointMapData::<CanonicalCombiningClass>::new();
    let mut kept = String::with_capacity(text.len());
    let mut is_after_dotted = false;
    for letter in text.chars() {
        if letter == '\u{307}' && is_after_dotted {
            continue;
        }
        let class = ccc.get(letter);
        if class == CanonicalCombiningClass::NotReordered || class == CanonicalCombiningClass::Above
        {
            is_after_dotted = is_dotted(letter);
        }
        kept.push(letter);
    }
    kept.to_uppercase()
}

/// Writes that dot, where an accent above follows the letter (Unicode SpecialCasing `More_Above`:
/// skips intervening combining marks whose ccc is neither 0 nor 230).
fn lithuanian_lower(text: &str) -> String {
    let ccc = CodePointMapData::<CanonicalCombiningClass>::new();
    let chars: Vec<char> = text.chars().collect();
    let mut dotted = String::with_capacity(text.len());
    for (idx, &letter) in chars.iter().enumerate() {
        let accent = match letter {
            '\u{cc}' => Some('\u{300}'),
            '\u{cd}' => Some('\u{301}'),
            '\u{128}' => Some('\u{303}'),
            _ => None,
        };
        if let Some(accent) = accent {
            dotted.extend(['i', '\u{307}', accent]);
            continue;
        }
        dotted.push(letter);
        if matches!(letter, 'I' | 'J' | '\u{12e}') {
            let mut has_above = false;
            for &next in chars.iter().skip(idx + 1) {
                let class = ccc.get(next);
                if class == CanonicalCombiningClass::Above {
                    has_above = true;
                    break;
                }
                if class == CanonicalCombiningClass::NotReordered {
                    break;
                }
            }
            if has_above {
                dotted.push('\u{307}');
            }
        }
    }
    dotted.to_lowercase()
}

/// Whether a letter has a dot that an accent takes the place of.
fn is_dotted(letter: char) -> bool {
    matches!(
        letter,
        'i' | 'j'
            | '\u{12f}'
            | '\u{249}'
            | '\u{268}'
            | '\u{29d}'
            | '\u{2b2}'
            | '\u{3f3}'
            | '\u{456}'
            | '\u{458}'
            | '\u{1e2d}'
            | '\u{1ecb}'
    )
}

fn is_accent(letter: char) -> bool {
    ('\u{300}'..='\u{36f}').contains(&letter)
}

/// Greek capitals have no accents: "\u{3ac}\u{3bd}\u{3bd}\u{3b1}" is "\u{391}\u{39d}\u{39d}\u{391}".
/// Two points stay, and are written where only the accent showed that two vowels are read apart.
fn greek_upper(text: &str) -> String {
    let decomposer = DecomposingNormalizerBorrowed::new_nfd();
    let composer = ComposingNormalizerBorrowed::new_nfc();
    let mut parts = Vec::with_capacity(text.len());
    for letter in text.chars() {
        if matches!(letter, '\u{370}'..='\u{3ff}' | '\u{1f00}'..='\u{1fff}') {
            let letter = letter.to_string();
            parts.extend(decomposer.normalize(&letter).chars());
        } else {
            parts.push(letter);
        }
    }
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    // Whether the vowel before had an accent and no points.
    let mut is_after_accent = false;
    let mut is_after_letter = false;
    while let Some(&letter) = parts.get(at) {
        at += 1;
        if !matches!(letter, '\u{370}'..='\u{3ff}') || !letter.is_alphabetic() {
            is_after_letter = letter.is_alphabetic() || (is_after_letter && is_ignorable(letter));
            is_after_accent = false;
            out.extend(letter.to_uppercase());
            continue;
        }
        let start = at;
        while parts.get(at).is_some_and(|mark| is_accent(*mark)) {
            at += 1;
        }
        let marks = parts.get(start..at).unwrap_or_default();
        let has_accent = marks.iter().any(|mark| {
            matches!(
                mark,
                '\u{300}' | '\u{301}' | '\u{303}' | '\u{342}' | '\u{311}'
            )
        });
        let is_vowel = matches!(
            letter.to_lowercase().next(),
            Some('\u{3b1}' | '\u{3b5}' | '\u{3b7}' | '\u{3b9}' | '\u{3bf}' | '\u{3c5}' | '\u{3c9}')
        );
        let is_iota_or_upsilon = matches!(letter, '\u{399}' | '\u{3b9}' | '\u{3a5}' | '\u{3c5}');
        let has_points = marks.contains(&'\u{308}') || (is_after_accent && is_iota_or_upsilon);
        let mut written: String = letter.to_uppercase().collect();
        if has_points {
            written.push('\u{308}');
        }
        // The word "\u{3ae}" ("or") keeps its accent.
        let stands_alone = !is_after_letter
            && !parts
                .iter()
                .skip(at)
                .find(|next| !is_ignorable(**next))
                .is_some_and(|next| next.is_alphabetic());
        if matches!(letter, '\u{397}' | '\u{3b7}') && has_accent && stands_alone {
            written.push('\u{301}');
        }
        for mark in marks {
            match mark {
                '\u{345}' => written.push('\u{399}'),
                '\u{300}' | '\u{301}' | '\u{303}' | '\u{304}' | '\u{306}' | '\u{308}'
                | '\u{311}' | '\u{313}' | '\u{314}' | '\u{342}' | '\u{343}' | '\u{344}' => {}
                other => written.push(*other),
            }
        }
        out.push_str(&composer.normalize(&written));
        is_after_accent = is_vowel && has_accent && !has_points;
        is_after_letter = true;
    }
    out
}

/// Marks between the letters of one word.
fn is_ignorable(letter: char) -> bool {
    is_accent(letter) || matches!(letter, '\'' | '\u{2019}' | '\u{ad}' | '.' | ':' | '\u{b7}')
}
