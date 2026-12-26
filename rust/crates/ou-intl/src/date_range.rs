//! `formatRange`: two dates in one text, with what they share written once
//! (icu4c/source/i18n/dtitvfmt.cpp and dtitvinf.cpp).

use std::collections::BTreeMap;

use crate::data::{text_of, Bundles, Topic};
use crate::date_time::{DateTimeFormat, HourCycle, Moment};
use crate::pattern::{skeleton_text, tokens, Patterns, Token};
use crate::value::{Error, Part, Source};

/// The parts of a time, the largest first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Unit {
    Era,
    Year,
    Month,
    Day,
    Half,
    Hour,
    Minute,
    Second,
    Millisecond,
}

impl Unit {
    /// The unit a letter of a pattern writes.
    fn of_letter(letter: char) -> Option<Unit> {
        Some(match letter {
            'G' | 'O' | 'V' | 'X' | 'Z' | 'v' | 'x' | 'z' => Unit::Era,
            'U' | 'Y' | 'r' | 'u' | 'y' => Unit::Year,
            'D' | 'L' | 'M' | 'Q' | 'q' | 'w' => Unit::Month,
            'E' | 'F' | 'W' | 'c' | 'd' | 'e' => Unit::Day,
            'A' | 'a' => Unit::Half,
            'H' | 'K' | 'h' | 'k' => Unit::Hour,
            'm' => Unit::Minute,
            's' => Unit::Second,
            'S' => Unit::Millisecond,
            _ => return None,
        })
    }

    /// The letter that names it in the patterns of ranges.
    fn letter(self) -> char {
        ['G', 'y', 'M', 'd', 'a', 'h', 'm', 's', 'S'][self as usize]
    }

    /// Whether `pattern` shows nothing as small as this.
    fn is_ignored_by(self, pattern: &str) -> bool {
        !tokens(pattern).into_iter().any(|token| {
            matches!(token, Token::Field(letter, _)
                if Unit::of_letter(letter).is_some_and(|unit| self <= unit))
        })
    }

    /// The largest one the two times differ in.
    fn of_difference(first: &Moment, second: &Moment, is_chinese: bool) -> Option<Unit> {
        let units = |moment: &Moment| {
            let day = &moment.day;
            let era = if is_chinese {
                (day.year - 4).div_euclid(60)
            } else {
                day.era as i64
            };
            [
                era,
                day.year,
                day.month as i64,
                i64::from(day.day),
                moment.hour / 12,
                moment.hour,
                moment.minute,
                moment.second,
                moment.millisecond,
            ]
        };
        const UNITS: [Unit; 9] = [
            Unit::Era,
            Unit::Year,
            Unit::Month,
            Unit::Day,
            Unit::Half,
            Unit::Hour,
            Unit::Minute,
            Unit::Second,
            Unit::Millisecond,
        ];
        units(first)
            .into_iter()
            .zip(units(second))
            .zip(UNITS)
            .find(|((first, second), _)| first != second)
            .map(|(_, unit)| unit)
    }
}

/// How far the fields of a pattern are from those asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Difference {
    None,
    Widths,
    /// Only letters that stand for one another, such as `z` and `v`.
    Letters,
    Fields,
}

/// How a range is written whose dates differ in a certain unit.
#[derive(Debug, Clone)]
enum RangePattern {
    /// This pattern twice, with a dash between.
    Twice(String),
    /// One part by the first date, the other by the second.
    Split {
        first: String,
        second: String,
        is_later_first: bool,
    },
}

/// The fields of a date and those of a time, as asked for and in the form the patterns of ranges
/// are kept by.
#[derive(Debug, Default)]
struct Halves {
    date: String,
    date_key: String,
    time: String,
    time_key: String,
}

