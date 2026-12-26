//! A date's text as V8's `Date.parse` reads it (`dateparser-inl.h`): ECMAScript's date-time
//! format first, and any other text by the rules that all browsers share, so that people write
//! dates by them: `Jan 5, 2024 10:20 PM`, `5-Jan-24`, `1/5/2024`, `Fri, 05 Jan 2024 10:20 +0200`.
//!
//! - A number before a `:` is an hour, and those after it are minutes and seconds. A number after
//!   a sign is an offset where a time or `UTC` stands before it. Any other is one of the day's.
//! - The day's numbers are month, day and year, or year, month and day when the first can be no
//!   day; beside the name of a month, day and year or year and day. A missing one is 1. A year
//!   under 50 is one of this century, and one under 100 one of the last.
//! - Before the first number a word says nothing, and neither do other signs and what stands in
//!   parentheses anywhere. After it, a word that is no month, no zone and not AM or PM makes the
//!   text no date.
//!
//! A time without an offset is UTC, the sandbox's local time.

use ou_config::js::is_whitespace;

use super::date::{days_from_civil, MONTHS};

/// A piece of the text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Piece {
    Number(Digits),
    /// One of `:`, `-`, `+`, `.` and `)`.
    Sign(char),
    Word(Word),
    WhiteSpace,
    /// Anything else: a comma, or what stands in parentheses.
    Other,
    End,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Digits {
    /// The number they make: of a long one, the first nine digits after its zeros.
    value: i64,
    count: usize,
    /// What they are behind a point, in thousandths.
    thousandths: i64,
}

/// What a word says, whatever its case.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Word {
    /// The month it begins as, 1 to 12.
    Month(i64),
    /// AM or PM: the hour that half of the day begins at.
    HalfDay(i64),
    /// A zone, in hours east of UTC.
    Zone(i64),
    /// `Z`, a zone that may follow a time at once.
    Zulu,
    /// The `T` between a date and its time.
    TimeMark,
    Unknown,
}

impl Digits {
    fn of(digits: &str) -> Self {
        let first = digits.trim_start_matches('0');
        let first = first.get(..9).unwrap_or(first);
        let place = |at: usize| {
            digits
                .as_bytes()
                .get(at)
                .map_or(0, |digit| i64::from(digit - b'0'))
        };
        Self {
            value: first.parse().unwrap_or(0),
            count: digits.len(),
            thousandths: place(0) * 100 + place(1) * 10 + place(2),
        }
    }
}

impl Word {
    fn of(word: &str) -> Self {
        let begins_as = |name: &&str| {
            word.get(..3)
                .is_some_and(|start| start.eq_ignore_ascii_case(name))
        };
        if let Some(month) = MONTHS.iter().position(begins_as) {
            return Self::Month(month as i64 + 1);
        }
        if word.len() > 3 {
            return Self::Unknown;
        }
        match word.to_ascii_lowercase().as_str() {
            "am" => Self::HalfDay(0),
            "pm" => Self::HalfDay(12),
            "z" => Self::Zulu,
            "t" => Self::TimeMark,
            "ut" | "utc" | "gmt" => Self::Zone(0),
            "edt" => Self::Zone(-4),
            "est" | "cdt" => Self::Zone(-5),
            "cst" | "mdt" => Self::Zone(-6),
            "mst" | "pdt" => Self::Zone(-7),
            "pst" => Self::Zone(-8),
            _ => Self::Unknown,
        }
    }
}

/// The text piece by piece, with a look at the next one.
struct Pieces<'a> {
    rest: &'a str,
    next: Piece,
}

impl<'a> Pieces<'a> {
    fn of(text: &'a str) -> Self {
        // V8 takes a NUL for the end.
        let rest = text.split('\0').next().unwrap_or_default();
        let mut pieces = Self {
            rest,
            next: Piece::End,
        };
        pieces.take();
        pieces
    }

    fn take(&mut self) -> Piece {
        let after = self.read();
        std::mem::replace(&mut self.next, after)
    }

