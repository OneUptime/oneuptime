//! What a class of a pattern matches - `[a-z\d]`, `\w`, `\p{L}` - as sets of characters, which every
//! engine reads: `regex-automata` is handed the sets, `regexp_backtrack` and `regexp_linear` look
//! characters up in them. The `i` flag is worked into a set when it is made (`regexp_case`).
//!
//! A Unicode property is named as ECMA-262 lists it and Unicode writes it, long or short:
//! `Letter` or `L`, but not `letter`. V8 refuses any other name, and one that no character has
//! (`Script=Katakana_Or_Hiragana`). The properties of whole strings that the `v` flag adds
//! (`RGI_Emoji`) are refused as well: a class here reads one character.

use crate::js::regexp_case::CaseMatching;
use icu_properties::props::{GeneralCategory, GeneralCategoryGroup, Script};
use icu_properties::script::ScriptWithExtensions;
use icu_properties::{CodePointMapData, CodePointSetData, PropertyParser};
use parking_lot::Mutex;
use regex_syntax::hir::{ClassUnicode, ClassUnicodeRange};
use std::cmp::Ordering;
use std::collections::HashMap;
use std::iter::once;
use std::ops::RangeInclusive;
use std::sync::{Arc, OnceLock};

/// What `\d` matches, `\w`, and `\s`: JavaScript's white space and line terminators.
const DIGITS: &[(char, char)] = &[('0', '9')];
const WORD_CHARACTERS: &[(char, char)] = &[('0', '9'), ('A', 'Z'), ('_', '_'), ('a', 'z')];
const WHITE_SPACE: &[(char, char)] = &[
    ('\t', '\r'),
    (' ', ' '),
    ('\u{A0}', '\u{A0}'),
    ('\u{1680}', '\u{1680}'),
    ('\u{2000}', '\u{200A}'),
    ('\u{2028}', '\u{2029}'),
    ('\u{202F}', '\u{202F}'),
    ('\u{205F}', '\u{205F}'),
    ('\u{3000}', '\u{3000}'),
    ('\u{FEFF}', '\u{FEFF}'),
];
/// The other cases Unicode has of a word character outside ASCII: the long s and the Kelvin sign.
const OTHER_CASES_OF_WORD_CHARACTERS: [(char, char); 2] =
    [('\u{17F}', '\u{17F}'), ('\u{212A}', '\u{212A}')];

/// The characters on both sides of the surrogates, which are none.
const LAST_BEFORE_SURROGATES: char = '\u{D7FF}';
const FIRST_AFTER_SURROGATES: char = '\u{E000}';

/// One part of a class as it is written: a character, which a range can start or end with, or
/// what an escape stands for, the other cases among it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum ClassPart {
    Character(char),
    Escape(Arc<ClassUnicode>),
}

/// A class's parts while it is read.
#[derive(Debug, Default)]
pub(super) struct ClassParts {
    /// The characters and the ranges written in it.
    written: Vec<ClassUnicodeRange>,
    escapes: Vec<Arc<ClassUnicode>>,
}

impl ClassParts {
    pub(super) fn add_range(&mut self, start: char, end: char) {
        self.written.push(ClassUnicodeRange::new(start, end));
    }

    pub(super) fn add(&mut self, part: ClassPart) {
        match part {
            ClassPart::Character(c) => self.add_range(c, c),
            ClassPart::Escape(set) => {
                if !self.escapes.iter().any(|known| Arc::ptr_eq(known, &set)) {
                    self.escapes.push(set);
                }
            }
        }
    }
}

/// The characters a class matches.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct CharacterClass {
    /// `[^...]`: every character but these.
    negated: bool,
    characters: ClassUnicode,
    /// What its escapes stand for. A property holds thousands of characters, so that every class
    /// that names it shares the one set.
    escapes: Vec<Arc<ClassUnicode>>,
}

impl CharacterClass {
    /// The class of these parts, each character with its other cases.
    pub(super) fn new(negated: bool, parts: ClassParts, case: CaseMatching) -> Self {
        let mut characters = ClassUnicode::new(parts.written);
        add_other_cases(&mut characters, case);
        Self {
            negated,
            characters,
            escapes: parts.escapes,
        }
    }

