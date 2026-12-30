//! The ways one text is read, and where a match in each is written (Node's `TextReadings.ts`).
//!
//! A detector reads a text as it is written. One that asks also reads it with its percent-escapes
//! read (#10467), as a URL's query string reads it, a "+" for a space (#11199), with every
//! script's digits read by their values (#10960), with a number's fullwidth signs and separators
//! read as ASCII (#11115) and with the fullwidth ASCII block read as ASCII (#11385) - and each of
//! these in the others where they meet. Each reading says where each of its positions is written,
//! so a match found in it is placed on the very characters the text writes it with.
//!
//! The scanner (`text_scanner`) reads each window so, for the detectors that ask; a rule built on
//! the detectors finds its matches through [`find_detector_ranges`]. So a finding and the rule
//! that covers it read a text the same ways.
//!
//! Each reading is made the first time a detector asks for it, once a text, in one pass: in time
//! in line with the text's length.

use crate::context_words::{any_word_in, any_word_near};
use crate::detector::{Candidates, DataTypeDetector};
use crate::digit_readings::read_digits_of_every_script;
use crate::fullwidth_forms::{read_fullwidth_forms, read_fullwidth_letters};
use crate::js::{JsStr, JsString};
use crate::percent_decoded_text::PercentDecodedText;
use crate::plus_as_space_text::PlusAsSpaceText;
use std::borrow::Cow;
use std::cell::OnceCell;
use std::collections::HashSet;
use std::fmt;
use std::rc::Rc;

/// What a detector asks a text to be read in, beside the text as written.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct ReadingNeeds {
    /// With its percent-escapes read: an IP address in a URL's query string has its colons
    /// written `%3A` (#10467), an email address its "@" `%40` (#10935).
    pub percent_encoded: bool,
    /// With every script's decimal digits read as the ASCII digits of their values: a card
    /// number written in fullwidth, Arabic-Indic or Persian digits (#10960).
    pub digits_of_every_script: bool,
    /// As a URL's query string reads it: each "+" a space, its escapes read, and an escaped "+"
    /// between two characters of a value a space too (#11199).
    pub plus_as_space: bool,
    /// With a number's fullwidth signs and separators read as their ASCII characters (#11115).
    pub fullwidth_forms: bool,
    /// With the fullwidth ASCII block - letters, digits, signs and punctuation - read as ASCII
    /// (#11385): a value typed in fullwidth letters, and the words beside a value typed so.
    pub fullwidth_letters: bool,
    /// A "+" is one of the value's own characters - an email address's local part, a base64
    /// secret's - rather than a number's sign: a text a form wrote is read with its escapes
    /// alone too, so an address escaped but for its "+" is found whole (#11340).
    pub plus_as_its_own: bool,
    /// A candidate that starts or ends inside an escape's hex digits as written is taken as
    /// written, as an IP address is: `99%2001::1` may be a percent sign glued to an address as
    /// much as an escape.
    pub takes_what_is_glued_to_an_escape: bool,
}

impl ReadingNeeds {
    /// Every way a value is written (`withEveryReading`, #11340): in every script's digits, with
    /// its percent-escapes read, as a URL's query string reads it, and typed wholly in
    /// fullwidth, its letters too. Every built-in detector reads so: the same value whatever the
    /// writing, proven by the same checks.
    pub const EVERY: Self = Self {
        percent_encoded: true,
        digits_of_every_script: true,
        plus_as_space: true,
        fullwidth_forms: true,
        fullwidth_letters: true,
        plus_as_its_own: false,
        takes_what_is_glued_to_an_escape: false,
    };
}

/// What places a reading's positions on the text as written.
#[derive(Debug, Clone)]
enum Placement {
    /// One character for one.
    Same,
    Percent(Rc<PercentDecodedText>),
    Plus(Rc<PlusAsSpaceText>),
}

