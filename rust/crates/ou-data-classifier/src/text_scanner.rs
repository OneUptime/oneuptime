//! Finding sensitive values in text (Node's `TextScanner.ts`).
//!
//! Every scan - a log line, a CSV cell, a field of a database row, the first 64 KB of an object -
//! comes down to this: run each detector over the text, keep the candidates its validator accepts,
//! judge each by the words around it, and when two types claim the same characters keep the surer
//! one.
//!
//! Text is read in windows of [`WINDOW_SIZE`] characters that overlap by [`WINDOW_OVERLAP`], so a
//! value no longer than the overlap is found whole wherever it sits, and a match is kept only by
//! the window it starts in, so none is counted twice. [`MAX_SCANNED_TEXT_LENGTH`] bounds the work
//! one value can ask for.
//!
//! Each window is read in the ways the detectors ask for (`text_readings`): a candidate found in
//! one is validated as it reads and placed on the characters it is written with, judged by the
//! words around it as written and as it reads, and kept by the window it starts in like any other.
//!
//! What a detector needs a text to hold - a literal of its pattern, one of its words - is looked
//! for once a reading for all of them ([`LiteralIndex`]), so most detectors cost a text nothing.

use crate::data_confidence::DataConfidence;
use crate::detector::{Candidates, DataTypeDetector, QuickCheck, CONTEXT_AFTER, CONTEXT_BEFORE};
use crate::detectors::built_in_detectors;
use crate::field_name_hints::NameHints;
use crate::js::{JsStr, JsString};
use crate::query_string_names::{find_query_string_names, QUERY_NAME_DATA_TYPE_ID};
use crate::recognized_entity::{
    confidence_of_score, normalize_recognized_value, readable_for_model, RecognizedEntity,
};
use crate::text_readings::{
    is_glued_to_an_escape, is_word_near, value_range, ReadingNeeds, TextReading, TextReadings,
};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::{Arc, LazyLock};

/// How much of a text one window holds, in UTF-16 code units.
pub const WINDOW_SIZE: usize = 65_536;

/// How much of it the next window reads again.
pub const WINDOW_OVERLAP: usize = 4_096;

/// How much of the text before its own part a window after the first also reads, keeping no match
/// that starts there: a pattern's look-behind and a type's context words see the same text at the
/// start of a window as anywhere else.
pub const WINDOW_LEAD: usize = 256;

/// The most of one value that is read. A sample is bounded long before this.
pub const MAX_SCANNED_TEXT_LENGTH: usize = 4 * 1024 * 1024;

/// The most candidates one detector keeps in one reading of a window.
const MAX_CANDIDATES_PER_DETECTOR: usize = 512;

/// What a scan looks for.
#[derive(Debug, Clone, Default)]
pub struct ScannerOptions {
    /// These detectors alone; every built-in one when none are given.
    pub detectors: Option<Vec<DataTypeDetector>>,
    /// The project's own types, after the others (`custom_data_type_detector`).
    pub custom_detectors: Vec<DataTypeDetector>,
    /// Types the project turned off.
    pub disabled_data_type_ids: HashSet<String>,
    /// Values the project says are never sensitive, normalized and lower-cased.
    pub allowed_values: HashSet<String>,
    /// The field names that hint at the project's own types.
    pub extra_hints: Vec<NameHints>,
    /// Whether a person's name a URL's query parameter names is found too (#11034). When not said,
    /// a scan that runs every built-in detector reads them and one that runs some alone does not.
    pub reads_query_string_names: Option<bool>,
}

/// A scan's detectors, ready to run: made once a scan and shared by all it reads.
#[derive(Debug, Clone)]
pub struct Scanner(Arc<ScannerParts>);

#[derive(Debug)]
struct ScannerParts {
    detectors: Vec<ScanDetector>,
    disabled_data_type_ids: HashSet<String>,
    allowed_values: HashSet<String>,
    extra_hints: Vec<NameHints>,
    reads_query_string_names: bool,
    /// The literals of the detectors' quick checks, looked for in a text as it is written.
    literals: LiteralIndex,
    /// Their words, and the literals looked for in a text's lower case.
    words: LiteralIndex,
}