    /// The class one escape stands for, outside brackets.
    pub(super) fn of_escape(set: Arc<ClassUnicode>) -> Self {
        Self {
            negated: false,
            characters: ClassUnicode::empty(),
            escapes: vec![set],
        }
    }

    fn sets(&self) -> impl Iterator<Item = &ClassUnicode> {
        once(&self.characters).chain(self.escapes.iter().map(Arc::as_ref))
    }

    pub(super) fn has(&self, c: char) -> bool {
        self.sets().any(|set| holds(set, c)) != self.negated
    }

    /// Whether it matches every character outside ASCII, or none of them. None when some only.
    pub(super) fn has_others_than_ascii(&self) -> Option<bool> {
        let holds_all = |set: &ClassUnicode| {
            let mut ranges = set.ranges().iter();
            ranges.any(|range| range.start() <= '\u{80}' && range.end() == char::MAX)
        };
        if self.sets().any(holds_all) {
            Some(!self.negated)
        } else {
            let holds_none = self.sets().all(ClassUnicode::is_ascii);
            holds_none.then_some(self.negated)
        }
    }

    /// Everything it matches, as one set.
    pub(super) fn to_set(&self) -> ClassUnicode {
        let mut set = ClassUnicode::new(self.sets().flat_map(|set| set.iter().copied()));
        if self.negated {
            set.negate();
        }
        set
    }
}

/// Whether `c` is one of these characters.
fn holds(set: &ClassUnicode, c: char) -> bool {
    set.ranges()
        .binary_search_by(|range| {
            if range.end() < c {
                Ordering::Less
            } else if range.start() > c {
                Ordering::Greater
            } else {
                Ordering::Equal
            }
        })
        .is_ok()
}

/// Adds the characters that match one of `set` in another case.
fn add_other_cases(set: &mut ClassUnicode, case: CaseMatching) {
    let others = set
        .iter()
        .flat_map(|range| case.others_of_range(range.start(), range.end()));
    let others: Vec<ClassUnicodeRange> = others.map(|c| ClassUnicodeRange::new(c, c)).collect();
    if !others.is_empty() {
        set.union(&ClassUnicode::new(others));
    }
}

/// What `\d`, `\w` or `\s` matches, or for a capital letter what it leaves out; none for any other
/// escape.
pub(super) fn class_escape(escape: char, case: CaseMatching) -> Option<Arc<ClassUnicode>> {
    /// What each of them matches, and what it does where case is folded as Unicode does.
    static SETS: OnceLock<HashMap<(char, bool), Arc<ClassUnicode>>> = OnceLock::new();
    let sets = SETS.get_or_init(|| {
        let mut sets = HashMap::new();
        for (escape, ranges, others) in [
            ('d', DIGITS, &[][..]),
            ('w', WORD_CHARACTERS, &OTHER_CASES_OF_WORD_CHARACTERS[..]),
            ('s', WHITE_SPACE, &[][..]),
        ] {
            for folds_as_unicode in [false, true] {
                let others = others.iter().filter(|_| folds_as_unicode);
                let ranges = ranges.iter().chain(others);
                let mut set = ClassUnicode::new(
                    ranges.map(|(low, high)| ClassUnicodeRange::new(*low, *high)),
                );
                sets.insert((escape, folds_as_unicode), Arc::new(set.clone()));
                set.negate();
                let capital = escape.to_ascii_uppercase();
                sets.insert((capital, folds_as_unicode), Arc::new(set));
            }
        }
        sets
    });
    let folds_as_unicode = case == CaseMatching::Unicode;
    sets.get(&(escape, folds_as_unicode)).cloned()
}

/// The flags that decide what a property matches: `i`, and `v` in place of `u`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) struct PropertyFlags {
    pub(super) ignore_case: bool,
    pub(super) unicode_sets: bool,
}

