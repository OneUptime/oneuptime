//! Decoding token-level BIO label probabilities into person names and street addresses (Node's
//! `Model/NameAddressDecoder.ts`).

use super::wordpiece::WordPieceToken;
use crate::recognized_entity::{RecognizedDataType, RecognizedEntity};
use crate::regexp::unicode::is_letter_or_number;
use icu_properties::props::GeneralCategory;
use icu_properties::CodePointMapData;

/// Model label names in exact `config.json` `id2label` order.
pub const LABELS: [&str; 9] = [
    "O", "B-DATE", "I-DATE", "B-PER", "I-PER", "B-ORG", "I-ORG", "B-LOC", "I-LOC",
];

/// Maximum non-special WordPiece tokens per inference window.
pub const MAX_PIECES_PER_CHUNK: usize = 256;

/// Overlap in pieces between adjacent chunks of a long text.
pub const CHUNK_OVERLAP: usize = 32;

/// Maximum UTF-16 code units before or after a `LOC` run to look for a house number.
const NUMBER_REACH: usize = 8;

/// One window of tokens fed to the model (`Chunk`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Chunk {
    /// Inclusive start token index in the text's token list.
    pub start: usize,
    /// Exclusive end token index in the text's token list.
    pub end: usize,
    /// Inclusive token index owned (labeled) by this chunk.
    pub own_start: usize,
    /// Exclusive token index owned (labeled) by this chunk.
    pub own_end: usize,
}

fn word_start_of(tokens: &[WordPieceToken], index: usize) -> usize {
    let mut start = index;
    while start > 0 && start < tokens.len() && tokens[start].word == tokens[start - 1].word {
        start -= 1;
    }
    start
}

/// Splits a token sequence into overlapping word-aligned chunks (`planChunks`).
pub fn plan_chunks(tokens: &[WordPieceToken]) -> Vec<Chunk> {
    let count = tokens.len();
    if count == 0 {
        return Vec::new();
    }

    let mut spans: Vec<(usize, usize)> = Vec::new();
    let mut start = 0usize;
    loop {
        let mut end = count.min(start + MAX_PIECES_PER_CHUNK);
        if end < count {
            let at_word = word_start_of(tokens, end);
            if at_word > start {
                end = at_word;
            }
        }
        spans.push((start, end));
        if end >= count {
            break;
        }
        let back = end.saturating_sub(CHUNK_OVERLAP);
        start = (start + 1).max(word_start_of(tokens, back));
    }

    let mut chunks: Vec<Chunk> = Vec::with_capacity(spans.len());
    for (index, &(chunk_start, chunk_end)) in spans.iter().enumerate() {
        let own_start = if index == 0 {
            0
        } else {
            chunks[index - 1].own_end
        };
        let own_end = if let Some(&(next_start, _)) = spans.get(index + 1) {
            let mid = next_start + (chunk_end.saturating_sub(next_start)) / 2;
            own_start.max(word_start_of(tokens, mid))
        } else {
            count
        };
        chunks.push(Chunk {
            start: chunk_start,
            end: chunk_end,
            own_start,
            own_end,
        });
    }
    chunks
}

fn code_point_at_utf16(units: &[u16], index: usize) -> (u32, usize) {
    let unit = units[index];
    if (0xd800..=0xdbff).contains(&unit)
        && index + 1 < units.len()
        && (0xdc00..=0xdfff).contains(&units[index + 1])
    {
        let high = u32::from(unit - 0xd800);
        let low = u32::from(units[index + 1] - 0xdc00);
        (0x10000 + (high << 10) + low, 2)
    } else {
        (u32::from(unit), 1)
    }
}

fn is_low_surrogate(unit: u16) -> bool {
    (0xdc00..=0xdfff).contains(&unit)
}

fn is_decimal_digit(cp: u32) -> bool {
    CodePointMapData::<GeneralCategory>::new().get32(cp) == GeneralCategory::DecimalNumber
}

fn contains_decimal_digit(units: &[u16]) -> bool {
    let mut i = 0;
    while i < units.len() {
        let (cp, width) = code_point_at_utf16(units, i);
        if is_decimal_digit(cp) {
            return true;
        }
        i += width;
    }
    false
}

fn trim_utf16(units: &[u16], start: usize, end: usize) -> (usize, usize) {
    let mut first = start.min(units.len());
    let mut last = end.min(units.len());
    while first < last {
        let (cp, width) = code_point_at_utf16(units, first);
        if is_letter_or_number(cp) {
            break;
        }
        first += width;
    }
    while last > first {
        let mut prev = last - 1;
        if prev > first && is_low_surrogate(units[prev]) {
            prev -= 1;
        }
        let (cp, _) = code_point_at_utf16(units, prev);
        if is_letter_or_number(cp) {
            break;
        }
        last = prev;
    }
    (first, last)
}