/// A detector and where what it needs a text to hold is among the scanner's literals.
#[derive(Debug)]
struct ScanDetector {
    detector: DataTypeDetector,
    quick_check: LiteralCheck,
    words: Vec<usize>,
}

#[derive(Debug)]
enum LiteralCheck {
    None,
    Digit,
    Holds {
        any_of: Vec<usize>,
        and_any_of: Vec<usize>,
        lower_case: bool,
    },
}

static BUILT_IN_SCANNER: LazyLock<Scanner> =
    LazyLock::new(|| Scanner::new(ScannerOptions::default()));

impl Scanner {
    /// A scanner of these options.
    pub fn new(options: ScannerOptions) -> Self {
        let built_in = built_in_detectors();
        let mut detectors: Vec<DataTypeDetector> =
            options.detectors.unwrap_or_else(|| built_in.to_vec());
        // Whether the scan's detectors are every built-in one, the project's own after them: then
        // it reads what the catalog's rules find beside the detectors too.
        let runs_every_built_in = detectors.starts_with(built_in);
        detectors.extend(options.custom_detectors);
        let mut literals = LiteralIndex::default();
        let mut words = LiteralIndex::default();
        let detectors = detectors
            .into_iter()
            .filter(|detector| {
                !options
                    .disabled_data_type_ids
                    .contains(detector.data_type_id())
            })
            .map(|detector| ScanDetector {
                quick_check: match detector.0.quick_check {
                    None => LiteralCheck::None,
                    Some(QuickCheck::Digit) => LiteralCheck::Digit,
                    Some(QuickCheck::Holds(needed)) => {
                        let index = if needed.lower_case {
                            &mut words
                        } else {
                            &mut literals
                        };
                        let mut add_all = |these: &[&str]| -> Vec<usize> {
                            these
                                .iter()
                                .map(|literal| index.add(JsString::from(*literal).as_js()))
                                .collect()
                        };
                        LiteralCheck::Holds {
                            any_of: add_all(needed.any_of),
                            and_any_of: add_all(needed.and_any_of),
                            lower_case: needed.lower_case,
                        }
                    }
                },
                words: detector
                    .0
                    .keywords
                    .iter()
                    .filter(|_| detector.0.requires_context)
                    .map(|word| words.add(word.as_js()))
                    .collect(),
                detector,
            })
            .collect();
        Self(Arc::new(ScannerParts {
            detectors,
            reads_query_string_names: options
                .reads_query_string_names
                .unwrap_or(runs_every_built_in)
                && !options
                    .disabled_data_type_ids
                    .contains(QUERY_NAME_DATA_TYPE_ID),
            disabled_data_type_ids: options.disabled_data_type_ids,
            allowed_values: options.allowed_values,
            extra_hints: options.extra_hints,
            literals,
            words,
        }))
    }

    /// The scanner of every built-in detector and nothing of a project's, made once for the
    /// process.
    pub fn built_in() -> &'static Self {
        &BUILT_IN_SCANNER
    }

    /// The detectors it runs: those it was given but for the types the project turned off.
    pub fn detectors(&self) -> impl Iterator<Item = &DataTypeDetector> {
        self.0.detectors.iter().map(|scan| &scan.detector)
    }

    /// Whether the project turned a type off.
    pub fn is_disabled(&self, data_type_id: &str) -> bool {
        self.0.disabled_data_type_ids.contains(data_type_id)
    }

    /// The field names that hint at the project's own types.
    pub fn extra_hints(&self) -> &[NameHints] {
        &self.0.extra_hints
    }

    /// Whether the project says a normalized value is never sensitive.
    fn is_allowed(&self, normalized: JsStr<'_>) -> bool {
        !self.0.allowed_values.is_empty()
            && self
                .0
                .allowed_values
                .contains(&normalized.to_lower_case().to_string())
    }
}