/// A text as a detector reads it, and where each of its positions is written.
pub struct TextReading<'t> {
    text: Cow<'t, [u16]>,
    placement: Placement,
    lower_case: OnceCell<JsString>,
    /// This reading with each script's digits read alone, then all of them together.
    digits: OnceCell<Vec<Rc<TextReading<'t>>>>,
    fullwidth_forms: OnceCell<Option<Rc<TextReading<'t>>>>,
    fullwidth_letters: OnceCell<Option<Rc<TextReading<'t>>>>,
    /// What the scanner found of its detectors' literals in this reading.
    pub(crate) holds: OnceCell<crate::text_scanner::Holds>,
    /// The same in its lower case.
    pub(crate) holds_in_lower_case: OnceCell<crate::text_scanner::Holds>,
}

impl fmt::Debug for TextReading<'_> {
    /// How long the text is, and nothing of it.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.text().fmt(formatter)
    }
}

impl<'t> TextReading<'t> {
    fn new(text: Cow<'t, [u16]>, placement: Placement) -> Self {
        Self {
            text,
            placement,
            lower_case: OnceCell::new(),
            digits: OnceCell::new(),
            fullwidth_forms: OnceCell::new(),
            fullwidth_letters: OnceCell::new(),
            holds: OnceCell::new(),
            holds_in_lower_case: OnceCell::new(),
        }
    }

    /// A reading as long as this one, placed as this one places it.
    fn beside(&self, text: Vec<u16>) -> Rc<TextReading<'t>> {
        Rc::new(Self::new(Cow::Owned(text), self.placement.clone()))
    }

    /// The text as it is read.
    pub fn text(&self) -> JsStr<'_> {
        JsStr::from(self.text.as_ref())
    }

    /// Where a position of the reading - a character's start, or its end - is written.
    pub fn to_written(&self, position: usize) -> usize {
        match &self.placement {
            Placement::Same => position,
            Placement::Percent(read) => read.to_written(position),
            Placement::Plus(read) => read.to_written(position),
        }
    }

    /// The reading in lower case, where the words around a value are looked for.
    pub fn lower_case(&self) -> JsStr<'_> {
        self.lower_case
            .get_or_init(|| self.text().to_lower_case())
            .as_js()
    }

    /// Each script's digits read alone, then all of them together (`digit_readings`).
    fn digits(&self) -> &[Rc<TextReading<'t>>] {
        self.digits.get_or_init(|| {
            read_digits_of_every_script(&self.text)
                .into_iter()
                .map(|text| self.beside(text))
                .collect()
        })
    }

    /// A number's fullwidth signs and separators read as ASCII (`fullwidth_forms`), or none when
    /// the reading holds no such form beside a digit.
    fn fullwidth_forms(&self) -> Option<&Rc<TextReading<'t>>> {
        self.fullwidth_forms
            .get_or_init(|| read_fullwidth_forms(&self.text).map(|text| self.beside(text)))
            .as_ref()
    }

    /// The fullwidth ASCII block read as ASCII (`fullwidth_forms`), or none when the reading
    /// holds no value typed in fullwidth letters.
    fn fullwidth_letters(&self) -> Option<&Rc<TextReading<'t>>> {
        self.fullwidth_letters
            .get_or_init(|| read_fullwidth_letters(&self.text).map(|text| self.beside(text)))
            .as_ref()
    }
}

/// The readings of one text, each made the first time it is asked for.
#[derive(Debug)]
pub struct TextReadings<'t> {
    written: Rc<TextReading<'t>>,
    percent_decoded: OnceCell<Option<Rc<TextReading<'t>>>>,
    /// The text as a URL's query string reads it, and whether a form wrote it.
    plus_as_space: OnceCell<Option<(Rc<TextReading<'t>>, bool)>>,
    /// A form's text with the URL inside it read as its own query string reads it (#11341).
    nested_plus_as_space: OnceCell<Option<Rc<TextReading<'t>>>>,
    is_plain_ascii: OnceCell<bool>,
}

impl<'t> TextReadings<'t> {
    /// The readings of a text.
    pub fn new(text: JsStr<'t>) -> Self {
        Self {
            written: Rc::new(TextReading::new(
                Cow::Borrowed(text.units()),
                Placement::Same,
            )),
            percent_decoded: OnceCell::new(),
            plus_as_space: OnceCell::new(),
            nested_plus_as_space: OnceCell::new(),
            is_plain_ascii: OnceCell::new(),
        }
    }