/// The property written in braces at the start of `source`, which a `\p` stands before, or a `\P`
/// when it is `negated`, and how many bytes long the braces are; none when it is no property.
pub(super) fn property_in_braces(
    source: &str,
    negated: bool,
    flags: PropertyFlags,
) -> Option<(Arc<ClassUnicode>, usize)> {
    let (name, _) = source.strip_prefix('{')?.split_once('}')?;
    Some((property(name, negated, flags)?, name.len() + 2))
}

type Properties = Mutex<HashMap<(String, bool, PropertyFlags), Arc<ClassUnicode>>>;

/// What `\p{name}` matches, or `\P{name}` when it is `negated`.
fn property(name: &str, negated: bool, flags: PropertyFlags) -> Option<Arc<ClassUnicode>> {
    // Every one that a pattern has asked for: there are as many as Unicode has names.
    static KNOWN: OnceLock<Properties> = OnceLock::new();
    let known = KNOWN.get_or_init(Properties::default);
    let asked = (name.to_owned(), negated, flags);
    if let Some(class) = known.lock().get(&asked) {
        return Some(Arc::clone(class));
    }
    let mut class = characters_with(name)?;
    // With `u`, what the property leaves out is matched in every case: `\P{Lu}` matches `A` as it
    // matches `a`. With `v` the property's own characters are left out in every case: neither.
    let case = CaseMatching::of(flags.ignore_case, true);
    if flags.unicode_sets {
        add_other_cases(&mut class, case);
    }
    if negated {
        class.negate();
    }
    if !flags.unicode_sets {
        add_other_cases(&mut class, case);
    }
    let class = Arc::new(class);
    known.lock().insert(asked, Arc::clone(&class));
    Some(class)
}

/// The characters that have the property `name`; none when there is no such property, or no
/// character has it.
fn characters_with(name: &str) -> Option<ClassUnicode> {
    let script = |name: &str| PropertyParser::<Script>::new().get_strict(name);
    let categories = CodePointMapData::<GeneralCategory>::new();
    let of_category = |name: &str| {
        let group = PropertyParser::<GeneralCategoryGroup>::new().get_strict(name)?;
        characters_of(categories.iter_ranges_for_group(group))
    };
    match name.split_once('=') {
        Some(("General_Category" | "gc", value)) => of_category(value),
        Some(("Script" | "sc", value)) => {
            let scripts = CodePointMapData::<Script>::new();
            characters_of(scripts.iter_ranges_for_value(script(value)?))
        }
        Some(("Script_Extensions" | "scx", value)) => {
            let scripts = ScriptWithExtensions::new();
            characters_of(scripts.get_script_extensions_ranges(script(value)?))
        }
        Some(_) => None,
        None => match name {
            "Any" => characters_of(once(0..=u32::from(char::MAX))),
            "ASCII" => characters_of(once(0..=0x7F)),
            "Assigned" => characters_of(
                categories.iter_ranges_for_value_complemented(GeneralCategory::Unassigned),
            ),
            _ => of_category(name).or_else(|| {
                // The one other name of a property that ICU4X does not know.
                let name = if name == "space" { "White_Space" } else { name };
                let binary = CodePointSetData::new_for_ecma262(name.as_bytes())?;
                characters_of(binary.iter_ranges())
            }),
        },
    }
}

/// The characters among these code points; none when there is no code point at all. A property
/// that only surrogates have is one, and matches no character.
fn characters_of(
    code_points: impl IntoIterator<Item = RangeInclusive<u32>>,
) -> Option<ClassUnicode> {
    let mut code_points = code_points.into_iter().peekable();
    code_points.peek()?;
    let characters = code_points.filter_map(|range| {
        // A range over the surrogates stays one: `ClassUnicode` counts U+E000 as the character
        // after U+D7FF, and negates a set that is split there wrongly.
        let start = char::from_u32(*range.start()).unwrap_or(FIRST_AFTER_SURROGATES);
        let end = char::from_u32(*range.end()).unwrap_or(LAST_BEFORE_SURROGATES);
        (start <= end).then(|| ClassUnicodeRange::new(start, end))
    });
    Some(ClassUnicode::new(characters))
}