/// What is known of the one text a scan reads.
#[derive(Debug, Clone, Copy, Default)]
pub struct TextScanOptions<'a> {
    /// The types the name of the field the text is the value of hints at: for them the name is
    /// context.
    pub hinted_data_type_ids: &'a [String],
    /// What the names-and-addresses model found in this same text, for a text it read: its
    /// findings join the detectors' before overlaps are settled.
    pub recognized: &'a [RecognizedEntity],
}

/// A sensitive value found in a text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextMatch {
    /// Its data type.
    pub data_type_id: String,
    /// Where the value starts in the text, in UTF-16 code units.
    pub start: usize,
    /// Where it ends.
    pub end: usize,
    /// The value as its detector normalized it. Never leaves the scan.
    pub normalized: String,
    /// How sure the finding is.
    pub confidence: DataConfidence,
    /// A known test or example value: counted apart, never a finding.
    pub is_test_value: bool,
    /// Found by the names-and-addresses model, not a detector's pattern: masked as a name-found
    /// value is, and never fingerprinted - a name is too common to say two stores hold the same
    /// data.
    pub is_from_model: bool,
    /// Found by the name of the field that holds it inside the text - a URL's query parameter
    /// named for a person's name (#11034): never fingerprinted either.
    pub is_from_field_name: bool,
    /// Found only with what is around it: by a detector of a type that is one only beside a word
    /// that names it - a US ZIP code beside "zip", nine digits beside "ITIN" - with that word near
    /// it or the field's name for it (#11502).
    pub is_from_context: bool,
}

/// A match before overlaps are settled.
struct Candidate {
    found: TextMatch,
    /// Confidence first, then whether its own words confirm it, then specificity.
    score: i64,
}

impl Candidate {
    fn new(found: TextMatch, has_context: bool, specificity: u8) -> Self {
        Self {
            score: found.confidence.rank() * 100
                + i64::from(has_context) * 10
                + i64::from(specificity),
            found,
        }
    }
}

/// How a model's and a query parameter's findings rank: the least specific kind.
const LEAST_SPECIFIC: u8 = 1;

/// A model's findings in a text as candidates, judged by the same rules as a detector's: a type
/// the project turned off is skipped, a value it allows is no finding, the field's name or the
/// words around a value raise its confidence a level, and a placeholder is a test value.
fn model_candidates(
    text: JsStr<'_>,
    scanner: &Scanner,
    options: &TextScanOptions<'_>,
) -> Vec<Candidate> {
    let mut candidates = Vec::new();
    for entity in options.recognized {
        let id = entity.data_type.id();
        if entity.end > text.len() || entity.start >= entity.end || scanner.is_disabled(id) {
            continue;
        }
        // As the model read it: a name in a URL is allowed, or a placeholder, as it reads.
        let value = readable_for_model(text.slice(entity.start, entity.end));
        let normalized = normalize_recognized_value(value.as_js());
        if normalized.as_js().is_empty() || scanner.is_allowed(normalized.as_js()) {
            continue;
        }
        let around_start = entity.start.saturating_sub(CONTEXT_BEFORE);
        let around = text
            .slice(around_start, entity.end + CONTEXT_AFTER)
            .to_lower_case();
        let has_context = options.hinted_data_type_ids.iter().any(|hint| hint == id)
            || crate::context_words::any_word_near(
                around.as_js(),
                entity.start - around_start,
                entity.end - around_start,
                entity.data_type.keywords(),
                CONTEXT_BEFORE,
                CONTEXT_AFTER,
            );
        let confidence = confidence_of_score(entity.score);
        candidates.push(Candidate::new(
            TextMatch {
                data_type_id: id.to_string(),
                start: entity.start,
                end: entity.end,
                normalized: normalized.to_string(),
                confidence: if has_context {
                    confidence.raised()
                } else {
                    confidence
                },
                is_test_value: entity.data_type.is_test_value(normalized.as_js()),
                is_from_model: true,
                is_from_field_name: false,
                is_from_context: false,
            },
            has_context,
            LEAST_SPECIFIC,
        ));
    }
    candidates
}

