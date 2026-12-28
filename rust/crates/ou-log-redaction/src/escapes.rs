//! The escapes of a text, read as the characters they stand for, and where each is written.
//!
//! An address, JSON, a script and a page each write some characters as an escape and leave the
//! others, and no two writers choose the same ones. So a text is read with every escape of one
//! kind or of all kinds turned into its character, one level at a time ([`readings`]). A place
//! found in what was read is then found in the text by reading it once more ([`written`]): no
//! list of the escapes is kept, of which a page can hold millions.
//!
//! What is read here is folded ([`folded`]), and so is what an escape stands for.

use std::collections::HashMap;
use std::iter;
use std::ops::Range;
use std::sync::LazyLock;

/// The sign that each kind of escape starts with: that of an address, of a script and JSON, and
/// of a page.
const KINDS: [char; 3] = ['%', '\\', '&'];

/// The most digits of a character's number that are read: some write zeros before it.
const MOST_DIGITS: usize = 8;

/// The letters of the longest name of a character that is read.
const NAME_LETTERS: usize = 7;

/// HTML's names of the letters and signs from U+00A0 to U+00DF, in their order. In small letters,
/// as a folded text has them: a capital letter's name is then the small one's, and it is folded
/// into that one too.
const LATIN_NAMES: &str = "nbsp iexcl cent pound curren yen brvbar sect uml copy ordf laquo not \
     shy reg macr deg plusmn sup2 sup3 acute micro para middot cedil sup1 ordm raquo frac14 \
     frac12 frac34 iquest agrave aacute acirc atilde auml aring aelig ccedil egrave eacute ecirc \
     euml igrave iacute icirc iuml eth ntilde ograve oacute ocirc otilde ouml times oslash ugrave \
     uacute ucirc uuml yacute thorn szlig";

/// The names of the Greek letters from U+03B1 to U+03C9, in their order.
const GREEK_NAMES: &str = "alpha beta gamma delta epsilon zeta eta theta iota kappa lambda mu nu \
     xi omicron pi rho sigmaf sigma tau upsilon phi chi psi omega";

/// The names of the signs a keyboard writes.
const SIGN_NAMES: &[(&str, char)] = &[
    ("tab", '\t'),
    ("newline", '\n'),
    ("excl", '!'),
    ("quot", '"'),
    ("num", '#'),
    ("dollar", '$'),
    ("percnt", '%'),
    ("amp", '&'),
    ("apos", '\''),
    ("lpar", '('),
    ("rpar", ')'),
    ("ast", '*'),
    ("plus", '+'),
    ("comma", ','),
    ("period", '.'),
    ("sol", '/'),
    ("colon", ':'),
    ("semi", ';'),
    ("lt", '<'),
    ("equals", '='),
    ("gt", '>'),
    ("quest", '?'),
    ("commat", '@'),
    ("lsqb", '['),
    ("lbrack", '['),
    ("bsol", '\\'),
    ("rsqb", ']'),
    ("rbrack", ']'),
    ("hat", '^'),
    ("lowbar", '_'),
    ("grave", '`'),
    ("lcub", '{'),
    ("lbrace", '{'),
    ("verbar", '|'),
    ("vert", '|'),
    ("rcub", '}'),
    ("rbrace", '}'),
    ("divide", '÷'),
    ("yuml", 'ÿ'),
    ("oelig", 'œ'),
    ("scaron", 'š'),
    ("euro", '€'),
    ("ndash", '–'),
    ("mdash", '—'),
    ("lsquo", '‘'),
    ("rsquo", '’'),
    ("sbquo", '‚'),
    ("ldquo", '“'),
    ("rdquo", '”'),
    ("bdquo", '„'),
    ("lsaquo", '‹'),
    ("rsaquo", '›'),
    ("hellip", '…'),
    ("bull", '•'),
    ("trade", '™'),
    ("permil", '‰'),
];

/// The characters by their names.
static NAMED: LazyLock<HashMap<&str, char>> = LazyLock::new(|| {
    let latin = LATIN_NAMES.split_whitespace().zip('\u{a0}'..);
    let greek = GREEK_NAMES.split_whitespace().zip('α'..);
    latin
        .chain(greek)
        .chain(SIGN_NAMES.iter().copied())
        .collect()
});