impl Halves {
    /// `getDateTimeSkeleton`
    fn of(skeleton: &str) -> Halves {
        let mut halves = Halves::default();
        let mut hour = None;
        for letter in skeleton.chars() {
            match letter {
                'E' | 'd' | 'M' | 'y' => halves.date.push(letter),
                'G' | 'Y' | 'u' | 'Q' | 'q' | 'L' | 'l' | 'W' | 'w' | 'D' | 'F' | 'g' | 'e'
                | 'c' | 'U' | 'r' => {
                    halves.date.push(letter);
                    halves.date_key.push(letter);
                }
                'a' | 'm' | 'z' | 'v' => halves.time.push(letter),
                'h' | 'H' | 'k' | 'K' => {
                    halves.time.push(letter);
                    hour = hour.or(Some(letter));
                }
                'V' | 'Z' | 's' | 'S' | 'A' | 'b' | 'B' => {
                    halves.time.push(letter);
                    halves.time_key.push(letter);
                }
                _ => {}
            }
        }
        let count = |wanted: char| skeleton.matches(wanted).count();
        let text = |count: usize| {
            if count < 3 {
                count.min(1)
            } else {
                count.min(5)
            }
        };
        let weekday = |count: usize| {
            if count <= 3 {
                count.min(1)
            } else {
                count.min(5)
            }
        };
        halves.date_key.push_str(&"y".repeat(count('y')));
        halves.date_key.push_str(&"M".repeat(text(count('M'))));
        halves.date_key.push_str(&"E".repeat(weekday(count('E'))));
        halves.date_key.push_str(&"d".repeat(count('d').min(1)));
        halves.time_key.extend(hour);
        for letter in ['m', 'z', 'v'] {
            halves
                .time_key
                .push_str(&letter.to_string().repeat(count(letter).min(1)));
        }
        halves
    }
}

/// `normalizeHourMetacharacters`: one letter for the hour, and one, three or five for the part of
/// the day that goes with it.
fn with_short_hours(skeleton: &str, patterns: &Patterns) -> String {
    let Some(hour) = skeleton.chars().find(|letter| "hHkK".contains(*letter)) else {
        return skeleton.to_string();
    };
    let count = |letters: &str| {
        skeleton
            .chars()
            .filter(|letter| letters.contains(*letter))
            .count()
    };
    let written = patterns.best(&hour.to_string());
    let writes = |wanted: char| {
        tokens(&written)
            .iter()
            .any(|token| matches!(token, Token::Field(letter, _) if *letter == wanted))
    };
    let period = ['B', 'b']
        .into_iter()
        .find(|letter| writes(*letter))
        .or_else(|| skeleton.chars().find(|letter| "abB".contains(*letter)))
        .unwrap_or('a');
    let length = match (count("abB"), count("hHkK")) {
        (5.., _) | (_, 5..) => 5,
        (3.., _) | (_, 3..) => 3,
        _ => 1,
    };
    let mut out: String = skeleton
        .chars()
        .filter(|letter| !"hHkKabB".contains(*letter))
        .collect();
    out.push(hour);
    if matches!(hour, 'h' | 'K') {
        out.extend(std::iter::repeat_n(period, length));
    }
    out
}

/// How often each letter stands in a skeleton.
fn widths(skeleton: &str) -> BTreeMap<char, usize> {
    let mut widths = BTreeMap::new();
    for letter in skeleton.chars() {
        *widths.entry(letter).or_insert(0) += 1;
    }
    widths
}

/// The patterns a format writes its ranges by.
#[derive(Debug)]
pub(crate) struct RangePatterns {
    /// The patterns the language has: by the fields, then by the unit's letter.
    known: BTreeMap<String, BTreeMap<char, String>>,
    /// "{0} – {1}"
    fallback: String,
    /// The whole date and time.
    full: String,
    /// The pattern of the date and that of the time, where there are both.
    halves: Option<(String, String)>,
    /// "{1}, {0}"
    joined: String,
    /// By the unit the dates differ in.
    chosen: BTreeMap<char, RangePattern>,
}