/// The person's names a text's URLs hold under a parameter named for one, as candidates: High -
/// the parameter's name says what its value is, and the value has a name's shape.
fn query_name_candidates(text: JsStr<'_>, scanner: &Scanner) -> Vec<Candidate> {
    find_query_string_names(text)
        .into_iter()
        .filter(|name| !scanner.is_allowed(name.normalized.as_js()))
        .map(|name| {
            Candidate::new(
                TextMatch {
                    data_type_id: QUERY_NAME_DATA_TYPE_ID.to_string(),
                    start: name.start,
                    end: name.end,
                    normalized: name.normalized.to_string(),
                    confidence: DataConfidence::High,
                    is_test_value: name.is_test_value,
                    is_from_model: false,
                    is_from_field_name: true,
                    is_from_context: false,
                },
                true,
                LEAST_SPECIFIC,
            )
        })
        .collect()
}

/// Where a detector's pattern matches in a reading, in order.
pub(crate) fn raw_candidates(detector: &DataTypeDetector, text: JsStr<'_>) -> Vec<(usize, usize)> {
    match &detector.0.candidates {
        Candidates::Pattern(pattern) => pattern
            .find_iter(text)
            .filter_map(|found| value_range(detector, text, &found))
            .take(MAX_CANDIDATES_PER_DETECTOR)
            .collect(),
        Candidates::Finder { finder, .. } => {
            let written = text.to_string();
            // Byte positions as code units: the matches come in order, so each is counted on from
            // the last.
            let (mut byte, mut unit) = (0, 0);
            let mut unit_at = |position: usize| -> Option<usize> {
                if position < byte {
                    (byte, unit) = (0, 0);
                }
                unit += written.get(byte..position)?.encode_utf16().count();
                byte = position;
                Some(unit)
            };
            finder
                .find_candidates(&written)
                .into_iter()
                .filter_map(|range| Some((unit_at(range.start)?, unit_at(range.end)?)))
                .filter(|(start, end)| start < end)
                .take(MAX_CANDIDATES_PER_DETECTOR)
                .collect()
        }
    }
}

/// A window's readings, and which of them each detector reads.
struct Window<'s, 't> {
    readings: TextReadings<'t>,
    scanner: &'s ScannerParts,
    /// By what a detector asks for: the readings its candidates are found in, and the ones its
    /// words are looked for in.
    by_needs: Vec<(ReadingNeeds, ReadingsFor<'t>)>,
}

#[derive(Clone)]
struct ReadingsFor<'t> {
    candidates: Rc<[Rc<TextReading<'t>>]>,
    words: Rc<[Rc<TextReading<'t>>]>,
}

impl<'t> Window<'_, 't> {
    fn readings_for(&mut self, needs: ReadingNeeds) -> ReadingsFor<'t> {
        if let Some((_, readings)) = self.by_needs.iter().find(|(known, _)| *known == needs) {
            return readings.clone();
        }
        let readings = ReadingsFor {
            candidates: self.readings.detector_readings_for(needs).into(),
            words: self.readings.word_readings_for(needs).into(),
        };
        self.by_needs.push((needs, readings.clone()));
        readings
    }

    /// What of the detectors' literals a reading holds.
    fn held_in<'r>(&self, reading: &'r TextReading<'t>) -> &'r Holds {
        reading
            .holds
            .get_or_init(|| self.scanner.literals.held_in(reading.text()))
    }

    /// What of their words, and of the literals looked for so, its lower case holds.
    fn held_in_lower_case<'r>(&self, reading: &'r TextReading<'t>) -> &'r Holds {
        reading
            .holds_in_lower_case
            .get_or_init(|| self.scanner.words.held_in(reading.lower_case()))
    }