/// A character as a value is looked for: in lower case, in which a parser writes a host, and a
/// space as the `+` a form writes for it. One whose lower case is two characters is kept.
pub(crate) fn folded(character: char) -> char {
    match character {
        // A page writes the second for a space that is to stay.
        ' ' | '\u{a0}' => '+',
        // What a sigma is in lower case at the end of a word.
        'ς' => 'σ',
        _ => {
            let mut lower = character.to_lowercase();
            match (lower.next(), lower.next()) {
                (Some(only), None) => only,
                _ => character,
            }
        }
    }
}

/// A stretch of a text, and what it is read as.
pub(crate) struct Part {
    written: Range<usize>,
    /// The character it is read as. None for a stretch that is read as it is written.
    character: Option<char>,
}

impl Part {
    /// How long it is as it is read.
    fn read_length(&self) -> usize {
        self.character.map_or(self.written.len(), char::len_utf8)
    }

    /// Where a place that starts `at` bytes into what was read starts in the text. What is read
    /// as one character is never cut.
    fn start_of(&self, at: usize) -> usize {
        match self.character {
            Some(_) => self.written.start,
            None => self.written.start + at,
        }
    }

    /// Where a place that ends `at` bytes into what was read ends in the text.
    fn end_of(&self, at: usize) -> usize {
        match self.character {
            Some(_) => self.written.end,
            None => self.written.start + at,
        }
    }
}

/// The characters of a text, each read folded.
pub(crate) fn characters(text: &str) -> impl Iterator<Item = Part> + '_ {
    text.char_indices().map(|(at, character)| Part {
        written: at..at + character.len_utf8(),
        character: Some(folded(character)),
    })
}

/// The escapes of these `kinds` in a text, each read as its character, and what stands between
/// them.
pub(crate) fn escapes<'t>(text: &'t str, kinds: &'t [char]) -> impl Iterator<Item = Part> + 't {
    Escapes {
        text,
        kinds,
        at: 0,
        next: None,
    }
}

struct Escapes<'t> {
    text: &'t str,
    kinds: &'t [char],
    at: usize,
    /// The escape after the stretch that was given last.
    next: Option<Part>,
}

impl Iterator for Escapes<'_> {
    type Item = Part;

    fn next(&mut self) -> Option<Part> {
        if let Some(escape) = self.next.take() {
            return Some(escape);
        }
        let start = self.at;
        let mut from = start;
        while let Some(found) = self.text.get(from..).and_then(|rest| rest.find(self.kinds)) {
            let at = from + found;
            let read = self.text.get(at..).and_then(read_escape);
            let Some((character, length)) = read else {
                from = at + 1;
                continue;
            };
            self.at = at + length;
            let escape = Part {
                written: at..self.at,
                character: Some(folded(character)),
            };
            if at == start {
                return Some(escape);
            }
            self.next = Some(escape);
            return Some(Part {
                written: start..at,
                character: None,
            });
        }
        self.at = self.text.len();
        (start < self.at).then_some(Part {
            written: start..self.at,
            character: None,
        })
    }
}

/// `text` as its parts are read.
pub(crate) fn read(text: &str, parts: impl Iterator<Item = Part>) -> String {
    let mut read = String::with_capacity(text.len());
    for part in parts {
        match part.character {
            Some(character) => read.push(character),
            None => read.push_str(text.get(part.written).unwrap_or_default()),
        }
    }
    read
}

/// What `text` says with its escapes read, and which kinds were: all of them, and each kind
/// alone. Nothing for a text without an escape, and none twice.
///
/// Read all at once, two levels of escapes can run into each other. A script writes `\&` as
/// `\x5c\u{26}`, and a page may write a `&#x7D;` for its `}`. All at once that is `\\u{26}`.
pub(crate) fn readings(text: &str) -> Vec<(&'static [char], String)> {
    let mut readings: Vec<(&[char], String)> = Vec::new();
    for kinds in iter::once(&KINDS[..]).chain(KINDS.chunks(1)) {
        let read = unescaped(text, kinds);
        let read = read.filter(|read| readings.iter().all(|(_, known)| known != read));
        readings.extend(read.map(|read| (kinds, read)));
    }
    readings
}

