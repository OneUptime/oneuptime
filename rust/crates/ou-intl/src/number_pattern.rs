//! The patterns of numbers ("¤#,##0.00;(¤#,##0.00)", "0K"): what stands around the digits.

use crate::value::Part;

/// What is written before and after a number.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Affixes {
    pub(crate) before: Vec<Part>,
    pub(crate) after: Vec<Part>,
}

impl Affixes {
    /// The text around `{0}` in `pattern` as parts of one kind; none where it has no `{0}`.
    pub(crate) fn around(pattern: &str, kind: &'static str) -> Option<Affixes> {
        let (before, after) = pattern.split_once("{0}")?;
        let part = |text: &str| {
            if text.is_empty() {
                Vec::new()
            } else {
                vec![Part::new(kind, text)]
            }
        };
        Some(Affixes {
            before: part(before),
            after: part(after),
        })
    }

    /// How many letters it adds.
    pub(crate) fn letters(&self) -> usize {
        self.before
            .iter()
            .chain(&self.after)
            .map(|part| part.value.chars().count())
            .sum()
    }

    /// `parts` with these around them.
    pub(crate) fn put_around(&self, parts: Vec<Part>) -> Vec<Part> {
        self.before
            .iter()
            .cloned()
            .chain(parts)
            .chain(self.after.iter().cloned())
            .collect()
    }
}

/// The sign that is shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Sign {
    None,
    Minus,
    Plus,
}

/// What the signs of a pattern stand for in a language.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Signs {
    pub(crate) minus: String,
    pub(crate) plus: String,
    pub(crate) percent: String,
    pub(crate) approximately: String,
    pub(crate) currency: String,
}

/// A pattern of numbers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct NumberPattern {
    positive: (String, String),
    /// Its own form for negative numbers, where it has one.
    negative: Option<(String, String)>,
    /// How many digits the last group has, and the others.
    pub(crate) groups: Option<(i32, i32)>,
}

impl NumberPattern {
    pub(crate) fn new(pattern: &str) -> NumberPattern {
        let end = unquoted(pattern, ';').next().unwrap_or(pattern.len());
        let (positive, rest) = pattern.split_at(end);
        let (affixes, digits) = split_digits(positive);
        let whole = digits.split('.').next().unwrap_or_default();
        let mut groups = whole.rsplit(',').map(|group| group.len() as i32);
        let last = groups.next().unwrap_or_default();
        let groups = match (groups.next(), groups.next()) {
            (Some(other), Some(_)) => Some((last, other)),
            (Some(_), None) => Some((last, last)),
            (None, _) => None,
        };
        NumberPattern {
            positive: affixes,
            negative: rest.strip_prefix(';').map(|rest| split_digits(rest).0),
            groups,
        }
    }

    /// `patternInfoToStringBuilder` and `AffixUtils::unescape`: what stands around a number with
    /// this sign. Texts of the pattern become parts of the kind `kind`.
    pub(crate) fn affixes(
        &self,
        sign: Sign,
        is_approximate: bool,
        signs: &Signs,
        kind: &'static str,
    ) -> Affixes {
        let has = |affixes: &(String, String), sign: char| {
            unquoted(&affixes.0, sign).next().is_some()
                || unquoted(&affixes.1, sign).next().is_some()
        };
        let adds_plus = sign == Sign::Plus && !has(&self.positive, '+');
        let negative = self.negative.as_ref().filter(|negative| {
            sign == Sign::Minus || (has(negative, '-') && (adds_plus || is_approximate))
        });
        let mut shown = String::new();
        if is_approximate {
            shown.push('~');
        }
        if adds_plus {
            shown.push('+');
        } else if sign == Sign::Minus || !is_approximate {
            shown.push('-');
        }
        let (before, after) = negative.unwrap_or(&self.positive);
        let adds_sign = negative.is_none() && (sign == Sign::Minus || adds_plus || is_approximate);
        let before = if adds_sign {
            format!("-{before}")
        } else {
            before.clone()
        };
        Affixes {
            before: unescaped(&before, &shown, signs, kind),
            after: unescaped(after, &shown, signs, kind),
        }
    }
}