impl RangePatterns {
    /// `initializePattern`
    pub(crate) fn new(format: &DateTimeFormat) -> Result<RangePatterns, Error> {
        let data = Bundles::open(Topic::Intervals, &format.data_name)?;
        let calendar = format.calendar.data_name();
        let mut known: BTreeMap<String, BTreeMap<char, String>> = BTreeMap::new();
        let mut fallback = None;
        for table in data.tables(&format!("{calendar}/intervalFormats")) {
            for (fields, patterns) in table {
                let Some(patterns) = patterns.as_object() else {
                    fallback = fallback.or_else(|| Some(text_of(patterns)));
                    continue;
                };
                let entry = known.entry(fields.clone()).or_default();
                for (unit, pattern) in patterns {
                    let unit = match unit.as_str() {
                        "B" => "a",
                        "H" => "h",
                        unit => unit,
                    };
                    let letter = unit.chars().next().unwrap_or_default();
                    entry.entry(letter).or_insert_with(|| text_of(pattern));
                }
            }
        }
        let patterns = format
            .patterns
            .for_ranges(format.hour_cycle.map(HourCycle::letter));
        let skeleton = skeleton_text(&format.pattern);
        let halves = Halves::of(&with_short_hours(&skeleton, &patterns));
        let mut ranges = RangePatterns {
            known,
            fallback: fallback.unwrap_or_else(|| "{0} \u{2013} {1}".to_string()),
            full: patterns.best(&skeleton),
            halves: None,
            joined: format.date_and_time.clone(),
            chosen: BTreeMap::new(),
        };
        let has_date = !halves.date.is_empty();
        let has_time = !halves.time.is_empty();
        let is_found = ranges.find(&halves, &patterns);
        if has_time && !has_date {
            let pattern = patterns.best(&format!("yMd{}", halves.time));
            for unit in [Unit::Day, Unit::Month, Unit::Year] {
                ranges.choose(unit, RangePattern::Twice(pattern.clone()));
            }
            let pattern = patterns.best(&format!("GyMd{}", halves.time));
            ranges.choose(Unit::Era, RangePattern::Twice(pattern));
        } else if has_time && is_found {
            let mut skeleton = skeleton;
            for unit in [Unit::Day, Unit::Month, Unit::Year, Unit::Era] {
                if !halves.date.contains(unit.letter()) {
                    skeleton.insert(0, unit.letter());
                    ranges.choose(unit, RangePattern::Twice(patterns.best(&skeleton)));
                }
            }
            let date = patterns.best(&halves.date);
            for unit in [Unit::Half, Unit::Hour, Unit::Minute] {
                if let Some(RangePattern::Split {
                    first,
                    second,
                    is_later_first,
                }) = ranges.chosen.get(&unit.letter())
                {
                    let pattern = ranges
                        .joined
                        .replace("{0}", &format!("{first}{second}"))
                        .replace("{1}", &date);
                    let split = split(&pattern, *is_later_first);
                    ranges.choose(unit, split);
                }
            }
        }
        Ok(ranges)
    }

    fn choose(&mut self, unit: Unit, pattern: RangePattern) {
        self.chosen.insert(unit.letter(), pattern);
    }

    /// `setSeparateDateTimePtn`: the patterns the language has for these fields, or for some that
    /// differ in their width only.
    fn find(&mut self, halves: &Halves, patterns: &Patterns) -> bool {
        let has_time = !halves.time_key.is_empty();
        let asked = if has_time {
            &halves.time_key
        } else {
            &halves.date_key
        };
        let Some((best, difference)) = self.nearest(asked) else {
            return false;
        };
        if has_time && !halves.date_key.is_empty() {
            self.halves = Some((
                patterns.best(&halves.date_key),
                patterns.best(&halves.time_key),
            ));
        }
        if difference == Difference::Fields {
            return false;
        }
        let mut longer = None;
        if has_time {
            for unit in [Unit::Minute, Unit::Hour, Unit::Half] {
                self.set(unit, (asked, &best), difference, None);
            }
        } else {
            let mut fields = (asked.clone(), best);
            self.set(
                Unit::Day,
                (&fields.0, &fields.1),
                difference,
                Some(&mut longer),
            );
            let is_longer = self.set(
                Unit::Month,
                (&fields.0, &fields.1),
                difference,
                Some(&mut longer),
            );
            if let Some(longer) = longer.clone().filter(|_| is_longer) {
                fields = longer;
            }
            self.set(
                Unit::Year,
                (&fields.0, &fields.1),
                difference,
                Some(&mut longer),
            );
            self.set(
                Unit::Era,
                (&fields.0, &fields.1),
                difference,
                Some(&mut longer),
            );
        }
        true
    }