/// `text` with each of its escapes of these `kinds` read. None when it holds none.
fn unescaped(text: &str, kinds: &[char]) -> Option<String> {
    if !text.contains(kinds) {
        return None;
    }
    let read = read(text, escapes(text, kinds));
    // An escape is longer than its character.
    (read.len() < text.len()).then_some(read)
}

/// Where `places` of what was read are written in the text it was read from by `parts`. They are
/// in order and apart, before and after.
pub(crate) fn written(
    parts: impl Iterator<Item = Part>,
    places: &[Range<usize>],
) -> Vec<Range<usize>> {
    let mut written = Vec::with_capacity(places.len());
    let mut places = places.iter().peekable();
    // Where the place starts that began in a part before this one.
    let mut open = None;
    let mut start = 0;
    for part in parts {
        let end = start + part.read_length();
        while let Some(place) = places.peek().filter(|place| place.start < end) {
            let from = open.unwrap_or_else(|| part.start_of(place.start - start));
            if place.end > end {
                open = Some(from);
                break;
            }
            written.push(from..part.end_of(place.end - start));
            open = None;
            places.next();
        }
        if places.peek().is_none() {
            break;
        }
        start = end;
    }
    written
}

/// Widens `places` of a text, which are in order and apart, to the whole of each of its escapes
/// that one of them cuts.
pub(crate) fn widen(text: &str, places: &mut [Range<usize>]) {
    if places.is_empty() {
        return;
    }
    let mut first = 0;
    for escape in escapes(text, &KINDS).filter(|part| part.character.is_some()) {
        let escape = escape.written;
        while places
            .get(first)
            .is_some_and(|place| place.end <= escape.start)
        {
            first += 1;
        }
        let cut = places.iter_mut().skip(first);
        for place in cut.take_while(|place| place.start < escape.end) {
            place.start = place.start.min(escape.start);
            place.end = place.end.max(escape.end);
        }
    }
}

/// The character the escape at the start of `text` stands for, and how long the escape is. None
/// when no escape stands there.
fn read_escape(text: &str) -> Option<(char, usize)> {
    match text.as_bytes() {
        [b'%', b'u', ..] => by_number(text, |text| marked(text, "%u", 4)),
        [b'%', ..] => by_bytes(text, "%"),
        [b'&', b'#', b'x', ..] => by_number(text, |text| enclosed(text, "&#x", 16, ';')),
        [b'&', b'#', ..] => by_number(text, |text| enclosed(text, "&#", 10, ';')),
        [b'&', ..] => by_name(text),
        [b'\\', b'x', ..] => by_bytes(text, "\\x"),
        [b'\\', b'u', b'{', ..] => by_number(text, |text| enclosed(text, "\\u{", 16, '}')),
        [b'\\', b'u', ..] => {
            // Python and Go write a character above U+FFFF as `\U0001f600`: eight digits after a
            // capital letter, which is folded.
            let long = marked(text, "\\u", 8).filter(|(number, _)| *number > 0xffff);
            let long = long.and_then(|(number, length)| Some((char::from_u32(number)?, length)));
            long.or_else(|| by_number(text, |text| marked(text, "\\u", 4)))
        }
        [b'\\', letter, ..] => {
            let character = match letter {
                b'b' => '\u{8}',
                b'f' => '\u{c}',
                b'n' => '\n',
                b'r' => '\r',
                b't' => '\t',
                b'v' => '\u{b}',
                b'0' => '\0',
                // JSON has it before a quote, a slash and itself. A script, a shell and a pattern
                // have it before any sign.
                sign if sign.is_ascii_punctuation() => char::from(*sign),
                _ => return None,
            };
            Some((character, 2))
        }
        _ => None,
    }
}

/// The number `text` starts with, of `most` digits of `radix` or fewer, and how many it has.
fn digits(text: &str, radix: u32, most: usize) -> (u32, usize) {
    let digits = text.chars().map_while(|digit| digit.to_digit(radix));
    digits
        .take(most.min(MOST_DIGITS))
        .fold((0, 0), |(number, count), digit| {
            (number * radix + digit, count + 1)
        })
}