/// Where `wanted` stands in `pattern` outside of quotes.
fn unquoted(pattern: &str, wanted: char) -> impl Iterator<Item = usize> + '_ {
    let mut is_quoted = false;
    pattern.char_indices().filter_map(move |(at, letter)| {
        if letter == '\'' {
            is_quoted = !is_quoted;
        }
        (letter == wanted && !is_quoted).then_some(at)
    })
}

/// The affixes of a pattern, and its digits.
fn split_digits(pattern: &str) -> ((String, String), &str) {
    let places: Vec<usize> = ['#', '0', '@', ',', '.', '*', 'E']
        .into_iter()
        .flat_map(|letter| unquoted(pattern, letter))
        .collect();
    let first = places.iter().min().copied().unwrap_or(pattern.len());
    // Texts after the digits may hold points of their own: "0 mln".
    let digits = pattern.get(first..).map_or(0, |rest| {
        rest.bytes()
            .take_while(|byte| b"#0@,.".contains(byte))
            .count()
    });
    let part = |from: usize, to: usize| pattern.get(from..to).unwrap_or_default();
    let last = first + digits;
    (
        (
            part(0, first).to_string(),
            part(last, pattern.len()).to_string(),
        ),
        part(first, last),
    )
}

/// The parts an affix writes; `shown` replaces its minus.
fn unescaped(affix: &str, shown: &str, signs: &Signs, kind: &'static str) -> Vec<Part> {
    let mut parts: Vec<Part> = Vec::new();
    let mut is_quoted = false;
    let mut letters = affix.chars().peekable();
    let text = |parts: &mut Vec<Part>, letter: char| match parts.last_mut() {
        Some(last) if last.kind == kind => last.value.push(letter),
        _ => parts.push(Part::new(kind, letter)),
    };
    while let Some(letter) = letters.next() {
        if letter == '\'' {
            if letters.next_if_eq(&'\'').is_some() {
                text(&mut parts, '\'');
            } else {
                is_quoted = !is_quoted;
            }
            continue;
        }
        if is_quoted {
            text(&mut parts, letter);
            continue;
        }
        let one = letter.to_string();
        for sign in if letter == '-' { shown } else { &one }.chars() {
            match sign {
                '-' => parts.push(Part::new("minusSign", &signs.minus)),
                '+' => parts.push(Part::new("plusSign", &signs.plus)),
                '~' => parts.push(Part::new("approximatelySign", &signs.approximately)),
                '%' => parts.push(Part::new("percentSign", &signs.percent)),
                '\u{a4}' => parts.push(Part::new("currency", &signs.currency)),
                other => text(&mut parts, other),
            }
        }
    }
    parts
}

/// The parts with spaces at the edge of a sign or a name as texts of their own.
pub(crate) fn with_free_spaces(parts: Vec<Part>) -> Vec<Part> {
    let mut out = Vec::with_capacity(parts.len());
    for part in parts {
        if matches!(part.kind, "literal" | "group") {
            out.push(part);
            continue;
        }
        let start = part.value.trim_start_matches(is_space);
        let middle = start.trim_end_matches(is_space);
        let (before, after) = (part.value.len() - start.len(), start.len() - middle.len());
        if before > 0 {
            out.push(Part::literal(&part.value[..before]));
        }
        if !middle.is_empty() {
            out.push(Part::new(part.kind, middle));
        }
        if after > 0 {
            out.push(Part::literal(&start[middle.len()..]));
        }
    }
    crate::value::joined(out)
}

/// ICU's "default ignorables": spaces, and the marks of a text's direction.
fn is_space(letter: char) -> bool {
    letter.is_whitespace()
        || matches!(
            letter,
            '\u{200e}' | '\u{200f}' | '\u{61c}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'
        )
}
