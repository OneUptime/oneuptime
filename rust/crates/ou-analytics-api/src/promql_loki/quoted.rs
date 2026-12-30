//! Texts in quotes. Both query languages have them, and their escapes, from Go.

/// What a text in quotes starts and ends with.
pub(super) const QUOTES: [char; 3] = ['"', '\'', '`'];

/// Which language a query is written in. LogQL has most of its expressions from PromQL, and words
/// what is wrong with a query as Loki does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum QueryLanguage {
    PromQl,
    LogQl,
}

/// `message` with the place of byte `at` in a LogQL query, as Loki writes it.
pub(super) fn loki_refusal(query: &str, at: usize, message: &str) -> String {
    let before = &query[..at];
    let line = before.matches('\n').count() + 1;
    let column = before
        .rsplit('\n')
        .next()
        .map_or(0, |line| line.chars().count())
        + 1;
    format!("parse error at line {line}, col {column}: {message}")
}

/// Why a text in quotes cannot be read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Problem {
    /// No closing quote on its line.
    NotClosed(char),
    /// A `\` before something that is no escape, such as `\d`.
    UnknownEscape(char),
    /// `\x`, `\u` or `\U` without all of its digits.
    ShortEscape(char, usize),
    /// An escape for a number that no character has.
    NoCharacter,
}

/// Reads the text in quotes at byte `start` of `query`, and answers it with the byte after it. A
/// text in backticks has no escapes.
pub(super) fn read_quoted(
    query: &str,
    start: usize,
    language: QueryLanguage,
) -> Result<(String, usize), String> {
    let written = &query[start..];
    let quote = written.chars().next().unwrap_or('"');
    let read = if quote == '`' {
        let text = &written[1..];
        let end = text.find(quote).ok_or((0, Problem::NotClosed(quote)));
        end.map(|end| (text[..end].to_string(), end + 2))
    } else {
        unescaped(written, quote)
    };
    read.map(|(text, length)| (text, start + length))
        .map_err(|(at, problem)| problem.refusal(query, start, start + at, language))
}

/// The text that `written` starts with, between two of `quote`, and its length with them. Or a
/// problem and the byte it is at.
fn unescaped(written: &str, quote: char) -> Result<(String, usize), (usize, Problem)> {
    let mut text = Vec::new();
    // The first escape that is a byte of a character, and may not make one with those after it.
    let mut first_byte = None;
    let mut at = quote.len_utf8();
    loop {
        let after = &written[at..];
        let Some(next) = after.chars().next() else {
            return Err((0, Problem::NotClosed(quote)));
        };
        match next {
            '\n' => return Err((at, Problem::NotClosed(quote))),
            '\\' => {
                let escape = Escape::of(&after[1..]).map_err(|problem| match problem {
                    Some(problem) => (at, problem),
                    None => (0, Problem::NotClosed(quote)),
                })?;
                match escape.means {
                    Meaning::Character(character) => {
                        text.extend_from_slice(character.encode_utf8(&mut [0; 4]).as_bytes());
                    }
                    Meaning::Byte(byte) => {
                        first_byte = first_byte.or((!byte.is_ascii()).then_some(at));
                        text.push(byte);
                    }
                }
                at += 1 + escape.length;
            }
            _ if next == quote => {
                let no_character = (first_byte.unwrap_or_default(), Problem::NoCharacter);
                let text = String::from_utf8(text).map_err(|_| no_character)?;
                return Ok((text, at + quote.len_utf8()));
            }
            _ => {
                text.extend_from_slice(&after.as_bytes()[..next.len_utf8()]);
                at += next.len_utf8();
            }
        }
    }
}

enum Meaning {
    Character(char),
    /// One byte: several of them may make a character.
    Byte(u8),
}

struct Escape {
    means: Meaning,
    /// How long it is, without its `\`.
    length: usize,
}

impl Escape {
    /// The escape whose letter `after` starts with. No problem to tell of is a text that ends
    /// before the letter.
    fn of(after: &str) -> Result<Self, Option<Problem>> {
        let letter = after.chars().next().filter(|letter| *letter != '\n');
        let letter = letter.ok_or(None)?;
        let character = match letter {
            'a' => '\x07',
            'b' => '\x08',
            'f' => '\x0c',
            'n' => '\n',
            'r' => '\r',
            't' => '\t',
            'v' => '\x0b',
            '\\' | '\'' | '"' => letter,
            _ => return Self::numbered(letter, after).map_err(Some),
        };
        Ok(Self {
            means: Meaning::Character(character),
            length: 1,
        })
    }

    /// `\x2f`, `\u00c5`, `\U0001F600` or `\057`.
    fn numbered(letter: char, after: &str) -> Result<Self, Problem> {
        let (before, digits, radix) = match letter {
            'x' => (1, 2, 16),
            'u' => (1, 4, 16),
            'U' => (1, 8, 16),
            '0'..='7' => (0, 3, 8),
            _ => return Err(Problem::UnknownEscape(letter)),
        };
        let length = before + digits;
        let number = after
            .get(before..length)
            .filter(|number| number.chars().all(|digit| digit.is_digit(radix)))
            .and_then(|number| u32::from_str_radix(number, radix).ok());
        let Some(number) = number else {
            return Err(match before {
                0 => Problem::UnknownEscape(letter),
                _ => Problem::ShortEscape(letter, digits),
            });
        };
        let means = match letter {
            'u' | 'U' => char::from_u32(number).map(Meaning::Character),
            _ => u8::try_from(number).ok().map(Meaning::Byte),
        };
        let means = means.ok_or(Problem::NoCharacter)?;
        Ok(Self { means, length })
    }
}