/// The number in the `count` digits after `mark`, and how long both are: `\u00e9`.
fn marked(text: &str, mark: &str, count: usize) -> Option<(u32, usize)> {
    let (number, found) = digits(text.strip_prefix(mark)?, 16, count);
    (found == count).then_some((number, mark.len() + count))
}

/// The number between `open` and `close`, and how long all of it is: `&#233;`, `\u{e9}`.
fn enclosed(text: &str, open: &str, radix: u32, close: char) -> Option<(u32, usize)> {
    let (number, found) = digits(text.strip_prefix(open)?, radix, MOST_DIGITS);
    let end = open.len() + found;
    let is_closed = text.get(end..)?.starts_with(close);
    (found > 0 && is_closed).then_some((number, end + 1))
}

/// The character `text` starts with by its name in HTML, and how long that is: `&eacute;`.
fn by_name(text: &str) -> Option<(char, usize)> {
    let letters = text.bytes().skip(1).take(NAME_LETTERS);
    let end = 1 + letters.take_while(u8::is_ascii_alphanumeric).count();
    let character = NAMED.get(text.get(1..end)?)?;
    text.get(end..)?
        .starts_with(';')
        .then_some((*character, end + 1))
}

/// The character whose number `read` finds at the start of `text`, and how long its escape is.
///
/// One above U+FFFF may be written as the two halves UTF-16 has for it, an escape each
/// (`\ud83d\ude00`). A half alone is no character: it is read as the one that says so.
fn by_number(text: &str, read: impl Fn(&str) -> Option<(u32, usize)>) -> Option<(char, usize)> {
    let (first, length) = read(text)?;
    if let Some(character) = char::from_u32(first) {
        return Some((character, length));
    }
    // Past the last character there is.
    let first = u16::try_from(first).ok()?;
    let whole = text
        .get(length..)
        .and_then(read)
        .and_then(|(second, more)| {
            let halves = [first, u16::try_from(second).ok()?];
            let character = char::decode_utf16(halves).next()?.ok()?;
            Some((character, length + more))
        });
    Some(whole.unwrap_or((char::REPLACEMENT_CHARACTER, length)))
}