    /// `setIntervalPattern`: chooses the pattern for dates that differ in `unit`. `longer` has the
    /// fields with that unit in front, where only they have such a pattern.
    fn set(
        &mut self,
        unit: Unit,
        (asked, best): (&str, &str),
        mut difference: Difference,
        mut longer: Option<&mut Option<(String, String)>>,
    ) -> bool {
        let mut best = best.to_string();
        let mut pattern = self.known_pattern(&best, unit);
        if pattern.is_none() {
            if unit.is_ignored_by(&best) {
                return false;
            }
            if unit == Unit::Half {
                if let Some(pattern) = self.known_pattern(&best, Unit::Hour) {
                    self.choose(
                        unit,
                        split(&widened(asked, &best, &pattern, difference), false),
                    );
                }
                return false;
            }
            if let Some(longer) = longer.as_deref_mut() {
                let letter = unit.letter();
                let longer_best = format!("{letter}{best}");
                *longer = Some((format!("{letter}{asked}"), longer_best.clone()));
                pattern = self.known_pattern(&longer_best, unit);
                if pattern.is_none() && difference == Difference::None {
                    if let Some((nearest, distance)) = self.nearest(&longer_best) {
                        difference = distance;
                        if distance != Difference::Fields {
                            pattern = self.known_pattern(&nearest, unit);
                            best = nearest;
                        }
                    }
                }
            }
        }
        let Some(pattern) = pattern else {
            return false;
        };
        let pattern = if difference == Difference::None {
            pattern
        } else {
            widened(asked, &best, &pattern, difference)
        };
        self.choose(unit, split(&pattern, false));
        longer.is_some_and(|longer| longer.is_some())
    }

    fn known_pattern(&self, fields: &str, unit: Unit) -> Option<String> {
        self.known.get(fields)?.get(&unit.letter()).cloned()
    }

    /// `getBestSkeleton`: the fields nearest to those asked for that the language has patterns of.
    fn nearest(&self, asked: &str) -> Option<(String, Difference)> {
        let has_others = asked.contains(['z', 'k', 'K', 'a', 'b']);
        let plain: String = asked
            .chars()
            .filter_map(|letter| match letter {
                'z' => Some('v'),
                'k' => Some('H'),
                'K' => Some('h'),
                'a' | 'b' => None,
                letter => Some(letter),
            })
            .collect();
        let asked = widths(&plain);
        let mut best: Option<(usize, &String, Difference)> = None;
        for fields in self.known.keys() {
            let its = widths(fields);
            let mut distance = 0;
            let mut difference = Difference::Widths;
            let letters: std::collections::BTreeSet<char> =
                asked.keys().chain(its.keys()).copied().collect();
            for letter in letters {
                let mine = asked.get(&letter).copied().unwrap_or_default();
                let other = its.get(&letter).copied().unwrap_or_default();
                if mine == other {
                    continue;
                }
                if mine == 0 || other == 0 {
                    difference = Difference::Fields;
                    distance += 0x1000;
                } else if letter == 'M' && (mine <= 2) != (other <= 2) {
                    distance += 0x100;
                } else {
                    distance += mine.abs_diff(other);
                }
            }
            if distance == 0 {
                best = Some((0, fields, Difference::None));
                break;
            }
            if best.is_none_or(|(nearest, _, _)| distance < nearest) {
                best = Some((distance, fields, difference));
            }
        }
        best.map(|(_, fields, difference)| {
            let difference = if has_others && difference != Difference::Fields {
                Difference::Letters
            } else {
                difference
            };
            (fields.clone(), difference)
        })
    }
}

