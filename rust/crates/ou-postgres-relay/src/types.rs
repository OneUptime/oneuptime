//! What a server says of its types, looked through before the driver hears of it.

use std::collections::HashMap;

/// How many types may be made one of the next. The driver asks at most 64 times for a statement,
/// and a server that answers what it was asked tells one level each time.
const MAX_LEVELS: usize = 100;

/// The longest message a PostgreSQL server sends.
const MAX_MESSAGE_BYTES: usize = 1 << 30;

const MIB: usize = 1024 * 1024;

/// The longest message that goes on to the driver, in MB. A row with all its values is one.
const MAX_ROW_MB: usize = 64;

/// What goes on to the driver of the answer to one statement, in MB.
const MAX_ANSWER_MB: usize = 256;

/// Why the driver does not get what a server sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Refusal {
    /// Types made of types, too many in a row.
    TooDeep,
    /// A row, or an answer, that is longer than any that is read.
    TooLarge,
    /// Not a message of PostgreSQL's.
    Unreadable,
}

impl Refusal {
    /// The refusal in the form of an error of the server's, which the driver hands on as it is.
    pub(crate) fn message(self) -> Vec<u8> {
        let (code, text) = match self {
            Self::TooDeep => (
                "54001",
                format!(
                    "The database describes types made of other types, more than {MAX_LEVELS} \
                     levels deep."
                ),
            ),
            Self::TooLarge => (
                "54000",
                format!(
                    "The database's answer is larger than OneUptime reads: at most {MAX_ROW_MB} MB \
                     in a row, and {MAX_ANSWER_MB} MB in all."
                ),
            ),
            Self::Unreadable => (
                "08P01",
                "The database sent an answer that cannot be read.".to_string(),
            ),
        };
        let body = format!("SFATAL\0VFATAL\0C{code}\0M{text}\0\0");
        let length = u32::try_from(body.len() + 4).unwrap_or(u32::MAX);
        let mut message = vec![b'E'];
        message.extend_from_slice(&length.to_be_bytes());
        message.extend_from_slice(body.as_bytes());
        message
    }
}

/// The types a server described over one connection, and how much it answers now.
#[derive(Debug, Default)]
pub(crate) struct Types {
    /// How long the messages are that went on since the server was ready for a statement.
    answered: usize,
    /// How many types deep each is, itself included, by the numbers types have on the server.
    levels: HashMap<u32, usize>,
    /// Which types are made of each.
    made_into: HashMap<u32, Vec<u32>>,
    /// Where the rows that come now tell of a type, if they do.
    columns: Option<Columns>,
    is_too_deep: bool,
}

impl Types {
    /// How much of what was `received` the driver may have: the messages that are there as a
    /// whole, up to one it may not have, and why.
    pub(crate) fn pass(&mut self, received: &[u8]) -> (usize, Option<Refusal>) {
        let mut passed = 0;
        while let Some((&[kind, length @ ..], rest)) = received
            .get(passed..)
            .and_then(<[u8]>::split_first_chunk::<5>)
        {
            // It counts itself, but not the kind.
            let length = usize::try_from(u32::from_be_bytes(length)).unwrap_or(usize::MAX);
            if !(4..=MAX_MESSAGE_BYTES).contains(&length) {
                return (passed, Some(Refusal::Unreadable));
            }
            // With this message the answer has ended, and the server is ready for the next one.
            let has_ended = kind == b'Z';
            let answered = self.answered + 1 + length;
            if length > MAX_ROW_MB * MIB || (answered > MAX_ANSWER_MB * MIB && !has_ended) {
                return (passed, Some(Refusal::TooLarge));
            }
            let Some(body) = rest.get(..length - 4) else {
                break;
            };
            match kind {
                // What the columns of the rows that follow are.
                b'T' => self.columns = Columns::of(body),
                // A row. The driver keeps what it says of a type once the answer has ended.
                b'D' => self.note(body),
                _ => {}
            }
            if self.is_too_deep {
                return (passed, Some(Refusal::TooDeep));
            }
            passed += 1 + length;
            self.answered = if has_ended { 0 } else { answered };
        }
        (passed, None)
    }

    /// Keeps what a row tells of a type, if it does.
    fn note(&mut self, row: &[u8]) {
        let Some(columns) = &self.columns else {
            return;
        };
        let values = values(row);
        let told = |columns: &[usize]| {
            let values = columns.iter().filter_map(|column| values.get(*column));
            values.copied().collect::<Vec<_>>()
        };
        let mut parts: Vec<u32> = told(&columns.parts)
            .into_iter()
            .filter_map(number)
            .collect();
        for record in told(&columns.attributes).into_iter().flat_map(items) {
            // Its name, and the number of its type.
            parts.extend(items(&record).get(1).and_then(|kind| number(kind)));
        }
        for own in told(&columns.own).into_iter().filter_map(number) {
            for part in &parts {
                self.made_into.entry(*part).or_default().push(own);
            }
            let below = parts.iter().filter_map(|part| self.levels.get(part));
            self.raise(own, 1 + below.max().copied().unwrap_or(0));
        }
    }