    fn passes_quick_check(&self, check: &LiteralCheck, reading: &TextReading<'t>) -> bool {
        match check {
            LiteralCheck::None => true,
            LiteralCheck::Digit => self.held_in(reading).digit,
            LiteralCheck::Holds {
                any_of,
                and_any_of,
                lower_case,
            } => {
                let held = if *lower_case {
                    self.held_in_lower_case(reading)
                } else {
                    self.held_in(reading)
                };
                held.any(any_of) && (and_any_of.is_empty() || held.any(and_any_of))
            }
        }
    }
}

/// Where a window sits in the text, and which of its matches are its own.
struct WindowPlace {
    /// Where it starts in the text.
    offset: usize,
    /// The first of its positions a match of its own starts at, and the first one it does not.
    accepts: std::ops::Range<usize>,
}

fn scan_window(
    window: JsStr<'_>,
    place: &WindowPlace,
    scanner: &Scanner,
    hinted_data_type_ids: &[String],
    candidates: &mut Vec<Candidate>,
) {
    let mut reads = Window {
        readings: TextReadings::new(window),
        scanner: &scanner.0,
        by_needs: Vec::new(),
    };
    for scan in &scanner.0.detectors {
        let detector = &scan.detector;
        let data = &detector.0;
        let is_hinted = hinted_data_type_ids
            .iter()
            .any(|hint| hint == detector.data_type_id());
        let read = reads.readings_for(data.needs);
        // A type that needs context, in a window holding none of its words.
        if data.requires_context
            && !is_hinted
            && !read
                .words
                .iter()
                .any(|reading| reads.held_in_lower_case(reading).any(&scan.words))
        {
            continue;
        }
        for reading in read.candidates.iter() {
            if !reads.passes_quick_check(&scan.quick_check, reading) {
                continue;
            }
            let text = reading.text();
            for range in raw_candidates(detector, text) {
                let start = reading.to_written(range.0);
                let end = reading.to_written(range.1);
                if !place.accepts.contains(&start)
                    || is_glued_to_an_escape(data.needs, window, start, end)
                {
                    continue;
                }
                let value = text.slice(range.0, range.1);
                let normalized = detector.normalize(value);
                if !detector.validates(normalized.as_js(), value)
                    || scanner.is_allowed(normalized.as_js())
                {
                    continue;
                }
                let is_near = |words: &[JsString], reach: (usize, usize)| {
                    is_word_near(&reads.readings, reading, range, words, reach)
                };
                let has_context = is_hinted || is_near(&data.keywords, detector.context_reach());
                if data.requires_context && !has_context {
                    continue;
                }
                let mut confidence = data.confidence_without_context;
                if has_context {
                    confidence = confidence.raised();
                }
                if is_near(&data.negative_keywords, (CONTEXT_BEFORE, CONTEXT_AFTER)) {
                    confidence = confidence.lowered();
                }
                candidates.push(Candidate::new(
                    TextMatch {
                        data_type_id: detector.data_type_id().to_string(),
                        start: place.offset + start,
                        end: place.offset + end,
                        is_test_value: detector.is_test_value(normalized.as_js()),
                        normalized: normalized.to_string(),
                        confidence,
                        is_from_model: false,
                        is_from_field_name: false,
                        is_from_context: data.requires_context,
                    },
                    has_context,
                    data.specificity,
                ));
            }
        }
    }
}

/// When candidates claim overlapping characters, the surer one wins - higher confidence, then the
/// one its own words confirm (a Danish CPR number next to "cpr" over a Bulgarian EGN its digits
/// also pass), then the more specific detector, then the longer match - and the others give way.
/// Candidates that overlap nothing all stay.
fn resolve_overlaps(mut candidates: Vec<Candidate>) -> Vec<TextMatch> {
    candidates.sort_by(|a, b| {
        a.found
            .start
            .cmp(&b.found.start)
            .then(b.found.end.cmp(&a.found.end))
    });
    let mut kept: Vec<TextMatch> = Vec::with_capacity(candidates.len());
    let mut cluster: Vec<Candidate> = Vec::new();
    let mut cluster_end = 0;
    for candidate in candidates {
        if !cluster.is_empty() && candidate.found.start >= cluster_end {
            settle(&mut cluster, &mut kept);
        }
        cluster_end = if cluster.is_empty() {
            candidate.found.end
        } else {
            cluster_end.max(candidate.found.end)
        };
        cluster.push(candidate);
    }
    settle(&mut cluster, &mut kept);
    kept.sort_by_key(|found| found.start);
    kept
}

