//! Date patterns ("EEEE, d. MMMM y"): their pieces, and the pattern ICU finds for the fields a
//! script asks for (icu4c/source/i18n/dtptngen.cpp).

use crate::data::{text_of, Bundles};

/// A piece of a pattern.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Token<'a> {
    /// A run of one letter: a field, and how it is written.
    Field(char, usize),
    /// Anything else, with its quotes.
    Literal(&'a str),
}

/// The pieces of `pattern`.
pub(crate) fn tokens(pattern: &str) -> Vec<Token<'_>> {
    let mut found = Vec::new();
    let mut rest = pattern;
    while let Some(first) = rest.chars().next() {
        let length = if first.is_ascii_alphabetic() {
            let run = rest.chars().take_while(|letter| *letter == first).count();
            found.push(Token::Field(first, run));
            run
        } else if first == '\'' {
            // Two quotes are one that is written; a quoted text ends at the next single one.
            let mut end = rest.len();
            let mut letters = rest.char_indices().skip(1).peekable();
            while let Some((at, letter)) = letters.next() {
                if letter == '\'' {
                    end = at + 1;
                    if letters.next_if(|(_, next)| *next == '\'').is_none() {
                        break;
                    }
                    end += 1;
                    if at == 1 {
                        break;
                    }
                }
            }
            found.push(Token::Literal(&rest[..end]));
            end
        } else {
            found.push(Token::Literal(&rest[..first.len_utf8()]));
            first.len_utf8()
        };
        rest = &rest[length..];
    }
    found
}

/// What a literal of a pattern writes.
pub(crate) fn unquoted(literal: &str) -> String {
    let Some(quoted) = literal.strip_prefix('\'') else {
        return literal.to_string();
    };
    match quoted.strip_suffix('\'') {
        Some("") | None if quoted.len() < 2 => "'".to_string(),
        Some(text) => text.replace("''", "'"),
        None => quoted.replace("''", "'"),
    }
}

const ERA: usize = 0;
const YEAR: usize = 1;
const QUARTER: usize = 2;
const MONTH: usize = 3;
const WEEK: usize = 4;
const WEEK_OF_MONTH: usize = 5;
const WEEKDAY: usize = 6;
const DAY_OF_YEAR: usize = 7;
const WEEKDAY_IN_MONTH: usize = 8;
const DAY: usize = 9;
const DAY_PERIOD: usize = 10;
const HOUR: usize = 11;
const MINUTE: usize = 12;
const SECOND: usize = 13;
const FRACTION: usize = 14;
const ZONE: usize = 15;
const FIELDS: usize = 16;

/// The names `appendItems` and `fields` have for them.
const APPEND_ITEMS: [&str; FIELDS] = [
    "Era",
    "Year",
    "",
    "Month",
    "",
    "",
    "Day-Of-Week",
    "",
    "",
    "Day",
    "",
    "Hour",
    "Minute",
    "Second",
    "",
    "Timezone",
];
const FIELD_NAMES: [&str; FIELDS] = [
    "era",
    "year",
    "quarter",
    "month",
    "week",
    "",
    "weekday",
    "",
    "",
    "day",
    "dayperiod",
    "hour",
    "minute",
    "second",
    "",
    "zone",
];

const NUMERIC: i32 = 256;
const NARROW: i32 = -257;
const SHORTER: i32 = -258;
const SHORT: i32 = -259;
const LONG: i32 = -260;
const DELTA: i32 = 16;

const EXTRA_FIELD: i32 = 0x10000;
const MISSING_FIELD: i32 = 0x1000;

/// A way to write a field: from how many letters on, and how far it is from the others.
struct Row {
    letter: char,
    field: usize,
    kind: i32,
    shortest: usize,
}

const fn row(letter: char, field: usize, kind: i32, shortest: usize) -> Row {
    Row {
        letter,
        field,
        kind,
        shortest,
    }
}