    /// Takes the next piece if it is `sign`.
    fn skip(&mut self, sign: char) -> bool {
        let is_it = self.next == Piece::Sign(sign);
        if is_it {
            self.take();
        }
        is_it
    }

    /// Takes the next piece if it is a number of `count` digits from `low` to `high`.
    fn number(&mut self, count: usize, low: i64, high: i64) -> Option<i64> {
        match self.next {
            Piece::Number(digits)
                if digits.count == count && (low..=high).contains(&digits.value) =>
            {
                self.take();
                Some(digits.value)
            }
            _ => None,
        }
    }

    fn read(&mut self) -> Piece {
        // V8 takes the line and paragraph separators for letters.
        let is_letter = |character: char| {
            let separates = matches!(character, '\u{2028}' | '\u{2029}');
            character >= 'A' && (separates || !is_whitespace(character))
        };
        let Some(first) = self.rest.chars().next() else {
            return Piece::End;
        };
        let length = match first {
            '0'..='9' => self.rest.bytes().take_while(u8::is_ascii_digit).count(),
            '(' => in_parentheses(self.rest),
            _ if is_letter(first) => self
                .rest
                .find(|character| !is_letter(character))
                .unwrap_or(self.rest.len()),
            _ => first.len_utf8(),
        };
        let (piece, rest) = self.rest.split_at(length);
        self.rest = rest;
        match first {
            '0'..='9' => Piece::Number(Digits::of(piece)),
            ':' | '-' | '+' | '.' | ')' => Piece::Sign(first),
            _ if is_letter(first) => Piece::Word(Word::of(piece)),
            _ if is_whitespace(first) => Piece::WhiteSpace,
            _ => Piece::Other,
        }
    }
}

/// The length of the parentheses `text` begins with; all of it when they are not closed.
fn in_parentheses(text: &str) -> usize {
    let mut open = 0;
    for (at, character) in text.char_indices() {
        match character {
            '(' => open += 1,
            ')' => open -= 1,
            _ => {}
        }
        if open == 0 {
            return at + 1;
        }
    }
    text.len()
}

/// What the text has said so far.
#[derive(Debug, Default)]
struct Said {
    /// The day's numbers as they were written, three at most.
    day: Vec<i64>,
    month_name: Option<i64>,
    /// Whether the text is in ECMAScript's format, where 24 is the year 24.
    is_iso: bool,
    /// Hours, minutes, seconds and milliseconds.
    time: Vec<i64>,
    half_day: Option<i64>,
    /// The offset from UTC: 1 for east and -1 for west, its hours and its minutes.
    zone: (Option<i64>, Option<i64>, Option<i64>),
}

const TIME_FIELDS: usize = 4;

/// The milliseconds since 1970 that `text` says; `None` when it is no date.
pub(super) fn read(text: &str) -> Option<f64> {
    let mut pieces = Pieces::of(text);
    let mut said = Said::default();
    let mut piece = said.read_iso(&mut pieces)?;
    let mut has_number = !said.day.is_empty();
    while piece != Piece::End {
        match piece {
            Piece::Number(number) => {
                has_number = true;
                said.read_number(number.value, &mut pieces)?;
            }
            Piece::Word(Word::HalfDay(hour)) if !said.time.is_empty() => {
                said.half_day = Some(hour);
            }
            Piece::Word(Word::Month(month)) => {
                said.month_name = Some(month);
                pieces.skip('-');
            }
            Piece::Word(Word::Zone(hours)) if has_number => said.set_zone(hours),
            Piece::Word(Word::Zulu) if has_number => said.set_zone(0),
            // Any other word says nothing, but only before the first number, and apart from it.
            Piece::Word(_) => {
                if has_number || matches!(pieces.next, Piece::Number(_)) {
                    return None;
                }
            }
            Piece::Sign(sign @ ('+' | '-')) if said.is_utc() || !said.time.is_empty() => {
                has_number = true;
                said.read_offset(sign, &mut pieces)?;
            }
            Piece::Sign('+' | '-' | ')') if has_number => return None,
            _ => {}
        }
        piece = pieces.take();
    }
    said.time_value()
}