/// Keeps the surest of candidates that overlap, and empties them.
fn settle(cluster: &mut Vec<Candidate>, kept: &mut Vec<TextMatch>) {
    cluster.sort_by(|a, b| {
        let length = |candidate: &Candidate| candidate.found.end - candidate.found.start;
        b.score.cmp(&a.score).then(length(b).cmp(&length(a)))
    });
    let first = kept.len();
    for candidate in cluster.drain(..) {
        let found = candidate.found;
        let overlaps = kept[first..]
            .iter()
            .any(|other| found.start < other.end && other.start < found.end);
        if !overlaps {
            kept.push(found);
        }
    }
}

/// The sensitive values a text holds (`findSensitiveValues`), in order.
pub fn find_sensitive_values(text: &str, scanner: &Scanner) -> Vec<TextMatch> {
    find_sensitive_values_with(text, scanner, &TextScanOptions::default())
}

/// The sensitive values a text holds, with what is known of it.
pub fn find_sensitive_values_with(
    text: &str,
    scanner: &Scanner,
    options: &TextScanOptions<'_>,
) -> Vec<TextMatch> {
    find_in(JsString::from(text).as_js(), scanner, options)
}

/// The sensitive values of a text held as code units.
pub(crate) fn find_in(
    text: JsStr<'_>,
    scanner: &Scanner,
    options: &TextScanOptions<'_>,
) -> Vec<TextMatch> {
    let bounded = text.slice_to(MAX_SCANNED_TEXT_LENGTH);
    let step = WINDOW_SIZE - WINDOW_OVERLAP;
    let mut candidates: Vec<Candidate> = Vec::new();
    for start in (0..bounded.len()).step_by(step) {
        // The text just before the window's own part, read for context only.
        let lead = WINDOW_LEAD.min(start);
        let is_last = start + WINDOW_SIZE >= bounded.len();
        scan_window(
            bounded.slice(start - lead, start + WINDOW_SIZE),
            &WindowPlace {
                offset: start - lead,
                accepts: lead..if is_last { usize::MAX } else { lead + step },
            },
            scanner,
            options.hinted_data_type_ids,
            &mut candidates,
        );
        if is_last {
            break;
        }
    }
    candidates.extend(model_candidates(bounded, scanner, options));
    if scanner.0.reads_query_string_names {
        candidates.extend(query_name_candidates(bounded, scanner));
    }
    resolve_overlaps(candidates)
}

/// Literals looked for together: which of them a text holds, told in one pass over it.
#[derive(Debug, Default)]
pub(crate) struct LiteralIndex {
    literals: Vec<JsString>,
    /// By a literal's first two code units, the ones that start so; one unit alone for a literal
    /// of one, its second none.
    by_start: HashMap<(u16, Option<u16>), Vec<usize>>,
    /// Whether any literal starts with two ASCII code units, a bit each: what rules out most
    /// places of a text.
    ascii_pairs: Vec<u64>,
    /// The ASCII literals of one code unit.
    ascii_singles: u128,
    /// Whether any literal starts with a code unit beyond ASCII, or has one second.
    has_beyond_ascii: bool,
}

/// Which literals a text holds, and whether it holds an ASCII digit.
#[derive(Debug)]
pub(crate) struct Holds {
    literals: Vec<u64>,
    digit: bool,
}

impl Holds {
    fn any(&self, literals: &[usize]) -> bool {
        literals.iter().any(|literal| self.has(*literal))
    }