impl Problem {
    /// The refusal of `query`, whose text in quotes starts at byte `start` and has the problem at
    /// byte `at`.
    fn refusal(self, query: &str, start: usize, at: usize, language: QueryLanguage) -> String {
        if language == QueryLanguage::LogQl {
            let message = match self {
                Self::NotClosed('`') => "a string has no closing backtick.".to_string(),
                Self::NotClosed(_) => "a string has no closing quote.".to_string(),
                Self::UnknownEscape(letter) => {
                    format!("a string has an escape that is not one: \\{letter}.")
                }
                Self::ShortEscape(..) | Self::NoCharacter => {
                    "a string has an escape that is not one.".to_string()
                }
            };
            return loki_refusal(query, at, &message);
        }
        let place = |at: usize| query[..at].chars().count() + 1;
        let (start, at) = (place(start), place(at));
        match self {
            Self::NotClosed(quote) => format!(
                "The string that starts at position {start} is not closed. End it with {quote}."
            ),
            Self::UnknownEscape(letter) => format!(
                "Unknown escape \"\\{letter}\" at position {at}. Write a backslash as \\\\."
            ),
            Self::ShortEscape(letter, digits) => format!(
                "The escape at position {at} is not complete: \\{letter} takes {digits} \
                 hexadecimal digits."
            ),
            Self::NoCharacter => {
                format!("The escape at position {at} does not stand for a character.")
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_escape_is_the_character_go_makes_of_it() {
        for (written, text) in [
            (r#""a\nb\tc\rd""#, "a\nb\tc\rd"),
            (r#""\a\b\f\v""#, "\x07\x08\x0c\x0b"),
            (r#""\\d \" \'""#, r#"\d " '"#),
            (r#"'it\'s "it"'"#, r#"it's "it""#),
            (r#""\x2fpay""#, "/pay"),
            (r#""\057pay""#, "/pay"),
            (r#""\u00c5rhus""#, "\u{c5}rhus"),
            (r#""\U0001F600!""#, "\u{1f600}!"),
            // Two bytes of one character.
            (r#""\xc3\x85rhus \303\205""#, "\u{c5}rhus \u{c5}"),
            (r"`\d+\x2f`", r"\d+\x2f"),
            ("`two\nlines`", "two\nlines"),
            ("\"\u{c5}rhus\"", "\u{c5}rhus"),
            (r#""""#, ""),
        ] {
            let query = format!("up{{a={written}}}");
            for language in [QueryLanguage::PromQl, QueryLanguage::LogQl] {
                let read = read_quoted(&query, 5, language);
                assert_eq!(read, Ok((text.to_string(), query.len() - 1)), "{written}");
            }
        }
    }

    #[test]
    fn a_text_that_go_does_not_read_is_refused_with_its_place() {
        let no_character = |at: u32| {
            (
                format!("The escape at position {at} does not stand for a character."),
                format!("col {at}: a string has an escape that is not one."),
            )
        };
        let unknown = |at: u32, letter: char| {
            (
                format!(
                    "Unknown escape \"\\{letter}\" at position {at}. Write a backslash as \\\\."
                ),
                format!("col {at}: a string has an escape that is not one: \\{letter}."),
            )
        };
        let short = |at: u32, letter: char, digits: u32| {
            (
                format!(
                    "The escape at position {at} is not complete: \\{letter} takes {digits} \
                     hexadecimal digits."
                ),
                format!("col {at}: a string has an escape that is not one."),
            )
        };
        let not_closed = |quote: char, col: u32, name: &str| {
            (
                format!("The string that starts at position 5 is not closed. End it with {quote}."),
                format!("col {col}: a string has no closing {name}."),
            )
        };
        for (written, (promql, logql)) in [
            (r#""5\d\d""#, unknown(7, 'd')),
            (r#""\1""#, unknown(6, '1')),
            (r#""\089""#, unknown(6, '0')),
            (r#""\u{c5}""#, short(6, 'u', 4)),
            (r#""ab\x2""#, short(8, 'x', 2)),
            // Half a character, one more than there are, and bytes that make none.
            (r#""\ud800""#, no_character(6)),
            (r#""\U00110000""#, no_character(6)),
            (r#""\400""#, no_character(6)),
            (r#""a\xffb""#, no_character(7)),
            (r#""abc"#, not_closed('"', 5, "quote")),
            (r#""abc\"#, not_closed('"', 5, "quote")),
            ("'ab\nc'", not_closed('\'', 8, "quote")),
            ("`abc", not_closed('`', 5, "backtick")),
        ] {
            // A character of two bytes comes first.
            let query = format!("\u{e5}{{a={written}");
            let read = |language| read_quoted(&query, query.len() - written.len(), language).err();
            assert_eq!(read(QueryLanguage::PromQl), Some(promql), "{written}");
            let logql = format!("parse error at line 1, {logql}");
            assert_eq!(read(QueryLanguage::LogQl), Some(logql), "{written}");
        }
        assert_eq!(
            loki_refusal("{a=\"b\"}\n  |= c", 13, "no."),
            "parse error at line 2, col 6: no."
        );
    }
}