impl Said {
    /// Reads the text as far as it is in ECMAScript's format (`2024-01-05T10:20:30.123Z`), and
    /// answers the first piece that is not: [`Piece::End`] when all of it is. `None` when it is
    /// no date by the other rules either, which is so once a `T` was read.
    fn read_iso(&mut self, pieces: &mut Pieces<'_>) -> Option<Piece> {
        let sign = match pieces.next {
            Piece::Sign('+' | '-') => Some(pieces.take()),
            _ => None,
        };
        let digits = if sign.is_some() { 6 } else { 4 };
        let Some(year) = pieces.number(digits, 0, i64::MAX) else {
            return Some(sign.unwrap_or_else(|| pieces.take()));
        };
        let is_before_year_0 = sign == Some(Piece::Sign('-'));
        if is_before_year_0 && year == 0 {
            return sign;
        }
        self.day.push(if is_before_year_0 { -year } else { year });
        for most in [12, 31] {
            if !pieces.skip('-') {
                break;
            }
            match pieces.number(2, 1, most) {
                Some(number) => self.day.push(number),
                None => return Some(pieces.take()),
            }
        }
        if pieces.next == Piece::Word(Word::TimeMark) {
            pieces.take();
            self.read_iso_time(pieces)?;
        } else if pieces.next != Piece::End {
            return Some(pieces.take());
        }
        self.is_iso = true;
        Some(Piece::End)
    }

    /// What follows the `T`, to the end of the text.
    fn read_iso_time(&mut self, pieces: &mut Pieces<'_>) -> Option<()> {
        let hour = pieces.number(2, 0, 24)?;
        // A day ends at 24:00.
        let most = if hour == 24 { 0 } else { 59 };
        pieces.skip(':').then_some(())?;
        self.time = vec![hour, pieces.number(2, 0, most)?];
        if pieces.skip(':') {
            self.time.push(pieces.number(2, 0, most)?);
            if pieces.skip('.') {
                match pieces.take() {
                    Piece::Number(digits) if hour < 24 || digits.value == 0 => {
                        self.time.push(digits.thousandths);
                    }
                    _ => return None,
                }
            }
        }
        match pieces.next {
            Piece::Word(Word::Zulu) => {
                pieces.take();
            }
            Piece::Sign(sign @ ('+' | '-')) => {
                pieces.take();
                let (hours, minutes) = match pieces.number(4, 0, 2359) {
                    Some(both) => (both / 100, both % 100),
                    None => {
                        let hours = pieces.number(2, 0, 23)?;
                        pieces.skip(':').then_some(())?;
                        (hours, pieces.number(2, 0, 59)?)
                    }
                };
                (minutes < 60).then_some(())?;
                self.zone = (Some(direction(sign)), Some(hours), Some(minutes));
            }
            _ => {}
        }
        (pieces.next == Piece::End).then_some(())
    }

    /// A number `n` of a text in any other form: what follows it says what it is.
    fn read_number(&mut self, n: i64, pieces: &mut Pieces<'_>) -> Option<()> {
        if pieces.skip(':') {
            if pieces.skip(':') {
                // `10::` is 10:00.
                self.time.is_empty().then_some(())?;
                self.time = vec![n, 0];
            } else {
                (self.time.len() < TIME_FIELDS).then_some(())?;
                self.time.push(n);
                pieces.skip('.');
            }
            return Some(());
        }
        let has_point = pieces.skip('.');
        if has_point && self.expects_in_time(n) {
            let Piece::Number(fraction) = pieces.take() else {
                return None;
            };
            self.time.push(n);
            self.time.push(fraction.thousandths);
            self.time.resize(TIME_FIELDS, 0);
        } else if self.zone.1.is_some() && self.zone.2.is_none() && (0..60).contains(&n) {
            self.zone.2 = Some(n);
        } else if self.expects_in_time(n) {
            self.time.push(n);
            self.time.resize(TIME_FIELDS, 0);
            // Only a zone may follow a time at once.
            return match pieces.next {
                Piece::End
                | Piece::WhiteSpace
                | Piece::Word(Word::Zulu)
                | Piece::Sign('+' | '-') => Some(()),
                _ => None,
            };
        } else {
            (self.day.len() < 3).then_some(())?;
            self.day.push(n);
            pieces.skip('-');
        }
        Some(())
    }