    fn has(&self, literal: usize) -> bool {
        self.literals
            .get(literal / 64)
            .is_some_and(|word| word >> (literal % 64) & 1 == 1)
    }

    fn set(&mut self, literal: usize) {
        if let Some(word) = self.literals.get_mut(literal / 64) {
            *word |= 1 << (literal % 64);
        }
    }
}

/// Where two ASCII code units are among the index's pairs.
fn pair_bit(first: u16, second: u16) -> usize {
    usize::from(first) * 128 + usize::from(second)
}

impl LiteralIndex {
    /// A literal's place, added when it is new.
    fn add(&mut self, literal: JsStr<'_>) -> usize {
        if let Some(at) = self
            .literals
            .iter()
            .position(|known| known.as_js() == literal)
        {
            return at;
        }
        let at = self.literals.len();
        self.literals.push(JsString::from(literal));
        let Some(first) = literal.at(0) else {
            return at;
        };
        let second = literal.at(1);
        self.by_start.entry((first, second)).or_default().push(at);
        match second {
            _ if first >= 128 || second.is_some_and(|second| second >= 128) => {
                self.has_beyond_ascii = true;
            }
            None => self.ascii_singles |= 1 << first,
            Some(second) => {
                self.ascii_pairs.resize(128 * 128 / 64, 0);
                let bit = pair_bit(first, second);
                self.ascii_pairs[bit / 64] |= 1 << (bit % 64);
            }
        }
        at
    }

    fn held_in(&self, text: JsStr<'_>) -> Holds {
        let mut holds = Holds {
            literals: vec![0; self.literals.len() / 64 + 1],
            digit: false,
        };
        let units = text.units();
        for (at, first) in units.iter().copied().enumerate() {
            let second = units.get(at + 1).copied();
            if first < 128 {
                holds.digit |= matches!(first, 0x30..=0x39);
                if self.ascii_singles >> first & 1 == 1 {
                    self.hold_those_at(text, at, (first, None), &mut holds);
                }
            } else if self.has_beyond_ascii {
                self.hold_those_at(text, at, (first, None), &mut holds);
            }
            let Some(second) = second else {
                continue;
            };
            let may_start = if first < 128 && second < 128 {
                let bit = pair_bit(first, second);
                self.ascii_pairs
                    .get(bit / 64)
                    .is_some_and(|word| word >> (bit % 64) & 1 == 1)
            } else {
                self.has_beyond_ascii
            };
            if may_start {
                self.hold_those_at(text, at, (first, Some(second)), &mut holds);
            }
        }
        holds
    }