    /// Notes that the type `own` is `levels` deep, and so each made of it one more.
    fn raise(&mut self, own: u32, mut levels: usize) {
        let mut raised = vec![own];
        while !raised.is_empty() && levels <= MAX_LEVELS {
            let mut above = Vec::new();
            for own in raised {
                let known = self.levels.entry(own).or_default();
                if *known < levels {
                    *known = levels;
                    above.extend(self.made_into.get(&own).into_iter().flatten());
                }
            }
            raised = above;
            levels += 1;
        }
        self.is_too_deep |= !raised.is_empty();
    }
}

/// Where a row that describes a type, as the driver asks for it, has the type's own number and
/// those of the types it is made of.
#[derive(Debug, Default)]
struct Columns {
    own: Vec<usize>,
    /// Each the number of another type.
    parts: Vec<usize>,
    /// Each a list of what a record holds: a name and the number of its type.
    attributes: Vec<usize>,
}

impl Columns {
    /// The columns of the rows a message announces, if the driver takes the rows for types.
    fn of(announced: &[u8]) -> Option<Self> {
        let mut columns = Self::default();
        // After how many they are, each one's name, up to a zero.
        let mut rest = announced.get(2..)?;
        let mut column = 0;
        while let Some(end) = rest.iter().position(|byte| *byte == 0) {
            match rest.get(..end)? {
                b"oid" => columns.own.push(column),
                b"typelem" | b"typbasetype" | b"rngsubtype" => columns.parts.push(column),
                b"record_attributes" => columns.attributes.push(column),
                _ => {}
            }
            // Behind the name, its table and its type, which nobody looks at.
            rest = rest.get(end + 19..).unwrap_or_default();
            column += 1;
        }
        // The last is the driver's own name for a column, and it takes no row without it.
        (!columns.attributes.is_empty()).then_some(columns)
    }
}

/// The values of a row, as far as they are there; one that is missing is empty.
fn values(row: &[u8]) -> Vec<&[u8]> {
    let mut values = Vec::new();
    // After how many they are, each behind its length.
    let mut rest = row.get(2..).unwrap_or_default();
    while let Some((length, behind)) = rest.split_first_chunk::<4>() {
        let length = usize::try_from(i32::from_be_bytes(*length)).unwrap_or(0);
        let (value, next) = behind.split_at(length.min(behind.len()));
        values.push(value);
        rest = next;
    }
    values
}

/// The number a value is.
fn number(value: &[u8]) -> Option<u32> {
    std::str::from_utf8(value).ok()?.parse().ok()
}