/// `dtTypes`
const ROWS: &[Row] = &[
    row('G', ERA, SHORT, 1),
    row('G', ERA, LONG, 4),
    row('G', ERA, NARROW, 5),
    row('y', YEAR, NUMERIC, 1),
    row('Y', YEAR, NUMERIC + DELTA, 1),
    row('u', YEAR, NUMERIC + 2 * DELTA, 1),
    row('r', YEAR, NUMERIC + 3 * DELTA, 1),
    row('U', YEAR, SHORT, 1),
    row('U', YEAR, LONG, 4),
    row('U', YEAR, NARROW, 5),
    row('Q', QUARTER, NUMERIC, 1),
    row('Q', QUARTER, SHORT, 3),
    row('Q', QUARTER, LONG, 4),
    row('Q', QUARTER, NARROW, 5),
    row('q', QUARTER, NUMERIC + DELTA, 1),
    row('q', QUARTER, SHORT - DELTA, 3),
    row('q', QUARTER, LONG - DELTA, 4),
    row('q', QUARTER, NARROW - DELTA, 5),
    row('M', MONTH, NUMERIC, 1),
    row('M', MONTH, SHORT, 3),
    row('M', MONTH, LONG, 4),
    row('M', MONTH, NARROW, 5),
    row('L', MONTH, NUMERIC + DELTA, 1),
    row('L', MONTH, SHORT - DELTA, 3),
    row('L', MONTH, LONG - DELTA, 4),
    row('L', MONTH, NARROW - DELTA, 5),
    row('l', MONTH, NUMERIC + DELTA, 1),
    row('w', WEEK, NUMERIC, 1),
    row('W', WEEK_OF_MONTH, NUMERIC, 1),
    row('E', WEEKDAY, SHORT, 1),
    row('E', WEEKDAY, LONG, 4),
    row('E', WEEKDAY, NARROW, 5),
    row('E', WEEKDAY, SHORTER, 6),
    row('c', WEEKDAY, NUMERIC + 2 * DELTA, 1),
    row('c', WEEKDAY, SHORT - 2 * DELTA, 3),
    row('c', WEEKDAY, LONG - 2 * DELTA, 4),
    row('c', WEEKDAY, NARROW - 2 * DELTA, 5),
    row('c', WEEKDAY, SHORTER - 2 * DELTA, 6),
    row('e', WEEKDAY, NUMERIC + DELTA, 1),
    row('e', WEEKDAY, SHORT - DELTA, 3),
    row('e', WEEKDAY, LONG - DELTA, 4),
    row('e', WEEKDAY, NARROW - DELTA, 5),
    row('e', WEEKDAY, SHORTER - DELTA, 6),
    row('d', DAY, NUMERIC, 1),
    row('g', DAY, NUMERIC + DELTA, 1),
    row('D', DAY_OF_YEAR, NUMERIC, 1),
    row('F', WEEKDAY_IN_MONTH, NUMERIC, 1),
    row('a', DAY_PERIOD, SHORT, 1),
    row('a', DAY_PERIOD, LONG, 4),
    row('a', DAY_PERIOD, NARROW, 5),
    row('b', DAY_PERIOD, SHORT - DELTA, 1),
    row('b', DAY_PERIOD, LONG - DELTA, 4),
    row('b', DAY_PERIOD, NARROW - DELTA, 5),
    row('B', DAY_PERIOD, SHORT - 3 * DELTA, 1),
    row('B', DAY_PERIOD, LONG - 3 * DELTA, 4),
    row('B', DAY_PERIOD, NARROW - 3 * DELTA, 5),
    row('H', HOUR, NUMERIC + 10 * DELTA, 1),
    row('k', HOUR, NUMERIC + 11 * DELTA, 1),
    row('h', HOUR, NUMERIC, 1),
    row('K', HOUR, NUMERIC + DELTA, 1),
    row('m', MINUTE, NUMERIC, 1),
    row('s', SECOND, NUMERIC, 1),
    row('A', SECOND, NUMERIC + DELTA, 1),
    row('S', FRACTION, NUMERIC, 1),
    row('v', ZONE, SHORT - 2 * DELTA, 1),
    row('v', ZONE, LONG - 2 * DELTA, 4),
    row('z', ZONE, SHORT, 1),
    row('z', ZONE, LONG, 4),
    row('Z', ZONE, NARROW - DELTA, 1),
    row('Z', ZONE, LONG - DELTA, 4),
    row('Z', ZONE, SHORT - DELTA, 5),
    row('O', ZONE, SHORT - DELTA, 1),
    row('O', ZONE, LONG - DELTA, 4),
];