    fn hold_those_at(
        &self,
        text: JsStr<'_>,
        at: usize,
        start: (u16, Option<u16>),
        holds: &mut Holds,
    ) {
        for literal in self.by_start.get(&start).into_iter().flatten() {
            let is_there = self
                .literals
                .get(*literal)
                .is_some_and(|literal| text.slice_from(at).units().starts_with(literal.units()));
            if is_there {
                holds.set(*literal);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `(data type, value as written, confidence)` of every match.
    fn found(text: &str) -> Vec<(String, String, DataConfidence)> {
        let units = JsString::from(text);
        find_sensitive_values(text, Scanner::built_in())
            .into_iter()
            .map(|found| {
                (
                    found.data_type_id,
                    units.as_js().slice(found.start, found.end).to_string(),
                    found.confidence,
                )
            })
            .collect()
    }

    #[test]
    fn a_text_is_read_by_every_detector() {
        assert_eq!(
            found("mail jane.doe@acme-corp.io or call 020 7946 1958"),
            [
                (
                    "email-address".to_string(),
                    "jane.doe@acme-corp.io".to_string(),
                    DataConfidence::High
                ),
                (
                    "phone-number".to_string(),
                    "020 7946 1958".to_string(),
                    DataConfidence::High
                ),
            ]
        );
        assert!(found("").is_empty() && found("nothing to see").is_empty());
    }

    #[test]
    fn a_value_is_found_wherever_windows_meet() {
        let card = "4539 1488 0343 6467";
        for before in [
            WINDOW_SIZE - WINDOW_OVERLAP - 10,
            WINDOW_SIZE - WINDOW_OVERLAP,
            WINDOW_SIZE - WINDOW_OVERLAP + 1,
            WINDOW_SIZE - 5,
            WINDOW_SIZE,
            2 * (WINDOW_SIZE - WINDOW_OVERLAP) - 1,
        ] {
            let text = format!(
                "{}card {card}.{}",
                " ".repeat(before - 5),
                " ".repeat(70_000)
            );
            let matches = find_sensitive_values(&text, Scanner::built_in());
            assert_eq!(matches.len(), 1, "{before}");
            assert_eq!((matches[0].start, matches[0].end), (before, before + 19));
            assert_eq!(matches[0].confidence, DataConfidence::High);
        }
    }

    #[test]
    fn an_index_holds_the_literals_a_text_does() {
        let mut index = LiteralIndex::default();
        let literals = ["pass", "pa", "p", "инн", "é", "tel", "to:", "身份证", "Ab"];
        for literal in literals {
            index.add(JsString::from(literal).as_js());
        }
        assert_eq!(index.add(JsString::from("tel").as_js()), 5);
        for text in [
            "",
            "p",
            "pa",
            "passt",
            "x инн",
            "café",
            "hotel to",
            "to: 身份",
            "身份证",
            "ab Ab",
            "t",
            "é",
            "0",
        ] {
            let text = JsString::from(text);
            let holds = index.held_in(text.as_js());
            for (at, literal) in literals.iter().enumerate() {
                assert_eq!(
                    holds.has(at),
                    text.as_js().includes(literal),
                    "{text} {literal}"
                );
            }
            assert_eq!(holds.digit, text.as_js().includes("0"));
        }
    }

    #[test]
    fn a_projects_own_detector_reads_code_units_as_bytes() {
        let definition = crate::custom_data_type_detector::CustomDataTypeDefinition {
            data_type_id: "custom:1".to_string(),
            pattern: Some("EMP-[0-9]{4}".to_string()),
            ..Default::default()
        };
        let finder = |_: &str, _: &str| -> Option<Arc<dyn crate::CandidateFinder>> {
            Some(Arc::new(|text: &str| {
                text.match_indices("EMP-")
                    .map(|(at, _)| at..at + 8)
                    // What is no range of the text is left out: one backwards, one empty, one
                    // inside a character and one past the text's end.
                    .chain([
                        std::ops::Range { start: 3, end: 2 },
                        1..1,
                        1..2,
                        9_999..10_000,
                    ])
                    .collect()
            }))
        };
        let detector =
            crate::custom_data_type_detector::compile_custom_data_type(&definition, finder);
        let scanner = Scanner::new(ScannerOptions {
            custom_detectors: detector.into_iter().collect(),
            ..ScannerOptions::default()
        });
        let matches = find_sensitive_values("é\u{1f600} EMP-1234, EMP-5678", &scanner);
        let places: Vec<(usize, usize, &str)> = matches
            .iter()
            .map(|found| (found.start, found.end, found.normalized.as_str()))
            .collect();
        assert_eq!(places, [(4, 12, "EMP-1234"), (14, 22, "EMP-5678")]);
    }

    #[test]
    fn a_type_turned_off_and_a_value_allowed_are_no_findings() {
        let scanner = Scanner::new(ScannerOptions {
            disabled_data_type_ids: HashSet::from(["ip-address".to_string()]),
            allowed_values: HashSet::from(["jane@acme.io".to_string()]),
            ..ScannerOptions::default()
        });
        let text = "Jane@acme.io from 8.8.4.4 to bob@acme.io";
        let matches = find_sensitive_values(text, &scanner);
        assert_eq!(matches.len(), 1);
        assert_eq!(matches[0].normalized, "bob@acme.io");
        assert!(scanner.is_disabled("ip-address"));
        assert_eq!(found(text).len(), 3);
    }
}