/// What stands in a list or in a record, `{"(price,16385)","(\"in stock\",16)"}`, as the driver takes
/// it apart: whatever sign is at the beginning and at the end is no part of it.
fn items(text: &[u8]) -> Vec<Vec<u8>> {
    let end = text.len().saturating_sub(1);
    let mut items = Vec::new();
    let mut item = Vec::new();
    let (mut is_quoted, mut is_escaped) = (false, false);
    for byte in text.get(1..end).unwrap_or_default() {
        match byte {
            _ if is_escaped => {
                item.push(*byte);
                is_escaped = false;
            }
            b'\\' => is_escaped = true,
            b'"' => is_quoted = !is_quoted,
            b',' if !is_quoted => items.push(std::mem::take(&mut item)),
            _ => item.push(*byte),
        }
    }
    items.push(item);
    items
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A message of the server's.
    fn message(kind: u8, body: &[u8]) -> Vec<u8> {
        let length = u32::try_from(body.len() + 4).unwrap_or(u32::MAX);
        [&[kind], length.to_be_bytes().as_slice(), body].concat()
    }

    /// The message that announces rows of `columns`.
    fn announced(columns: &[&str]) -> Vec<u8> {
        let mut body = u16::try_from(columns.len())
            .unwrap_or(0)
            .to_be_bytes()
            .to_vec();
        for column in columns {
            body.extend_from_slice(column.as_bytes());
            body.extend_from_slice(&[0; 19]);
        }
        message(b'T', &body)
    }

    /// The message of a row, `None` a value that is missing.
    fn row(values: &[Option<&str>]) -> Vec<u8> {
        let mut body = u16::try_from(values.len())
            .unwrap_or(0)
            .to_be_bytes()
            .to_vec();
        for value in values {
            let length = value.map_or(-1, |value| i32::try_from(value.len()).unwrap_or(-1));
            body.extend_from_slice(&length.to_be_bytes());
            body.extend_from_slice(value.unwrap_or_default().as_bytes());
        }
        message(b'D', &body)
    }

    const COLUMNS: [&str; 5] = [
        "oid",
        "typelem",
        "typbasetype",
        "rngsubtype",
        "record_attributes",
    ];

    /// What a server answers that describes `types`: each one's number, and the column (of
    /// [`COLUMNS`]) and the value that say what it is made of.
    fn answer(types: impl IntoIterator<Item = (u32, usize, String)>) -> Vec<u8> {
        let mut answer = announced(&COLUMNS);
        for (own, column, part) in types {
            let own = own.to_string();
            let mut values = [Some(own.as_str()), None, None, None, Some("{}")];
            values[column] = Some(&part);
            answer.extend(row(&values));
        }
        answer.extend(message(b'C', b"SELECT\0"));
        answer.extend(message(b'Z', b"I"));
        answer
    }

    /// `levels` types, each made of the one before, in all the ways a type is made of another.
    fn chain(levels: u32) -> Vec<(u32, usize, String)> {
        let type_at = |level: u32| {
            let part = 20_000 + level - 1;
            let (column, told) = match level % 4 {
                0 => (1, part.to_string()),
                1 => (2, part.to_string()),
                2 => (3, part.to_string()),
                _ => (
                    4,
                    format!(r#"{{"(price,25)","(\"in \\\\ stock\",{part})"}}"#),
                ),
            };
            (20_000 + level, column, told)
        };
        (1..=levels).map(type_at).collect()
    }

    /// How a connection goes over which these answers come.
    fn told(answers: &[Vec<u8>]) -> Option<Refusal> {
        let mut types = Types::default();
        answers.iter().find_map(|answer| {
            let (passed, refusal) = types.pass(answer);
            assert_eq!(refusal.is_none(), passed == answer.len());
            refusal
        })
    }

    #[test]
    fn types_as_deep_as_the_limit_pass_and_no_deeper() {
        let hundred = chain(100);
        assert_eq!(told(&[answer(hundred.clone())]), None);
        assert_eq!(told(&[answer(chain(101))]), Some(Refusal::TooDeep));
        assert_eq!(told(&[answer(chain(100_000))]), Some(Refusal::TooDeep));
        // From the outermost to the innermost, as a server may as well tell them.
        assert_eq!(told(&[answer(hundred.into_iter().rev())]), None);
        assert_eq!(
            told(&[answer(chain(101).into_iter().rev())]),
            Some(Refusal::TooDeep)
        );
    }

    /// The driver keeps what it was told for as long as it is connected.
    #[test]
    fn types_told_in_several_answers_are_counted_together() {
        let types = chain(150);
        let (inner, outer) = types.split_at(75);
        let (inner, outer) = (answer(inner.to_vec()), answer(outer.to_vec()));
        assert_eq!(told(std::slice::from_ref(&inner)), None);
        assert_eq!(told(std::slice::from_ref(&outer)), None);
        assert_eq!(
            told(&[inner.clone(), outer.clone()]),
            Some(Refusal::TooDeep)
        );
        assert_eq!(told(&[outer, inner]), Some(Refusal::TooDeep));
    }

    #[test]
    fn a_type_told_twice_is_as_deep_as_either_says() {
        let mut types = chain(101);
        types.extend((1..=101).map(|level| (20_000 + level, 2, "25".to_string())));
        assert_eq!(told(&[answer(types.clone())]), Some(Refusal::TooDeep));
        types.reverse();
        assert_eq!(told(&[answer(types)]), Some(Refusal::TooDeep));
    }

    #[test]
    fn a_type_made_of_itself_is_refused() {
        let circle = |types: &[(u32, u32)]| {
            let types = types.iter();
            answer(types.map(|(own, part)| (*own, 2, part.to_string())))
        };
        assert_eq!(told(&[circle(&[(7, 7)])]), Some(Refusal::TooDeep));
        assert_eq!(
            told(&[circle(&[(7, 8), (8, 9), (9, 7), (10, 7)])]),
            Some(Refusal::TooDeep)
        );
    }

    #[test]
    fn many_types_of_a_few_levels_pass() {
        // A thousand lists of a thousand names, and a table that has a column of each.
        let names = (1..=1_000).map(|name| (30_000 + name, 2, "25".to_string()));
        let lists = (1..=1_000).map(|name| (40_000 + name, 1, (30_000 + name).to_string()));
        let columns: Vec<String> = (1..=1_000)
            .map(|name| format!(r#""(name_{name},{})""#, 40_000 + name))
            .collect();
        let table = [(50_000, 4, format!("{{{}}}", columns.join(",")))];
        assert_eq!(told(&[answer(names.chain(lists).chain(table))]), None);
    }

    /// The driver takes away the signs around a list and a record without looking at them.
    #[test]
    fn a_type_is_read_as_the_driver_reads_it_whatever_ends_its_text() {
        let told_as = |text: fn(u32) -> String| {
            let types = (1..=101).map(|level| (20_000 + level, 4, text(20_000 + level - 1)));
            told(&[answer(types)])
        };
        let texts: [fn(u32) -> String; 4] = [
            |part| format!(r#"{{"(price,{part})"}}"#),
            |part| format!(r#"{{"(price,{part}0"}}"#),
            |part| format!(r"{{(price\,{part}00"),
            |part| format!(r#"1"2""price"\,"\{part}"3"4"#),
        ];
        for text in texts {
            assert_eq!(told_as(text), Some(Refusal::TooDeep), "{}", text(20_000));
        }
        // A name is no number of a type, whatever it is.
        assert_eq!(told_as(|part| format!(r#"{{"({part},25)"}}"#)), None);
    }

    /// Rows that are not the driver's answer about types are nobody's business here.
    #[test]
    fn a_statement_of_a_customers_passes_whatever_its_columns_are_named() {
        let mut rows = announced(&["oid", "typelem"]);
        for id in 1..=1_000 {
            let (id, parent) = (id.to_string(), (id - 1).to_string());
            rows.extend(row(&[Some(&id), Some(&parent)]));
        }
        rows.extend(message(b'Z', b"I"));
        assert_eq!(told(&[rows]), None);
    }

    /// Those known already are not gone through again for each, which would take minutes.
    #[test]
    fn a_hundred_thousand_types_told_one_answer_at_a_time_pass() {
        let mut types = Types::default();
        for name in 1..=100_000 {
            let answer = answer([(30_000 + name, 2, "25".to_string())]);
            assert_eq!(types.pass(&answer), (answer.len(), None));
        }
    }

    /// What is there as a whole goes on; the rest waits for more.
    #[test]
    fn a_message_goes_on_once_all_of_it_came() {
        let answer = answer(chain(3));
        let mut types = Types::default();
        let mut waiting = Vec::new();
        let mut passed = Vec::new();
        for byte in &answer {
            waiting.push(*byte);
            let (length, refusal) = types.pass(&waiting);
            assert_eq!(refusal, None);
            passed.extend(waiting.drain(..length));
        }
        assert_eq!(passed, answer);
        assert!(waiting.is_empty());
    }

    #[test]
    fn a_message_of_an_impossible_length_is_refused() {
        for length in [0, 3, u32::MAX] {
            let mut received = message(b'S', b"TimeZone\0UTC\0");
            let before = received.len();
            received.push(b'D');
            received.extend_from_slice(&length.to_be_bytes());
            let passed = Types::default().pass(&received);
            assert_eq!(passed, (before, Some(Refusal::Unreadable)), "{length}");
        }
    }

    #[test]
    fn a_row_and_an_answer_go_on_up_to_a_size() {
        let mut types = Types::default();
        // The length a row says it has is enough to refuse it.
        for (bytes, refusal) in [(0, None), (1, Some(Refusal::TooLarge))] {
            let length = u32::try_from(MAX_ROW_MB * MIB + bytes).unwrap_or(u32::MAX);
            let begun = [&b"D"[..], &length.to_be_bytes()].concat();
            assert_eq!(types.pass(&begun), (0, refusal));
        }
        let ready = message(b'Z', b"I");
        // 1 MB with its kind and its length.
        let row = message(b'D', &vec![0; MIB - 5]);
        for _ in 0..2 {
            for _ in 0..MAX_ANSWER_MB {
                assert_eq!(types.pass(&row), (MIB, None));
            }
            assert_eq!(types.pass(&row), (0, Some(Refusal::TooLarge)));
            // Each answer counts by itself.
            assert_eq!(types.pass(&ready), (ready.len(), None));
        }
    }

    /// Whatever stands in a message that tells of types, it is looked through to its end.
    #[test]
    fn messages_cut_short_are_looked_at_as_far_as_they_go() {
        let whole = answer(chain(3));
        let mut types = Types::default();
        for end in 0..whole.len() {
            for kind in *b"TDZ" {
                let body = whole.get(5..end).unwrap_or_default();
                assert_eq!(types.pass(&message(kind, body)).1, None);
            }
        }
    }
}