    /// The text as it is written.
    pub fn written(&self) -> &Rc<TextReading<'t>> {
        &self.written
    }

    /// Whether the text is pure ASCII with no "%" and no "+": such a text has no escape, no "+"
    /// for a space, no digit beyond ASCII and no fullwidth form, so every detector reads it as
    /// written alone.
    pub fn is_plain_ascii(&self) -> bool {
        *self.is_plain_ascii.get_or_init(|| {
            self.written
                .text
                .iter()
                .all(|unit| *unit < 0x80 && *unit != 0x25 && *unit != 0x2b)
        })
    }

    /// The text with its percent-escapes read, or none when it holds none.
    pub fn percent_decoded(&self) -> Option<&Rc<TextReading<'t>>> {
        self.percent_decoded
            .get_or_init(|| {
                let read = Rc::new(PercentDecodedText::read(self.written.text())?);
                Some(Rc::new(TextReading::new(
                    Cow::Owned(read.readable().units().to_vec()),
                    Placement::Percent(read),
                )))
            })
            .as_ref()
    }

    /// The text as a URL's query string reads it, or none when it holds no "+" a query string
    /// means a space by: then it reads as its escapes read.
    pub fn plus_as_space(&self) -> Option<&Rc<TextReading<'t>>> {
        self.plus_as_space_read().map(|(reading, _)| reading)
    }

    fn plus_as_space_read(&self) -> Option<&(Rc<TextReading<'t>>, bool)> {
        self.plus_as_space
            .get_or_init(|| {
                let read = PlusAsSpaceText::read(self.written.text())?;
                let is_form_written = read.is_form_written();
                Some((placed_by(read), is_form_written))
            })
            .as_ref()
    }

    /// Whether a form wrote the text: a "+" written in it is a space.
    fn is_form_written(&self) -> bool {
        self.plus_as_space_read()
            .is_some_and(|(_, is_form_written)| *is_form_written)
    }

    /// A text a form wrote, the URL inside it read as its own query string reads it (#11341), or
    /// none when no form wrote it or it holds no such "+".
    pub fn nested_plus_as_space(&self) -> Option<&Rc<TextReading<'t>>> {
        self.nested_plus_as_space
            .get_or_init(|| {
                if !self.is_form_written() {
                    return None;
                }
                PlusAsSpaceText::read_nested(self.written.text()).map(placed_by)
            })
            .as_ref()
    }

    /// The readings that read a text's words and signs differently, of those a detector reads:
    /// as written, with its escapes read, as a query string reads it.
    fn base_readings_for(&self, needs: ReadingNeeds) -> Vec<Rc<TextReading<'t>>> {
        let mut readings = vec![Rc::clone(&self.written)];
        if needs.percent_encoded {
            readings.extend(self.percent_decoded().cloned());
        }
        if needs.plus_as_space {
            readings.extend(self.plus_as_space().cloned());
            readings.extend(self.nested_plus_as_space().cloned());
        }
        readings
    }

    /// Every reading a detector reads, the text as written first, and the fullwidth ones last -
    /// the fullwidth letters' last of all.
    ///
    /// A base reading's every script's digits are read in its fullwidth forms' reading where that
    /// holds a form beside a digit (#11340): there the base's digits read alone leave each form
    /// as it is typed, and a pattern's look-around takes a fullwidth full stop for no part of a
    /// value, so it would find T13 in a near miss whose ".D" says it is no diagnosis code.
    pub fn readings_for(&self, needs: ReadingNeeds) -> Vec<Rc<TextReading<'t>>> {
        if self.is_plain_ascii() {
            return vec![Rc::clone(&self.written)];
        }
        let bases = self.base_readings_for(needs);
        let forms: Vec<Rc<TextReading<'t>>> = bases
            .iter()
            .filter(|_| needs.fullwidth_forms)
            .filter_map(|base| base.fullwidth_forms().cloned())
            .collect();
        let letters: Vec<Rc<TextReading<'t>>> = bases
            .iter()
            .filter(|_| needs.fullwidth_letters)
            .filter_map(|base| base.fullwidth_letters().cloned())
            .collect();
        let mut readings = bases.clone();
        if needs.digits_of_every_script {
            for base in &bases {
                if !(needs.fullwidth_forms && base.fullwidth_forms().is_some()) {
                    readings.extend(base.digits().iter().cloned());
                }
            }
        }
        readings.extend(forms.iter().cloned());
        if needs.digits_of_every_script {
            for folded in &forms {
                readings.extend(folded.digits().iter().cloned());
            }
        }
        readings.extend(letters);
        readings
    }

    /// The readings a detector's candidates are found in: those it reads, but for a detector that
    /// reads a text as a URL's query string reads it, not the one with its escapes read alone
    /// where a form wrote the text (#11199).
    ///
    /// There a "+" written is a space, and read as a "+" it makes a number of what is none:
    /// "(718) 487-63058", which a form writes `%28718%29+487-63058`, read so holds the
    /// international number +487-63058. A detector of a value whose "+" is its own reads every
    /// reading still.
    pub fn detector_readings_for(&self, needs: ReadingNeeds) -> Vec<Rc<TextReading<'t>>> {
        let mut readings = self.readings_for(needs);
        if self.is_plain_ascii()
            || !needs.plus_as_space
            || needs.plus_as_its_own
            || !self.is_form_written()
        {
            return readings;
        }
        let Some(decoded) = self.percent_decoded() else {
            return readings;
        };
        // The escapes' reading, its digits, its fullwidth forms and their digits, its letters.
        let mut left_out: Vec<&Rc<TextReading<'t>>> = vec![decoded];
        left_out.extend(decoded.digits.get().into_iter().flatten());
        if let Some(Some(forms)) = decoded.fullwidth_forms.get() {
            left_out.push(forms);
            left_out.extend(forms.digits.get().into_iter().flatten());
        }
        left_out.extend(decoded.fullwidth_letters.get().and_then(Option::as_ref));
        readings.retain(|reading| !left_out.iter().any(|left| Rc::ptr_eq(left, reading)));
        readings
    }

    /// The readings that read a text's words differently, of those a detector reads: every
    /// script's digits change no word. Where the words a candidate needs around it are looked
    /// for: `date%20of%20birth` and `date+of+birth` are the words date of birth.
    pub fn word_readings_for(&self, needs: ReadingNeeds) -> Vec<Rc<TextReading<'t>>> {
        self.readings_for(ReadingNeeds {
            digits_of_every_script: false,
            ..needs
        })
    }
}