fn row_of(letter: char, length: usize) -> Option<&'static Row> {
    ROWS.iter()
        .rfind(|row| row.letter == letter && row.shortest <= length)
}

/// A letter and how often it stands; none where the field is left out.
type Run = Option<(char, usize)>;

/// The fields a pattern has, or is asked for.
#[derive(Debug, Clone, Default, PartialEq)]
struct Skeleton {
    kinds: [i32; FIELDS],
    /// Each field as it stands.
    original: [Run; FIELDS],
    /// Each field in the shortest form of its kind.
    base: [Run; FIELDS],
}

impl Skeleton {
    fn of(pattern: &str) -> Skeleton {
        let mut skeleton = Skeleton::default();
        for token in tokens(pattern) {
            if let Token::Field(letter, length) = token {
                skeleton.set(letter, length);
            }
        }
        // A fraction of a second needs the second.
        if skeleton.has(MINUTE) && skeleton.has(FRACTION) && !skeleton.has(SECOND) {
            skeleton.set('s', 1);
        }
        match skeleton.original[HOUR] {
            Some(('h' | 'K', _)) if !skeleton.has(DAY_PERIOD) => skeleton.set('a', 1),
            Some(('H' | 'k', _)) => {
                skeleton.kinds[DAY_PERIOD] = 0;
                skeleton.original[DAY_PERIOD] = None;
                skeleton.base[DAY_PERIOD] = None;
            }
            _ => {}
        }
        skeleton
    }

    fn set(&mut self, letter: char, length: usize) {
        let Some(row) = row_of(letter, length) else {
            return;
        };
        self.original[row.field] = Some((letter, length));
        self.base[row.field] = Some((row.letter, row.shortest));
        self.kinds[row.field] = if row.kind > 0 {
            row.kind + length as i32
        } else {
            row.kind
        };
    }

    fn has(&self, field: usize) -> bool {
        self.original[field].is_some()
    }

    fn length(&self, field: usize) -> usize {
        self.original[field].map_or(0, |(_, length)| length)
    }

    /// The fields it has, as bits.
    fn fields(&self) -> u32 {
        (0..FIELDS)
            .filter(|field| self.kinds[*field] != 0)
            .fold(0, |fields, field| fields | 1 << field)
    }

    /// The list ICU keeps its pattern in: those of its first field's letter, capitals first.
    fn drawer(&self) -> u8 {
        self.base
            .iter()
            .flatten()
            .next()
            .map_or(0, |(letter, _)| match letter {
                'A'..='Z' => *letter as u8 - b'A',
                _ => (*letter as u8).wrapping_sub(b'a').wrapping_add(26),
            })
    }
}

/// How far a pattern is from what is asked for.
#[derive(Debug, Clone, Copy)]
struct Distance {
    distance: i32,
    missing: u32,
    extra: u32,
}

impl Distance {
    /// Between the fields of `asked` that `mask` names and those of `other`.
    fn between(asked: &Skeleton, mask: u32, other: &Skeleton) -> Distance {
        let mut found = Distance {
            distance: 0,
            missing: 0,
            extra: 0,
        };
        for field in 0..FIELDS {
            let mine = if mask & (1 << field) == 0 {
                0
            } else {
                asked.kinds[field]
            };
            let its = other.kinds[field];
            if mine == its {
                continue;
            }
            if mine == 0 {
                found.distance += EXTRA_FIELD;
                found.extra |= 1 << field;
            } else if its == 0 {
                found.distance += MISSING_FIELD;
                found.missing |= 1 << field;
            } else {
                found.distance += (mine - its).abs();
            }
        }
        found
    }
}