/// The character whose bytes stand at the start of `text`, each as two digits after `mark`, and
/// how long they are: `%c3%a9`, `\xc3\xa9`. A byte that is no UTF-8 is a Latin-1 character, as
/// scripts and older systems write one: `\xe9`.
fn by_bytes(text: &str, mark: &str) -> Option<(char, usize)> {
    let each = mark.len() + 2;
    let byte = |nth: usize| {
        let (byte, _) = marked(text.get(nth * each..)?, mark, 2)?;
        u8::try_from(byte).ok()
    };
    let first = byte(0)?;
    let count = match first {
        0xc2..=0xdf => 2,
        0xe0..=0xef => 3,
        0xf0..=0xf4 => 4,
        _ => 1,
    };
    let bytes: Option<Vec<u8>> = (0..count).map(byte).collect();
    let character = bytes
        .as_deref()
        .and_then(|bytes| std::str::from_utf8(bytes).ok())
        .and_then(|character| character.chars().next());
    Some(match character {
        Some(character) => (character, count * each),
        None => (char::from(first), each),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `text` with its escapes read, as it is when it holds none.
    fn read_once(text: &str) -> String {
        let folded = read(text, characters(text));
        unescaped(&folded, &KINDS).unwrap_or(folded)
    }

    #[test]
    fn each_kind_of_escape_is_read_as_its_character() {
        for (text, expected) in [
            // An address: UTF-8, a byte that is none, and JavaScript's old `escape`.
            ("a%20b%2Fc%c3%A9", "a+b/cé"),
            ("caf%E9!", "café!"),
            ("%F0%9F%98%80", "😀"),
            ("%u65E5%uD83D%uDE00", "日😀"),
            // JSON and JavaScript.
            (r#"\"\\\/\'\`"#, "\"\\/'`"),
            (r"\b\f\n\r\t\v\0", "\u{8}\u{c}\n\r\t\u{b}\0"),
            (r"\u00E9\u{e9}\xe9\x41", "éééa"),
            (r"\ud83d\ude00\u{1F600}\U0001F600", "😀😀😀"),
            // A shell and a pattern write it before any sign, C and Python write bytes.
            (r"p\@ss\ w\.d\%\&", "p@ss+w.d%&"),
            (r"\xc3\xa9", "é"),
            // HTML, by name and by number.
            ("&lt;&amp;&quot;&apos;&nbsp;", "<&\"'+"),
            ("&Eacute;&szlig;&euro;&Omega;&Tab;", "éß€ω\t"),
            ("&#38;&#x26;&#X26;&#0038;&#55357;&#56832;", "&&&&😀"),
        ] {
            assert_eq!(read_once(text), expected, "{text}");
        }
    }

    #[test]
    fn what_is_no_escape_is_read_as_it_is() {
        for text in [
            "100%",
            "50%+off",
            "%zz%2",
            r"\q\",
            r"\u00e\x4",
            r"\u{}\u{1234567}\u{110000}\u{e9",
            "&;&nosuch;&amp&#;&#x;&#9999999;&#12",
            "a&b=c",
        ] {
            assert_eq!(read_once(text), text, "{text}");
        }
        // Half of a character above U+FFFF.
        assert_eq!(read_once(r"\ud83dx"), "\u{fffd}x");
    }

    #[test]
    fn a_text_is_read_with_all_kinds_of_escapes_and_with_each_alone() {
        let read = |text: &str| -> Vec<String> {
            let readings = readings(text).into_iter();
            readings.map(|(_, read)| read).collect()
        };
        assert_eq!(
            read(r"%21\x21&#33;\%21"),
            [r"!!!%21", r"!\x21&#33;\!", r"%21!&#33;%21", r"%21\x21!\%21"]
        );
        // One kind alone, though another's sign stands there too.
        assert_eq!(read("100% &lt;b&gt;"), ["100% <b>"]);
        assert_eq!(read("100% of a&b"), [""; 0]);
    }

    #[test]
    fn the_names_are_those_html_has() {
        for (name, character) in [
            ("nbsp", '\u{a0}'),
            ("frac34", '¾'),
            ("agrave", 'À'),
            ("times", '×'),
            ("szlig", 'ß'),
            ("alpha", 'α'),
            ("sigmaf", 'ς'),
            ("omega", 'ω'),
        ] {
            assert_eq!(NAMED.get(name), Some(&character), "{name}");
        }
        assert!(NAMED.keys().all(|name| name.len() <= NAME_LETTERS));
        assert_eq!(NAMED.len(), 64 + 25 + SIGN_NAMES.len());
    }

    #[test]
    fn a_place_is_found_again_where_it_is_written() {
        let text = r"k=a%20b\n&lt;c";
        let read = unescaped(text, &KINDS).unwrap_or_default();
        assert_eq!(read, "k=a+b\n<c");
        let find = |part: &str| {
            let start = read.find(part).unwrap_or_default();
            let place = start..start + part.len();
            written(escapes(text, &KINDS), &[place])
                .into_iter()
                .filter_map(|place| text.get(place))
                .collect::<Vec<_>>()
        };
        assert_eq!(find("a+b"), ["a%20b"]);
        assert_eq!(find("+"), ["%20"]);
        assert_eq!(find("b\n<"), [r"b\n&lt;"]);
        assert_eq!(find("k=a+b\n<c"), [text]);
        // Several at once, in the characters of a text that are folded into shorter ones.
        let text = "\u{212a}elvin \u{212a}";
        assert_eq!(super::read(text, characters(text)), "kelvin+k");
        assert_eq!(written(characters(text), &[0..2, 7..8]), [0..4, 9..12]);
    }

    #[test]
    fn a_place_that_cuts_an_escape_is_widened_to_all_of_it() {
        let text = r"%2fab\nc&amp;d";
        let mut places = vec![1..4, 6..8, 9..11, 12..14];
        widen(text, &mut places);
        assert_eq!(places, [0..4, 5..8, 8..13, 8..14]);
        let mut whole = vec![0..5, 13..14];
        widen(text, &mut whole);
        assert_eq!(whole, [0..5, 13..14]);
    }
}