fn placed_by<'t>(read: PlusAsSpaceText) -> Rc<TextReading<'t>> {
    let read = Rc::new(read);
    Rc::new(TextReading::new(
        Cow::Owned(read.readable().units().to_vec()),
        Placement::Plus(read),
    ))
}

const PERCENT: u16 = 0x25;

fn is_hex_digit_at(text: JsStr<'_>, at: usize) -> bool {
    text.at(at)
        .is_some_and(|unit| matches!(unit, 0x30..=0x39 | 0x41..=0x46 | 0x61..=0x66))
}

/// Whether `at` is one of a "%XX" escape's hex digits.
fn is_inside_an_escape(text: JsStr<'_>, at: usize) -> bool {
    let is_first = at >= 1
        && text.at(at - 1) == Some(PERCENT)
        && is_hex_digit_at(text, at)
        && is_hex_digit_at(text, at + 1);
    let is_second = at >= 2
        && text.at(at - 2) == Some(PERCENT)
        && is_hex_digit_at(text, at - 1)
        && is_hex_digit_at(text, at);
    is_first || is_second
}

/// Whether a range of a text starts or ends inside a "%XX" escape: what a detector finds in it as
/// written, gluing an escape's hex digits to the characters beside it - `%2212345678901%22`
/// holds 2212345678901 as written, its quote's "22" first (#11199).
pub fn cuts_an_escape(text: JsStr<'_>, start: usize, end: usize) -> bool {
    is_inside_an_escape(text, start) || is_inside_an_escape(text, end)
}