/// `adjustFieldWidth`: a pattern of the fields `best` with its fields as wide as `asked` wants.
fn widened(asked: &str, best: &str, pattern: &str, difference: Difference) -> String {
    let wanted = widths(asked);
    let mut its = widths(best);
    let replaced = |letter: char| match letter {
        'v' if asked.contains('z') => 'z',
        'h' if asked.contains('K') => 'K',
        'H' if asked.contains('k') => 'k',
        'a' if asked.contains('b') => 'b',
        letter => letter,
    };
    for letter in ['a', 'b'] {
        its.entry(letter).or_insert(1);
    }
    let mut out = String::with_capacity(pattern.len() + 4);
    for token in tokens(pattern) {
        match token {
            Token::Field(letter, length) => {
                let letter = if difference == Difference::Letters {
                    replaced(letter)
                } else {
                    letter
                };
                let key = if letter == 'L' { 'M' } else { letter };
                let mine = its.get(&key).copied().unwrap_or_default();
                let wanted = wanted.get(&key).copied().unwrap_or_default();
                let length = if mine == length && wanted > mine {
                    wanted
                } else {
                    length
                };
                out.extend(std::iter::repeat_n(letter, length));
            }
            Token::Literal(literal) => out.push_str(literal),
        }
    }
    out
}

/// `splitPatternInto2Part`: the second part begins with the first letter that stood before.
fn split(pattern: &str, is_later_first: bool) -> RangePattern {
    let (pattern, is_later_first) = if let Some(rest) = pattern.strip_prefix("latestFirst:") {
        (rest, true)
    } else if let Some(rest) = pattern.strip_prefix("earliestFirst:") {
        (rest, false)
    } else {
        (pattern, is_later_first)
    };
    let mut seen = Vec::new();
    let mut first = String::new();
    let mut second = String::new();
    let mut is_second = false;
    for token in tokens(pattern) {
        let text = match token {
            Token::Field(letter, length) => {
                is_second = is_second || seen.contains(&letter);
                seen.push(letter);
                letter.to_string().repeat(length)
            }
            Token::Literal(literal) => literal.to_string(),
        };
        if is_second {
            second.push_str(&text);
        } else {
            first.push_str(&text);
        }
    }
    RangePattern::Split {
        first,
        second,
        is_later_first,
    }
}

/// A part with the letter of the pattern that wrote it; none for the text between.
type Piece = (Option<char>, Part);

/// The pieces of a range, and whether the later date is written first.
struct Written<'a> {
    format: &'a DateTimeFormat,
    patterns: &'a RangePatterns,
    pieces: Vec<Piece>,
    is_later_first: bool,
}

impl Written<'_> {
    fn date(&mut self, pattern: &str, date: i64) -> Result<(), Error> {
        self.pieces
            .extend(self.format.write_part_of_range(pattern, date)?);
        Ok(())
    }

    fn text(&mut self, text: &str) {
        self.pieces
            .push((None, Part::literal(text.replace('\u{202f}', " "))));
    }

    /// Writes `pattern` ("{0} – {1}") with what `write` writes for each number in it.
    fn around(
        &mut self,
        pattern: &str,
        mut write: impl FnMut(&mut Self, usize) -> Result<(), Error>,
    ) -> Result<(), Error> {
        let mut rest = pattern;
        while let Some((before, after)) = rest.split_once('{') {
            self.text(before);
            let (number, after) = after.split_once('}').unwrap_or((after, ""));
            write(self, usize::from(number == "1"))?;
            rest = after;
        }
        self.text(rest);
        Ok(())
    }

    /// `fallbackFormatRange`
    fn twice(&mut self, pattern: &str, dates: [i64; 2]) -> Result<(), Error> {
        let fallback = self.patterns.fallback.clone();
        self.is_later_first = fallback.find("{1}") < fallback.find("{0}");
        self.around(&fallback, |written, number| {
            written.date(pattern, dates[number])
        })
    }
}