/// Matches `NUMBER_BEFORE = /(\p{Nd}{1,8}[A-Za-z]?)[ ,]*$/u` against `slice`.
/// Returns the UTF-16 offset within `slice` where the match begins.
fn match_number_before(slice: &[u16]) -> Option<usize> {
    let mut pos = slice.len();
    while pos > 0 && (slice[pos - 1] == u16::from(b' ') || slice[pos - 1] == u16::from(b',')) {
        pos -= 1;
    }
    if pos == 0 {
        return None;
    }
    // Optional trailing ASCII letter [A-Za-z]?
    let letter_pos =
        if pos > 0 && u8::try_from(slice[pos - 1]).is_ok_and(|b| b.is_ascii_alphabetic()) {
            pos - 1
        } else {
            pos
        };
    let mut digits = 0usize;
    let mut cursor = letter_pos;
    while cursor > 0 && digits < 8 {
        let mut prev = cursor - 1;
        if prev > 0 && is_low_surrogate(slice[prev]) {
            prev -= 1;
        }
        let (cp, _) = code_point_at_utf16(slice, prev);
        if is_decimal_digit(cp) {
            digits += 1;
            cursor = prev;
        } else {
            break;
        }
    }
    (digits >= 1).then_some(cursor)
}

/// Matches `NUMBER_AFTER = /^[ ,]*(\p{Nd}{1,8}[A-Za-z]?)/u` against `slice`.
/// Returns the matched UTF-16 length from the start of `slice`.
fn match_number_after(slice: &[u16]) -> Option<usize> {
    let mut pos = 0usize;
    while pos < slice.len() && (slice[pos] == u16::from(b' ') || slice[pos] == u16::from(b',')) {
        pos += 1;
    }
    let mut digits = 0usize;
    while pos < slice.len() && digits < 8 {
        let (cp, width) = code_point_at_utf16(slice, pos);
        if is_decimal_digit(cp) {
            digits += 1;
            pos += width;
        } else {
            break;
        }
    }
    if digits == 0 {
        return None;
    }
    if pos < slice.len() && u8::try_from(slice[pos]).is_ok_and(|b| b.is_ascii_alphabetic()) {
        pos += 1;
    }
    Some(pos)
}

fn is_joiner_only(slice: &[u16]) -> bool {
    slice
        .iter()
        .all(|&u| u == u16::from(b' ') || u == u16::from(b','))
}

struct DecodedWord {
    start: usize,
    end: usize,
    label: &'static str,
    probability: f64,
}

struct Run {
    kind: &'static str,
    last: usize,
    start: usize,
    end: usize,
    probabilities: Vec<f64>,
}

/// Decodes person names and street addresses from token label probabilities (`decodeEntities`).
///
/// `probabilities` is row-major `tokens.len() * LABELS.len()` after softmax.
pub fn decode_entities(
    text: &str,
    tokens: &[WordPieceToken],
    probabilities: &[f32],
) -> Vec<RecognizedEntity> {
    let units: Vec<u16> = text.encode_utf16().collect();
    decode_entities_utf16(&units, tokens, probabilities)
}