/// Whether a candidate of a detector that reads a text as a URL's query string reads it is glued
/// to an escape's hex digits as written: no number, nor the value's either. The text as its
/// escapes read holds the value without it, which the detector reads too.
pub fn is_glued_to_an_escape(
    needs: ReadingNeeds,
    text: JsStr<'_>,
    start: usize,
    end: usize,
) -> bool {
    needs.plus_as_space
        && !needs.takes_what_is_glued_to_an_escape
        && cuts_an_escape(text, start, end)
}

/// A range of a text: `[start, end)`.
pub type TextRange = (usize, usize);

/// Ranges sorted, and those that overlap made one: what two readings or two detectors share is
/// one range, so a value is hidden whole.
pub fn merge_ranges(mut ranges: Vec<TextRange>) -> Vec<TextRange> {
    ranges.sort_by(|a, b| a.0.cmp(&b.0).then(b.1.cmp(&a.1)));
    let mut merged: Vec<TextRange> = Vec::with_capacity(ranges.len());
    for range in ranges {
        match merged.last_mut() {
            Some(last) if range.0 < last.1 => last.1 = last.1.max(range.1),
            _ => merged.push(range),
        }
    }
    merged
}

/// Where a finder's matches are in a text, read in each of the readings `needs` names, each
/// placed on the characters the text writes it with, those that overlap made one.
pub fn find_in_every_reading(
    readings: &TextReadings<'_>,
    needs: ReadingNeeds,
    mut find_in: impl FnMut(JsStr<'_>) -> Vec<TextRange>,
) -> Vec<TextRange> {
    let mut found = Vec::new();
    for reading in readings.readings_for(needs) {
        for (start, end) in find_in(reading.text()) {
            found.push((reading.to_written(start), reading.to_written(end)));
        }
    }
    merge_ranges(found)
}

/// Where one detector's accepted candidates are in one reading, as the scanner judges them: its
/// quick check, its pattern, and its validator on the value as normalized.
pub fn accepted_ranges_in(detector: &DataTypeDetector, text: JsStr<'_>) -> Vec<TextRange> {
    let Candidates::Pattern(pattern) = &detector.0.candidates else {
        return Vec::new();
    };
    if text.is_empty() || !detector.passes_quick_check(text) {
        return Vec::new();
    }
    let mut ranges = Vec::new();
    for found in pattern.find_iter(text) {
        let Some(range) = value_range(detector, text, &found).filter(|(start, end)| start < end)
        else {
            continue;
        };
        let value = text.slice(range.0, range.1);
        if detector.validates(detector.normalize(value).as_js(), value) {
            ranges.push(range);
        }
    }
    ranges
}

/// Where a match's value is: the whole match, or its value group.
///
/// As Node places a group: where its text is first written inside the match, which for a key and
/// a value of the same letters is the key's.
pub(crate) fn value_range(
    detector: &DataTypeDetector,
    text: JsStr<'_>,
    found: &crate::regexp::RegexMatch,
) -> Option<TextRange> {
    let group = detector.0.value_group;
    if group == 0 {
        return Some((found.start, found.end));
    }
    let (start, end) = found.group(group)?;
    let offset = text
        .slice(found.start, found.end)
        .index_of_js(text.slice(start, end))
        .unwrap_or(0);
    Some((found.start + offset, found.start + offset + (end - start)))
}

/// Whether a text holds any of a detector's words, in a reading that reads its words: the scanner
/// reads no candidate of a type that needs its words in a text that holds none, nor do the rules
/// built on the detectors.
pub fn holds_words_of(readings: &TextReadings<'_>, detector: &DataTypeDetector) -> bool {
    readings
        .word_readings_for(detector.0.needs)
        .iter()
        .any(|reading| any_word_in(reading.lower_case(), &detector.0.keywords))
}

/// Whether a detector's words sit near a candidate, as the scanner judges it (#11114).
///
/// A candidate found in a reading of a text - `[start, end)` of that reading - has its words near
/// it when one is a word of the text as written, from `before` characters before where it is
/// written to `after` characters after, or of the reading it was found in, around it there:
/// `aws%20secret%20access%20key%3A` reads "aws secret access key:" (#11031).
pub(crate) fn is_word_near<'t>(
    readings: &TextReadings<'t>,
    reading: &Rc<TextReading<'t>>,
    (start, end): TextRange,
    words: &[JsString],
    (before, after): (usize, usize),
) -> bool {
    if words.is_empty() {
        return false;
    }
    let written = readings.written();
    any_word_near(
        written.lower_case(),
        reading.to_written(start),
        reading.to_written(end),
        words,
        before,
        after,
    ) || (!Rc::ptr_eq(reading, written)
        && any_word_near(reading.lower_case(), start, end, words, before, after))
}