/// A pattern a language has.
#[derive(Debug, Clone)]
struct Entry {
    skeleton: Skeleton,
    pattern: String,
    /// Whether the language says itself which fields it is for.
    is_named: bool,
}

/// How long the date is that a time is joined to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Length {
    Full,
    Long,
    Medium,
    Short,
}

impl Length {
    pub(crate) const ALL: [&'static str; 4] = ["full", "long", "medium", "short"];

    pub(crate) fn of(style: &str) -> Length {
        match style {
            "full" => Length::Full,
            "long" => Length::Long,
            "medium" => Length::Medium,
            _ => Length::Short,
        }
    }
}

/// The fields of `pattern` as a skeleton ("yMMMd").
pub(crate) fn skeleton_text(pattern: &str) -> String {
    let skeleton = Skeleton::of(pattern);
    let has_period = tokens(pattern)
        .iter()
        .any(|token| matches!(token, Token::Field('a' | 'b' | 'B', _)));
    skeleton
        .original
        .iter()
        .enumerate()
        .filter(|(field, _)| *field != DAY_PERIOD || has_period)
        .filter_map(|(_, run)| *run)
        .map(|(letter, length)| letter.to_string().repeat(length))
        .collect()
}

/// The patterns of a language and a calendar.
#[derive(Debug, Clone)]
pub(crate) struct Patterns {
    /// Those of times (full to short), then those of dates.
    styles: Vec<String>,
    /// How a date and a time are joined, by the date's length.
    joined: Vec<String>,
    entries: Vec<Entry>,
    /// How a field is added that no pattern has.
    appended: Vec<String>,
    /// The letter of the hour the language's region prefers.
    hour: char,
    /// Whether hours stay as long as the language writes them.
    keeps_hours: bool,
    /// The sign before a fraction.
    decimal: String,
}

impl Patterns {
    /// The patterns in `dates` of the calendar `calendar`. `fields` has the names of a date's
    /// fields.
    pub(crate) fn new(
        dates: &Bundles,
        fields: &Bundles,
        calendar: &str,
        hour: char,
        decimal: &str,
    ) -> Patterns {
        let styles = dates.texts(&format!("{calendar}/DateTimePatterns"));
        let joined = [calendar, "gregorian"]
            .iter()
            .map(|calendar| dates.texts(&format!("{calendar}/DateTimePatterns%atTime")))
            .find(|joined| joined.len() == 4)
            .unwrap_or_else(|| styles.iter().skip(9).take(4).cloned().collect());
        let mut patterns = Patterns {
            entries: Vec::new(),
            appended: Vec::new(),
            joined,
            hour,
            keeps_hours: false,
            decimal: decimal.to_string(),
            styles,
        };
        for letter in "GyQMwWEDFdaHmsSv".chars() {
            patterns.add(&letter.to_string(), None);
        }
        for style in patterns.styles.iter().take(8).cloned().collect::<Vec<_>>() {
            patterns.add(&style, None);
        }
        let mut known = Vec::new();
        for table in dates.tables(&format!("{calendar}/availableFormats")) {
            for (fields, pattern) in table {
                if !known.contains(&fields) {
                    known.push(fields);
                    patterns.add(&text_of(pattern), Some(fields));
                }
            }
        }
        patterns
            .entries
            .sort_by_key(|entry| entry.skeleton.drawer());
        for field in 0..FIELDS {
            let pattern = dates
                .text(&format!("{calendar}/appendItems/{}", APPEND_ITEMS[field]))
                .unwrap_or("{0} \u{251c}{2}: {1}\u{2524}");
            let name = match FIELD_NAMES[field] {
                "" => format!("F{field}"),
                name => fields
                    .text(&format!("{name}/dn"))
                    .unwrap_or_default()
                    .to_string(),
            };
            patterns
                .appended
                .push(pattern.replace("{2}", &format!("'{name}'")));
        }
        patterns
    }