/// Decodes entities against UTF-16 code units directly.
pub fn decode_entities_utf16(
    units: &[u16],
    tokens: &[WordPieceToken],
    probabilities: &[f32],
) -> Vec<RecognizedEntity> {
    let label_count = LABELS.len();
    let mut words: Vec<DecodedWord> = Vec::new();

    for (index, token) in tokens.iter().enumerate() {
        if index > 0 && token.word == tokens[index - 1].word {
            if let Some(last) = words.last_mut() {
                last.end = token.end;
            }
            continue;
        }
        let base = index * label_count;
        if base + label_count > probabilities.len() {
            break;
        }
        let mut best = 0usize;
        for label in 1..label_count {
            if probabilities[base + label] > probabilities[base + best] {
                best = label;
            }
        }
        words.push(DecodedWord {
            start: token.start,
            end: token.end,
            label: LABELS[best],
            probability: f64::from(probabilities[base + best]),
        });
    }

    let mut runs: Vec<Run> = Vec::new();
    for (index, word) in words.iter().enumerate() {
        if word.label == "O" {
            continue;
        }
        let Some((prefix, kind)) = word.label.split_once('-') else {
            continue;
        };
        if prefix == "I" {
            if let Some(open) = runs.last_mut() {
                if open.kind == kind && open.last + 1 == index {
                    open.last = index;
                    open.end = word.end;
                    open.probabilities.push(word.probability);
                    continue;
                }
            }
        }
        runs.push(Run {
            kind,
            last: index,
            start: word.start,
            end: word.end,
            probabilities: vec![word.probability],
        });
    }

    let mut spans: Vec<RecognizedEntity> = Vec::new();
    for run in runs {
        let (mut start, mut end) = trim_utf16(units, run.start, run.end);
        if start >= end {
            continue;
        }
        let sum: f64 = run.probabilities.iter().sum();
        let score = sum / (run.probabilities.len() as f64);

        if run.kind == "PER" {
            spans.push(RecognizedEntity {
                data_type: RecognizedDataType::PersonName,
                start,
                end,
                score,
            });
            continue;
        }
        if run.kind != "LOC" {
            continue;
        }

        let before_from = start.saturating_sub(NUMBER_REACH);
        let before = match_number_before(&units[before_from..start]);
        let after_to = (end + NUMBER_REACH).min(units.len());
        let after = match_number_after(&units[end..after_to]);
        if !contains_decimal_digit(&units[start..end]) && before.is_none() && after.is_none() {
            continue;
        }
        if let Some(offset) = before {
            start = before_from + offset;
        }
        if let Some(len) = after {
            end += len;
        }
        spans.push(RecognizedEntity {
            data_type: RecognizedDataType::PostalAddress,
            start,
            end,
            score,
        });
    }

    spans.sort_by(|a, b| a.start.cmp(&b.start).then_with(|| a.end.cmp(&b.end)));

    let mut merged: Vec<RecognizedEntity> = Vec::new();
    for span in spans {
        if let Some(previous) = merged.last_mut() {
            if previous.data_type == span.data_type {
                let touches_or_joins = if span.start <= previous.end {
                    true
                } else {
                    let gap = &units[previous.end..span.start];
                    gap.len() <= 3 && is_joiner_only(gap)
                };
                if touches_or_joins {
                    previous.end = previous.end.max(span.end);
                    previous.score = previous.score.min(span.score);
                    continue;
                }
            }
        }
        merged.push(span);
    }
    merged
}