/// Where a text's value starts and ends without the white space around it, as a field's value is
/// read whole, or none for a text of white space alone.
fn trimmed_range(text: JsStr<'_>) -> Option<TextRange> {
    let start = text.len() - text.trim_start().len();
    let end = text.trim_end().len();
    (end > start).then_some((start, end))
}

/// The one function a rule built on the detectors finds its matches with: where the detectors
/// find their data type in a text, left to right, none overlapping.
///
/// Each detector reads the text as written, and in each reading it asks for, placed on the written
/// characters. One of a type that is one only beside a word that names it finds a value only with
/// one of its words near it, as the scanner judges it, so a rule hides what Data Security finds
/// and never a run of digits no word names.
///
/// `hinted`: the data types the name of the field the text is the value of hints at (#11383), none
/// when the text is no field's value. There the name is the word every candidate of the type
/// needs; and when no detector of the type finds anything, the whole value is the type's when it
/// has the shape the type takes in such a field ([`DataTypeDetector::field_shape`]).
pub fn find_detector_ranges(
    detectors: &[DataTypeDetector],
    readings: &TextReadings<'_>,
    hinted: &HashSet<String>,
) -> Vec<TextRange> {
    let text = readings.written().text();
    let mut found: Vec<TextRange> = Vec::new();
    // The types a detector found a value of in the text.
    let mut types_found: HashSet<&str> = HashSet::new();
    for detector in detectors {
        let needs_context =
            detector.requires_context() && !hinted.contains(detector.data_type_id());
        if needs_context && !holds_words_of(readings, detector) {
            continue;
        }
        for reading in readings.detector_readings_for(detector.0.needs) {
            for (start, end) in accepted_ranges_in(detector, reading.text()) {
                let written = (reading.to_written(start), reading.to_written(end));
                let is_glued = is_glued_to_an_escape(detector.0.needs, text, written.0, written.1);
                let is_named = !needs_context
                    || is_word_near(
                        readings,
                        &reading,
                        (start, end),
                        &detector.0.keywords,
                        detector.context_reach(),
                    );
                if !is_glued && is_named {
                    found.push(written);
                    types_found.insert(detector.data_type_id());
                }
            }
        }
    }
    if let Some(whole) = trimmed_range(text).filter(|_| !hinted.is_empty()) {
        for detector in detectors {
            let id = detector.data_type_id();
            if hinted.contains(id)
                && !types_found.contains(id)
                && detector.field_shape(text.slice(whole.0, whole.1)).is_some()
            {
                found.push(whole);
                types_found.insert(id);
            }
        }
    }
    merge_ranges(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn readings_of(text: &str, needs: ReadingNeeds) -> Vec<String> {
        let text = JsString::from(text);
        TextReadings::new(text.as_js())
            .detector_readings_for(needs)
            .iter()
            .map(|reading| reading.text().to_string())
            .collect()
    }

    #[test]
    fn a_plain_text_is_read_as_written_alone() {
        assert_eq!(readings_of("card 4111", ReadingNeeds::EVERY), ["card 4111"]);
        assert_eq!(readings_of("a%3Ab", ReadingNeeds::default()), ["a%3Ab"]);
        assert_eq!(readings_of("a%3Ab", ReadingNeeds::EVERY), ["a%3Ab", "a:b"]);
    }

    #[test]
    fn a_forms_text_is_not_read_with_its_escapes_alone() {
        let text = "%28718%29+487";
        assert_eq!(readings_of(text, ReadingNeeds::EVERY), [text, "(718) 487"]);
        let own = ReadingNeeds {
            plus_as_its_own: true,
            ..ReadingNeeds::EVERY
        };
        assert_eq!(readings_of(text, own), [text, "(718)+487", "(718) 487"]);
    }

    #[test]
    fn a_number_typed_in_fullwidth_is_read_with_its_signs_and_its_digits() {
        assert_eq!(
            readings_of("５３６－２２", ReadingNeeds::EVERY),
            ["５３６－２２", "５３６-２２", "536-22"]
        );
        assert_eq!(
            readings_of("ＤＥ８９", ReadingNeeds::EVERY),
            ["ＤＥ８９", "ＤＥ89", "DE89"]
        );
    }

    #[test]
    fn what_is_found_inside_an_escape_is_glued_to_it() {
        let text = JsString::from("a%22123");
        let text = text.as_js();
        assert!(cuts_an_escape(text, 2, 7) && cuts_an_escape(text, 3, 7));
        assert!(!cuts_an_escape(text, 4, 7) && !cuts_an_escape(text, 1, 7));
        assert!(is_glued_to_an_escape(ReadingNeeds::EVERY, text, 2, 7));
        let takes = ReadingNeeds {
            takes_what_is_glued_to_an_escape: true,
            ..ReadingNeeds::EVERY
        };
        assert!(!is_glued_to_an_escape(takes, text, 2, 7));
    }

    #[test]
    fn ranges_that_overlap_are_one() {
        assert_eq!(
            merge_ranges(vec![(5, 7), (0, 3), (2, 4), (4, 5), (1, 2)]),
            [(0, 4), (4, 5), (5, 7)]
        );
        assert_eq!(merge_ranges(Vec::new()), []);
    }

    #[test]
    fn find_in_every_reading_and_find_detector_ranges_cover_context_and_hints() {
        let raw = JsString::from("contact ann%40acme.io and ssn 123-45-6789");
        let readings = TextReadings::new(raw.as_js());
        let found = find_in_every_reading(&readings, ReadingNeeds::EVERY, |text| {
            text.index_of("ann@acme.io", 0)
                .map(|start| vec![(start, start + "ann@acme.io".len())])
                .unwrap_or_default()
        });
        assert_eq!(found, vec![(8, 21)]);

        let detectors = crate::detectors::built_in_detectors();
        let email_det = detectors
            .iter()
            .find(|d| d.data_type_id() == "email-address")
            .cloned();
        let sort_det = detectors
            .iter()
            .find(|d| d.data_type_id() == "uk-sort-code")
            .cloned();
        assert!(email_det.is_some());
        assert!(sort_det.is_some());
        if let (Some(email_det), Some(sort_det)) = (email_det, sort_det) {
            let empty_hints = HashSet::new();
            let ranges =
                find_detector_ranges(std::slice::from_ref(&email_det), &readings, &empty_hints);
            assert_eq!(ranges, vec![(8, 21)]);
            assert!(accepted_ranges_in(&email_det, JsString::from("").as_js()).is_empty());

            // Context-requiring detector with keyword near match hits `is_word_near`.
            let named_sort = JsString::from("sort code 12-34-56");
            let named_readings = TextReadings::new(named_sort.as_js());
            assert!(holds_words_of(&named_readings, &sort_det));
            assert_eq!(
                find_detector_ranges(
                    std::slice::from_ref(&sort_det),
                    &named_readings,
                    &empty_hints,
                ),
                vec![(10, 18)]
            );

            // Context-requiring detector without keywords finds nothing; with field-name hint,
            // field_shape fallback matches the whole trimmed value even without dashes.
            let plain_sort = JsString::from("  123456  ");
            let plain_readings = TextReadings::new(plain_sort.as_js());
            assert!(!holds_words_of(&plain_readings, &sort_det));
            assert!(find_detector_ranges(
                std::slice::from_ref(&sort_det),
                &plain_readings,
                &empty_hints,
            )
            .is_empty());
            let hinted: HashSet<String> =
                [sort_det.data_type_id().to_string()].into_iter().collect();
            assert_eq!(
                find_detector_ranges(&[sort_det], &plain_readings, &hinted),
                vec![(2, 8)]
            );
        }
    }
}