    /// Whether `n` may be the next field of a time that was begun.
    fn expects_in_time(&self, n: i64) -> bool {
        match self.time.len() {
            1 | 2 => (0..60).contains(&n),
            3 => (0..1000).contains(&n),
            _ => false,
        }
    }

    /// An offset after its sign: `+2`, `+02`, `+0200` or `+02:00`, whose minutes come later.
    fn read_offset(&mut self, sign: char, pieces: &mut Pieces<'_>) -> Option<()> {
        let (n, digits) = match pieces.next {
            Piece::Number(digits) => {
                pieces.take();
                (digits.value, digits.count)
            }
            _ => (0, 0),
        };
        let (hours, minutes) = match digits {
            _ if pieces.next == Piece::Sign(':') => (n, None),
            1 | 2 => (n, Some(0)),
            3 | 4 => (n / 100, Some(n % 100)),
            _ => return None,
        };
        self.zone = (Some(direction(sign)), Some(hours), minutes);
        Some(())
    }

    fn set_zone(&mut self, hours: i64) {
        self.zone = (Some(hours.signum()), Some(hours.abs()), Some(0));
    }

    fn is_utc(&self) -> bool {
        self.zone.1 == Some(0) && self.zone.2 == Some(0)
    }

    fn time_value(&self) -> Option<f64> {
        let (year, month, day) = self.date()?;
        // Further from 1970 than a date can be.
        (year.abs() <= 400_000).then_some(())?;
        let days = days_from_civil(year, month, 1) + day - 1;
        let (sign, hours, minutes) = self.zone;
        let offset = hours.unwrap_or(0) * 60 + minutes.unwrap_or(0);
        let offset = offset * sign.unwrap_or(0) * 60_000;
        Some((days * 86_400_000 + self.ms_of_day()? - offset) as f64)
    }

    /// The year, the month and the day.
    fn date(&self) -> Option<(i64, i64, i64)> {
        if self.day.is_empty() {
            return None;
        }
        let number = |at: usize| self.day.get(at).copied().unwrap_or(1);
        let (first, second, third) = (number(0), number(1), number(2));
        let is_day = |number: i64| (1..=31).contains(&number);
        let (year, month, day) = match self.month_name {
            None if self.is_iso || !is_day(first) => (first, second, third),
            None => (third, first, second),
            Some(month) if is_day(first) => (second, month, first),
            Some(month) => (first, month, second),
        };
        let year = match year {
            0..=49 if !self.is_iso => year + 2000,
            50..=99 if !self.is_iso => year + 1900,
            _ => year,
        };
        ((1..=12).contains(&month) && is_day(day)).then_some((year, month, day))
    }

    fn ms_of_day(&self) -> Option<i64> {
        let field = |at: usize| self.time.get(at).copied().unwrap_or(0);
        let (mut hour, minute, second, ms) = (field(0), field(1), field(2), field(3));
        if let Some(begins_at) = self.half_day {
            (hour <= 12).then_some(())?;
            hour = hour % 12 + begins_at;
        }
        let is_time = hour < 24 && minute < 60 && second < 60 && ms < 1000;
        let ends_day = (hour, minute, second, ms) == (24, 0, 0, 0);
        (is_time || ends_day).then_some(((hour * 60 + minute) * 60 + second) * 1000 + ms)
    }
}

fn direction(sign: char) -> i64 {
    if sign == '-' {
        -1
    } else {
        1
    }
}