    /// The same for the range of two dates: with this letter for hours, as long as the language
    /// writes them.
    pub(crate) fn for_ranges(&self, hour: Option<char>) -> Patterns {
        Patterns {
            hour: hour.unwrap_or(self.hour),
            keeps_hours: true,
            ..self.clone()
        }
    }

    /// `addPatternWithSkeleton`: an entry that names its fields replaces one that does not; else
    /// the first one stays.
    fn add(&mut self, pattern: &str, named: Option<&str>) {
        let skeleton = Skeleton::of(named.unwrap_or(pattern));
        let is_known = self.entries.iter().any(|entry| {
            if named.is_some() {
                entry.is_named && entry.skeleton.original == skeleton.original
            } else {
                entry.skeleton.base == skeleton.base
            }
        });
        if is_known {
            return;
        }
        let same = self.entries.iter_mut().find(|entry| {
            entry.skeleton.base == skeleton.base && entry.skeleton.kinds == skeleton.kinds
        });
        match same {
            Some(entry) => {
                entry.pattern = pattern.to_string();
                entry.is_named = named.is_some();
            }
            None => self.entries.push(Entry {
                skeleton,
                pattern: pattern.to_string(),
                is_named: named.is_some(),
            }),
        }
    }

    /// The pattern of a time of this length.
    pub(crate) fn time_style(&self, length: Length) -> &str {
        self.styles.get(length as usize).map_or("", String::as_str)
    }

    /// The pattern of a date of this length.
    pub(crate) fn date_style(&self, length: Length) -> &str {
        self.styles
            .get(4 + length as usize)
            .map_or("", String::as_str)
    }

    /// The pattern of a date of this length and a time.
    pub(crate) fn join(&self, date: &str, time: &str, length: Length) -> String {
        self.joined
            .get(length as usize)
            .map_or("{1} {0}", String::as_str)
            .replace("{0}", time)
            .replace("{1}", date)
    }

    /// The pattern for `fields` ("yMMMd"). `getBestPattern`, with the hour as long as asked for.
    pub(crate) fn best(&self, fields: &str) -> String {
        let asked = Skeleton::of(fields);
        let (entry, distance) = self.nearest(&asked, u32::MAX);
        if distance.missing == 0 && distance.extra == 0 {
            return self.adjusted(entry, &asked, false);
        }
        let date_fields: u32 = (1 << DAY_PERIOD) - 1;
        let date = self.assembled(&asked, asked.fields() & date_fields);
        let time = self.assembled(&asked, asked.fields() & !date_fields);
        if date.is_empty() {
            return time;
        }
        if time.is_empty() {
            return date;
        }
        let length = match asked.base[MONTH] {
            Some((_, 4)) if asked.has(WEEKDAY) => Length::Full,
            Some((_, 4)) => Length::Long,
            Some((_, 3)) => Length::Medium,
            _ => Length::Short,
        };
        self.join(&date, &time, length)
    }

    /// `getBestRaw`: the nearest pattern to the fields of `asked` that `mask` names.
    fn nearest(&self, asked: &Skeleton, mask: u32) -> (Option<&Entry>, Distance) {
        let mut best = Distance {
            distance: i32::MAX,
            missing: 0,
            extra: 0,
        };
        let mut found = None;
        let mut best_missing = i64::MIN;
        for entry in &self.entries {
            let distance = Distance::between(asked, mask, &entry.skeleton);
            let is_nearer = distance.distance < best.distance
                || (distance.distance == best.distance
                    && best_missing < i64::from(distance.missing));
            if is_nearer {
                best = distance;
                best_missing = i64::from(distance.missing);
                // The first entry of these fields is the one that is written.
                found = self
                    .entries
                    .iter()
                    .find(|other| other.skeleton.original == entry.skeleton.original);
                if distance.distance == 0 {
                    break;
                }
            }
        }
        (found, best)
    }