/// Converts each row of logits (`rows x labels`) into softmax probabilities in place (`softmaxRows`).
pub fn softmax_rows(values: &mut [f32], labels: usize) {
    if labels == 0 {
        return;
    }
    for row in values.chunks_exact_mut(labels) {
        let mut max_val = f32::NEG_INFINITY;
        for &v in row.iter() {
            if v > max_val {
                max_val = v;
            }
        }
        let mut sum = 0.0f32;
        for v in row.iter_mut() {
            let e = (*v - max_val).exp();
            *v = e;
            sum += e;
        }
        if sum > 0.0 {
            let inv = 1.0 / sum;
            for v in row.iter_mut() {
                *v *= inv;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct LabelledWord<'a> {
        text: &'a str,
        label: &'a str,
        probability: f32,
        pieces: usize,
        glue: Option<&'a str>,
    }

    fn w<'a>(text: &'a str, label: &'a str) -> LabelledWord<'a> {
        LabelledWord {
            text,
            label,
            probability: 0.9,
            pieces: 0,
            glue: None,
        }
    }

    fn o(text: &str) -> LabelledWord<'_> {
        w(text, "O")
    }

    fn decode_words(words: &[LabelledWord<'_>]) -> Vec<(RecognizedDataType, String, i64)> {
        let mut text = String::new();
        let mut tokens = Vec::new();
        let mut probs = Vec::new();
        for (idx, word) in words.iter().enumerate() {
            if idx > 0 {
                text.push_str(word.glue.unwrap_or(" "));
            }
            let start = text.encode_utf16().count();
            let pieces = 1 + word.pieces;
            let len = word.text.encode_utf16().count();
            text.push_str(word.text);
            for piece in 0..pieces {
                let p_start = start + (len * piece) / pieces;
                let p_end = start + (len * (piece + 1)) / pieces;
                let mut row = [0.0f32; 9];
                let lbl = if piece == 0 { word.label } else { "B-ORG" };
                let lbl_idx = LABELS.iter().position(|&l| l == lbl).unwrap_or(0);
                row[lbl_idx] = word.probability;
                row[0] += 1.0 - word.probability;
                tokens.push(WordPieceToken {
                    id: 1000 + idx as u32,
                    start: p_start,
                    end: p_end,
                    word: idx,
                });
                probs.extend_from_slice(&row);
            }
        }
        let units: Vec<u16> = text.encode_utf16().collect();
        decode_entities(&text, &tokens, &probs)
            .into_iter()
            .map(|e| {
                let slice = String::from_utf16_lossy(&units[e.start..e.end]);
                (e.data_type, slice, (e.score * 1000.0).round() as i64)
            })
            .collect()
    }

    #[test]
    fn decode_entities_matches_node_rules() {
        let mut gon = w("Gonzalez", "I-PER");
        gon.probability = 0.7;
        assert_eq!(
            decode_words(&[
                o("Refund"),
                o("approved"),
                o("for"),
                w("Maria", "B-PER"),
                gon
            ]),
            vec![(
                RecognizedDataType::PersonName,
                "Maria Gonzalez".to_string(),
                800
            )]
        );

        let mut split_word = w("Gonzalez", "B-PER");
        split_word.pieces = 2;
        assert_eq!(
            decode_words(&[split_word, o("called")]),
            vec![(RecognizedDataType::PersonName, "Gonzalez".to_string(), 900)]
        );

        // Street address with number before, after, inside, and bare cities dropped.
        let mut comma = o(",");
        comma.glue = Some("");
        assert_eq!(
            decode_words(&[
                w("Maria", "B-PER"),
                w("Gonzalez", "I-PER"),
                LabelledWord {
                    glue: Some(""),
                    ..o(",")
                },
                o("14"),
                w("Calle", "B-LOC"),
                w("Mayor", "I-LOC"),
                comma,
                w("Madrid", "B-LOC"),
            ]),
            vec![
                (
                    RecognizedDataType::PersonName,
                    "Maria Gonzalez".to_string(),
                    900
                ),
                (
                    RecognizedDataType::PostalAddress,
                    "14 Calle Mayor".to_string(),
                    900
                ),
            ]
        );

        assert_eq!(
            decode_words(&[w("Lindenstraße", "B-LOC"), o("23")]),
            vec![(
                RecognizedDataType::PostalAddress,
                "Lindenstraße 23".to_string(),
                900
            )]
        );
        assert_eq!(
            decode_words(&[w("Via", "B-LOC"), w("Roma", "I-LOC"), o("112b")]),
            vec![(
                RecognizedDataType::PostalAddress,
                "Via Roma 112b".to_string(),
                900
            )]
        );
        assert_eq!(
            decode_words(&[w("Keizersgracht 415-II", "B-LOC")]),
            vec![(
                RecognizedDataType::PostalAddress,
                "Keizersgracht 415-II".to_string(),
                900
            )]
        );
        assert!(decode_words(&[o("Deployed"), o("to"), w("Frankfurt", "B-LOC")]).is_empty());
        assert!(decode_words(&[w("Banco", "B-ORG"), w("2026-11-24", "B-DATE")]).is_empty());
        assert_eq!(
            decode_words(&[w("'Maria", "B-PER"), w("Gonzalez',", "I-PER")]),
            vec![(
                RecognizedDataType::PersonName,
                "Maria Gonzalez".to_string(),
                900
            )]
        );
        assert!(decode_words(&[w("--", "B-PER")]).is_empty());
        assert_eq!(
            decode_words(&[w("Maria😀", "B-PER")]),
            vec![(RecognizedDataType::PersonName, "Maria".to_string(), 900)]
        );
        assert!(decode_entities("", &[], &[]).is_empty());

        // Merge touching/comma-separated runs of same type.
        let mut b2 = w("Gonzalez", "B-PER");
        b2.probability = 0.6;
        assert_eq!(
            decode_words(&[w("Maria", "B-PER"), b2]),
            vec![(
                RecognizedDataType::PersonName,
                "Maria Gonzalez".to_string(),
                600
            )]
        );
    }

    #[test]
    fn plan_chunks_overlaps_on_word_boundaries_and_partitions_ownership() {
        assert!(plan_chunks(&[]).is_empty());
        let mut tokens = Vec::new();
        for w_idx in 0..300usize {
            tokens.push(WordPieceToken {
                id: 5,
                start: w_idx * 2,
                end: w_idx * 2 + 1,
                word: w_idx,
            });
            tokens.push(WordPieceToken {
                id: 6,
                start: w_idx * 2 + 1,
                end: w_idx * 2 + 2,
                word: w_idx,
            });
        }
        let chunks = plan_chunks(&tokens);
        assert!(chunks.len() >= 3);
        assert_eq!(chunks[0].own_start, 0);
        assert_eq!(chunks.last().map(|c| c.own_end), Some(tokens.len()));
        for pair in chunks.windows(2) {
            assert_eq!(pair[0].own_end, pair[1].own_start);
            assert!(pair[1].start < pair[0].end);
            // Chunk boundaries stay aligned to word starts.
            assert_eq!(pair[1].start % 2, 0);
        }

        let mut logits = [1.0f32, 2.0, 3.0];
        softmax_rows(&mut logits, 3);
        let sum: f32 = logits.iter().sum();
        assert!((sum - 1.0).abs() < 1e-5);
        assert!(logits[2] > logits[1] && logits[1] > logits[0]);
    }
}
