//! `Intl.Segmenter`: the characters, words and sentences of a text.

use icu_properties::props::WordBreak;
use icu_properties::CodePointMapData;
use icu_segmenter::options::{SentenceBreakInvariantOptions, WordBreakInvariantOptions};
use icu_segmenter::{GraphemeClusterSegmenter, SentenceSegmenter, WordSegmenter};

use crate::locale::{requested, resolve, Locale};
use crate::options::Options;
use crate::value::{Error, Value};

const SERVICE: &str = "Intl.Segmenter";

#[derive(Debug)]
pub(crate) struct Segmenter {
    locale: Locale,
    granularity: &'static str,
}

/// A piece of a text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Segment<'a> {
    /// The piece.
    pub text: &'a str,
    /// Where it begins, counted in UTF-16.
    pub index: usize,
    /// Whether it is a word or a number. Known only where the text is cut into words.
    pub is_word_like: Option<bool>,
}

/// The pieces of a text, cut one by one.
pub type Segments<'a> = Box<dyn Iterator<Item = Segment<'a>> + 'a>;

/// Where the pieces of a text end.
type Ends<'a> = Box<dyn Iterator<Item = usize> + 'a>;

impl Segmenter {
    pub(crate) fn new(locales: &Value, options: &Value) -> Result<Segmenter, Error> {
        let requested = requested(locales)?;
        let options = Options::object(SERVICE, options)?;
        options.check_matcher()?;
        let granularity = options
            .one_of("granularity", &["grapheme", "word", "sentence"])?
            .unwrap_or("grapheme");
        Ok(Segmenter {
            locale: resolve("Segmenter", &requested).without_settings(),
            granularity,
        })
    }

    pub(crate) fn resolved(&self) -> Value {
        Value::object(vec![
            ("locale", Value::text(self.locale.tag())),
            ("granularity", Value::text(self.granularity)),
        ])
    }

    pub(crate) fn segments<'a>(&self, text: &'a str) -> Segments<'a> {
        let has_words = self.granularity == "word";
        let ends: Ends<'a> = match self.granularity {
            "word" => word_ends(text),
            "sentence" => Box::new(
                SentenceSegmenter::new(SentenceBreakInvariantOptions::default()).segment_str(text),
            ),
            _ => Box::new(GraphemeClusterSegmenter::new().segment_str(text)),
        };
        let (mut start, mut index) = (0, 0);
        Box::new(ends.filter_map(move |end| {
            let piece = text.get(start..end).filter(|piece| !piece.is_empty())?;
            let segment = Segment {
                text: piece,
                index,
                is_word_like: has_words.then(|| is_word_like(piece)),
            };
            index += piece.encode_utf16().count();
            start = end;
            Some(segment)
        }))
    }
}

/// Where the words of a text end. ICU sets words of Korean syllables apart from the letters and
/// digits next to them, which Unicode's rule does not.
fn word_ends(text: &str) -> Ends<'_> {
    let mut start = 0;
    let stretches = std::iter::from_fn(move || {
        let rest = text.get(start..).filter(|rest| !rest.is_empty())?;
        let from = start;
        let is_korean = rest.starts_with(is_syllable);
        start += if is_korean {
            korean_word(rest)
        } else {
            rest.find(is_syllable).unwrap_or(rest.len())
        };
        Some((from, start, is_korean))
    });
    Box::new(
        stretches.flat_map(move |(from, until, is_korean)| -> Ends<'_> {
            if is_korean {
                return Box::new(std::iter::once(until));
            }
            let ends = WordSegmenter::new_auto(WordBreakInvariantOptions::default())
                .segment_str(text.get(from..until).unwrap_or_default());
            Box::new(ends.map(move |end| from + end))
        }),
    )
}

/// The length of the Korean word a text begins with, with the marks behind it.
fn korean_word(text: &str) -> usize {
    let end = text
        .find(|letter| !is_syllable(letter))
        .unwrap_or(text.len());
    text.char_indices()
        .skip_while(|(at, _)| *at < end)
        .find(|(_, letter)| !is_mark(kind_of(*letter)))
        .map_or(text.len(), |(at, _)| at)
}

fn is_syllable(letter: char) -> bool {
    matches!(letter, '\u{ac00}'..='\u{d7a3}')
}

fn kind_of(letter: char) -> WordBreak {
    CodePointMapData::<WordBreak>::new().get(letter)
}

/// Whether a letter only belongs to the one before it: an accent, a sign that joins two.
fn is_mark(kind: WordBreak) -> bool {
    matches!(kind, WordBreak::Extend | WordBreak::Format | WordBreak::ZWJ)
}

/// Whether ICU calls a piece a word or a number: its last letter says so.
fn is_word_like(piece: &str) -> bool {
    let mut letters = piece
        .chars()
        .rev()
        .map(|letter| (letter, kind_of(letter)))
        .filter(|(_, kind)| !is_mark(*kind));
    let Some((last, kind)) = letters.next() else {
        return false;
    };
    match kind {
        // A Korean syllable with a mark is none, nor is the sign that repeats a Chinese one.
        WordBreak::ALetter if is_syllable(last) => piece.ends_with(is_syllable),
        WordBreak::ALetter => !matches!(last, '\u{3005}' | '\u{303b}'),
        WordBreak::Numeric | WordBreak::HebrewLetter | WordBreak::Katakana => true,
        // "_" is none, "a_" and "__" are.
        WordBreak::ExtendNumLet => letters.next().is_some(),
        WordBreak::SingleQuote => letters
            .next()
            .is_some_and(|(_, kind)| kind == WordBreak::HebrewLetter),
        // Chinese, Thai and the others that are written without spaces.
        _ => last.is_alphabetic(),
    }
}