    /// `getBestAppending`: a pattern for some of the fields, with those added that it lacks.
    fn assembled(&self, asked: &Skeleton, mask: u32) -> String {
        if mask == 0 {
            return String::new();
        }
        let (entry, mut distance) = self.nearest(asked, mask);
        let mut pattern = self.adjusted(entry, asked, false);
        let named = entry
            .filter(|entry| entry.is_named)
            .map(|entry| &entry.skeleton);
        let mut last_missing = 0;
        let seconds = 1 << SECOND | 1 << FRACTION;
        while distance.missing != 0 && last_missing != distance.missing {
            if distance.missing & seconds == 1 << FRACTION && mask & seconds == seconds {
                pattern = self.adjust(&pattern, named, asked, true);
                distance.missing &= !(1 << FRACTION);
                continue;
            }
            let before = distance.missing;
            let (entry, next) = self.nearest(asked, before);
            let part = self.adjusted(entry, asked, false);
            distance = next;
            let found = before & !distance.missing;
            let top = if found == 0 {
                0
            } else {
                (31 - found.leading_zeros() as usize).min(ZONE)
            };
            pattern = self.appended[top]
                .replace("{0}", &pattern)
                .replace("{1}", &part);
            last_missing = distance.missing;
        }
        pattern
    }

    fn adjusted(&self, entry: Option<&Entry>, asked: &Skeleton, with_fraction: bool) -> String {
        entry.map_or(String::new(), |entry| {
            let named = entry.is_named.then_some(&entry.skeleton);
            self.adjust(&entry.pattern, named, asked, with_fraction)
        })
    }

    /// `adjustFieldTypes`: the pattern with its fields as long as asked for.
    fn adjust(
        &self,
        pattern: &str,
        named: Option<&Skeleton>,
        asked: &Skeleton,
        with_fraction: bool,
    ) -> String {
        let mut out = String::with_capacity(pattern.len() + 8);
        for token in tokens(pattern) {
            let (letter, length) = match token {
                Token::Literal(literal) => {
                    out.push_str(literal);
                    continue;
                }
                Token::Field(letter, length) => (letter, length),
            };
            let mut write = |letter: char, length: usize| {
                out.extend(std::iter::repeat_n(letter, length));
            };
            let row = row_of(letter, length);
            let Some((row, (wanted, asked_length))) =
                row.and_then(|row| Some((row, asked.original[row.field]?)))
            else {
                write(letter, length);
                continue;
            };
            if with_fraction && row.field == SECOND {
                write(letter, length);
                out.push_str(&self.decimal);
                out.extend(std::iter::repeat_n('S', asked.length(FRACTION)));
                continue;
            }
            let asked_length = if wanted == 'E' {
                asked_length.max(3)
            } else {
                asked_length
            };
            let mut adjusted = asked_length;
            if matches!(row.field, MINUTE | SECOND) || (row.field == HOUR && self.keeps_hours) {
                adjusted = length;
            } else if let Some(named) = named.filter(|_| !matches!(wanted, 'c' | 'e')) {
                let is_numeric = row.kind > 0;
                if named.length(row.field) == asked_length
                    || is_numeric != (asked.kinds[row.field] > 0)
                {
                    adjusted = length;
                }
            }
            let keeps_letter =
                matches!(row.field, HOUR | MONTH | WEEKDAY) || (row.field == YEAR && wanted != 'Y');
            let mut chosen = if keeps_letter { letter } else { wanted };
            if chosen == 'E' && adjusted < 3 {
                chosen = 'e';
            }
            if row.field == HOUR {
                chosen = match (wanted, self.hour) {
                    (wanted, hour) if wanted == hour => hour,
                    ('h', 'K') => 'K',
                    ('H', 'k') => 'k',
                    ('k', 'H') => 'H',
                    ('K', 'h') => 'h',
                    _ => chosen,
                };
            }
            write(chosen, adjusted);
        }
        out
    }
}