/// The parts of a range; none where the format shows no difference between the dates.
pub(crate) fn range_parts(
    format: &DateTimeFormat,
    patterns: &RangePatterns,
    dates: [i64; 2],
) -> Result<Option<Vec<(Part, Source)>>, Error> {
    let first = format.moment(dates[0])?;
    let second = format.moment(dates[1])?;
    let Some(unit) = Unit::of_difference(&first, &second, format.calendar.is_chinese()) else {
        return Ok(None);
    };
    let mut written = Written {
        format,
        patterns,
        pieces: Vec::new(),
        is_later_first: false,
    };
    match patterns.chosen.get(&unit.letter()) {
        None if unit.is_ignored_by(&patterns.full) => return Ok(None),
        None => match &patterns.halves {
            Some((date, time)) if unit >= Unit::Half => {
                written.around(&patterns.joined, |written, number| match number {
                    0 => written.twice(time, dates),
                    _ => written.date(date, dates[0]),
                })?;
            }
            _ => written.twice(&patterns.full, dates)?,
        },
        Some(RangePattern::Twice(pattern)) => match &patterns.halves {
            Some((date, time)) if unit >= Unit::Half => {
                written.around(&patterns.joined, |written, number| match number {
                    0 => written.twice(time, dates),
                    _ => written.date(date, dates[0]),
                })?;
            }
            _ => written.twice(pattern, dates)?,
        },
        Some(RangePattern::Split {
            first,
            second,
            is_later_first,
        }) => {
            let [earlier, later] = dates;
            let (one, other) = if *is_later_first {
                (later, earlier)
            } else {
                (earlier, later)
            };
            written.date(first, one)?;
            written.date(second, other)?;
            written.is_later_first = *is_later_first;
        }
    }
    let is_later_first = written.is_later_first;
    Ok(with_sources(joined_pieces(written.pieces), is_later_first))
}

/// The pieces with texts that follow each other in one, and without empty ones.
fn joined_pieces(pieces: Vec<Piece>) -> Vec<Piece> {
    let mut joined: Vec<Piece> = Vec::with_capacity(pieces.len());
    for (letter, part) in pieces {
        if part.value.is_empty() {
            continue;
        }
        match joined.last_mut() {
            Some((None, last)) if letter.is_none() => last.value.push_str(&part.value),
            _ => joined.push((letter, part)),
        }
    }
    joined
}

/// `addOverlapSpans`: a date reaches from its first to its last field that both dates have.
fn with_sources(pieces: Vec<Piece>, is_later_first: bool) -> Option<Vec<(Part, Source)>> {
    let mut spans: Option<[(usize, usize); 2]> = None;
    for (at, (letter, _)) in pieces.iter().enumerate() {
        if letter.is_none() {
            continue;
        }
        let again = pieces
            .iter()
            .enumerate()
            .skip(at + 1)
            .find(|(_, (other, _))| other == letter);
        if let Some((again, _)) = again {
            let [first, second] = spans.unwrap_or([(at, at), (again, again)]);
            spans = Some([
                (first.0.min(at), first.1.max(at)),
                (second.0.min(again), second.1.max(again)),
            ]);
        }
    }
    let [first, second] = spans?;
    let sources = if is_later_first {
        [Source::End, Source::Start]
    } else {
        [Source::Start, Source::End]
    };
    let source_of = |at: usize| {
        let is_in = |span: (usize, usize)| (span.0..=span.1).contains(&at);
        // Where the two overlap, the start is asked first.
        let mut spans = [(first, sources[0]), (second, sources[1])];
        if is_later_first {
            spans.reverse();
        }
        spans
            .into_iter()
            .find(|(span, _)| is_in(*span))
            .map_or(Source::Shared, |(_, source)| source)
    };
    Some(
        pieces
            .into_iter()
            .enumerate()
            .map(|(at, (_, part))| (part, source_of(at)))
            .collect(),
    )
}
