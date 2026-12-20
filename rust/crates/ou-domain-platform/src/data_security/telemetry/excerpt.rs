//! A telemetry record's value around the data a finding is about, masked (Node's
//! `Utils/DataSecurity/OccurrenceExcerpt.ts` at `9d77202ce4e`).
//!
//! - The finding's own data is found with its own detectors and marked `Match`.
//! - Every other sensitive value any detector finds in the value is marked `Masked`, whatever the
//!   project turned off.
//! - The cut around the first match (`EXCERPT_CONTEXT_BEFORE` / `EXCERPT_CONTEXT_AFTER`) never
//!   splits a sensitive value or a UTF-16 surrogate pair, and strips control characters and ANSI
//!   terminal escapes from the surrounding plain text.

use ou_data_classifier::detector::DataTypeDetector;
use ou_data_classifier::detectors::{built_in_detectors, built_in_detectors_of};
use ou_data_classifier::field_name_hints::{hinted_data_type_ids, NameHints};
use ou_data_classifier::js::JsString;
use ou_data_classifier::masking::mask_value;
use ou_data_classifier::query_string_names::QUERY_NAME_DATA_TYPE_ID;
use ou_data_classifier::recognized_entity::RecognizedEntity;
use ou_data_classifier::text_scanner::{
    find_sensitive_values_with, Scanner, ScannerOptions, TextScanOptions,
};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

/// How many UTF-16 code units before the finding's data are kept (`EXCERPT_CONTEXT_BEFORE`).
pub const EXCERPT_CONTEXT_BEFORE: usize = 80;
/// How many UTF-16 code units after the finding's data are kept (`EXCERPT_CONTEXT_AFTER`).
pub const EXCERPT_CONTEXT_AFTER: usize = 160;
/// How far an edge may move to fall between words (`WORD_EDGE_REACH`).
const WORD_EDGE_REACH: usize = 16;

/// Kind of one segment in an occurrence excerpt (`DataSecurityOccurrenceExcerptPartKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum OccurrenceExcerptPartKind {
    /// Surrounding record text, stripped of control characters and ANSI escapes.
    Text,
    /// The finding's own matched sensitive value, masked.
    Match,
    /// Another sensitive value found in the same text, masked.
    Masked,
}

/// One segment of an occurrence excerpt (`DataSecurityOccurrenceExcerptPart`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OccurrenceExcerptPart {
    /// Segment kind.
    pub kind: OccurrenceExcerptPartKind,
    /// Rendered text.
    pub text: String,
}

/// Masked occurrence excerpt (`DataSecurityOccurrenceExcerpt`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OccurrenceExcerpt {
    /// Ordered parts of the excerpt.
    pub parts: Vec<OccurrenceExcerptPart>,
    /// True when text before the excerpt was omitted.
    pub is_cut_at_start: bool,
    /// True when text after the excerpt was omitted.
    pub is_cut_at_end: bool,
    /// Optional attribute key name (when a record holds multiple keys).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub field: Option<String>,
    /// Optional span event name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event: Option<String>,
}

/// Project-scoped options for masking and building occurrence excerpts.
#[derive(Debug, Clone)]
pub struct ExcerptOptions<'a> {
    /// The project's compiled custom detectors.
    pub custom_detectors: &'a [DataTypeDetector],
    /// Extra field-name hints for custom data types.
    pub extra_hints: &'a [NameHints],
    /// Data types disabled by the project.
    pub disabled_data_type_ids: &'a HashSet<String>,
    /// Normalized lowercase allowed values.
    pub allowed_values: &'a HashSet<String>,
}

/// Input for [`build_occurrence_excerpt`].
#[derive(Debug)]
pub struct BuildExcerptInput<'a> {
    /// Raw record value at the finding's location.
    pub value: &'a str,
    /// The finding's data type ID.
    pub data_type_id: &'a str,
    /// The finding's location path.
    pub location: &'a str,
    /// Optional field label to attach to the excerpt.
    pub field: Option<String>,
    /// Optional event name to attach to the excerpt.
    pub event: Option<String>,
    /// Project detector options.
    pub options: ExcerptOptions<'a>,
    /// Optional model-recognized entities when available.
    pub recognized: Option<&'a [RecognizedEntity]>,
}

#[derive(Debug, Clone)]
struct MarkedMatch {
    start: usize,
    end: usize,
    data_type_id: String,
    kind: OccurrenceExcerptPartKind,
    from_model: bool,
}

/// Masks a model-found value: first UTF-16 unit (or char) + `"****"` (`maskModelFoundValue`).
pub fn mask_model_found_value(value: &str) -> String {
    let trimmed = value.trim();
    let bounded: Vec<u16> = trimmed.encode_utf16().take(512).collect();
    if bounded.is_empty() {
        return String::new();
    }
    let first = String::from_utf16_lossy(&bounded[..1]);
    format!("{first}****")
}

fn mask_match(m: &MarkedMatch, text: &str) -> String {
    if m.from_model {
        mask_model_found_value(text)
    } else {
        mask_value(&m.data_type_id, text)
    }
}

fn is_whitespace_u16(code: u16) -> bool {
    matches!(code, 0x20 | 0x09 | 0x0a | 0x0d)
}

fn is_low_surrogate(code: u16) -> bool {
    (0xdc00..=0xdfff).contains(&code)
}

fn to_word_edge(units: &[u16], edge: usize, direction: isize, limit: usize) -> usize {
    for step in 0..=WORD_EDGE_REACH {
        let pos = edge as isize + (step as isize) * direction;
        if direction == 1 {
            if pos >= limit as isize || pos <= 0 {
                break;
            }
            let idx = (pos - 1) as usize;
            if units.get(idx).copied().is_some_and(is_whitespace_u16) {
                return pos as usize;
            }
        } else {
            if pos <= limit as isize || pos < 0 {
                break;
            }
            let idx = pos as usize;
            if units.get(idx).copied().is_some_and(is_whitespace_u16) {
                return idx;
            }
        }
    }
    edge
}

/// Strips ANSI terminal escape sequences and control characters, normalizing `\r\n` and `\r` to
/// `\n` (`toReadableText`).
pub fn to_readable_text(text: &str) -> String {
    let units: Vec<u16> = text.encode_utf16().collect();
    let mut out: Vec<u16> = Vec::with_capacity(units.len());
    let mut index = 0;
    while index < units.len() {
        let code = units[index];
        if code == 0x1b {
            let mut end = index + 1;
            if units.get(end) == Some(&(b'[' as u16)) {
                end += 1;
                while end < units.len() && end - index < 32 {
                    let inner = units[end];
                    end += 1;
                    if (0x40..=0x7e).contains(&inner) || inner < 0x20 {
                        break;
                    }
                }
            }
            index = end;
            continue;
        }
        if code == 0x0d {
            out.push(0x0a);
            index += if units.get(index + 1) == Some(&0x0a) {
                2
            } else {
                1
            };
            continue;
        }
        if (code < 0x20 && code != 0x0a && code != 0x09) || code == 0x7f {
            index += 1;
            continue;
        }
        out.push(code);
        index += 1;
    }
    String::from_utf16_lossy(&out)
}

fn slice_u16(units: &[u16], start: usize, end: usize) -> String {
    let s = start.min(units.len());
    let e = end.min(units.len()).max(s);
    String::from_utf16_lossy(&units[s..e])
}

/// Masks every sensitive value any built-in or custom detector finds in `value`
/// (`maskSensitiveText`), returning `(masked_text, is_masked)`.
pub fn mask_sensitive_text(value: &str, custom_detectors: &[DataTypeDetector]) -> (String, bool) {
    let scanner = if custom_detectors.is_empty() {
        Scanner::built_in().clone()
    } else {
        Scanner::new(ScannerOptions {
            custom_detectors: custom_detectors.to_vec(),
            ..ScannerOptions::default()
        })
    };
    let mut matches = find_sensitive_values_with(value, &scanner, &TextScanOptions::default());
    matches.sort_by_key(|m| m.start);
    let units: Vec<u16> = value.encode_utf16().collect();
    let mut text = String::new();
    let mut pos = 0usize;
    for m in &matches {
        if m.start < pos {
            continue;
        }
        text.push_str(&to_readable_text(&slice_u16(&units, pos, m.start)));
        text.push_str(&mask_value(
            &m.data_type_id,
            &slice_u16(&units, m.start, m.end),
        ));
        pos = m.end;
    }
    text.push_str(&to_readable_text(&slice_u16(&units, pos, units.len())));
    (text, !matches.is_empty())
}

fn without_overlaps(kept: &[MarkedMatch], candidates: Vec<MarkedMatch>) -> Vec<MarkedMatch> {
    candidates
        .into_iter()
        .filter(|candidate| {
            !kept
                .iter()
                .any(|m| candidate.start < m.end && m.start < candidate.end)
        })
        .collect()
}

/// Builds a masked occurrence excerpt around the first match of `data_type_id` in `value`
/// (`buildOccurrenceExcerpt`).
pub fn build_occurrence_excerpt(input: BuildExcerptInput<'_>) -> OccurrenceExcerpt {
    let value = input.value;
    let units: Vec<u16> = value.encode_utf16().collect();
    let location_js = JsString::from(input.location);
    let hinted: Vec<String> = hinted_data_type_ids(location_js.as_js(), input.options.extra_hints);
    let built_in = built_in_detectors_of(input.data_type_id);
    let own_detectors: Vec<DataTypeDetector> = if !built_in.is_empty() {
        built_in.to_vec()
    } else {
        input
            .options
            .custom_detectors
            .iter()
            .filter(|d| d.data_type_id() == input.data_type_id)
            .cloned()
            .collect()
    };

    let named = |parts: Vec<OccurrenceExcerptPart>, is_cut_at_start: bool, is_cut_at_end: bool| {
        OccurrenceExcerpt {
            parts,
            is_cut_at_start,
            is_cut_at_end,
            field: input.field.clone(),
            event: input.event.clone(),
        }
    };

    let recognized = input.recognized.unwrap_or(&[]);
    let own_recognized: Vec<RecognizedEntity> = recognized
        .iter()
        .filter(|e| e.data_type.id() == input.data_type_id)
        .copied()
        .collect();
    let reads_query_string_names = input.data_type_id == QUERY_NAME_DATA_TYPE_ID;

    let own: Vec<MarkedMatch> =
        if !own_detectors.is_empty() || !own_recognized.is_empty() || reads_query_string_names {
            let own_scanner = Scanner::new(ScannerOptions {
                detectors: Some(own_detectors),
                disabled_data_type_ids: input.options.disabled_data_type_ids.clone(),
                allowed_values: input.options.allowed_values.clone(),
                reads_query_string_names: Some(reads_query_string_names),
                ..ScannerOptions::default()
            });
            find_sensitive_values_with(
                value,
                &own_scanner,
                &TextScanOptions {
                    hinted_data_type_ids: &hinted,
                    recognized: &own_recognized,
                },
            )
            .into_iter()
            .filter(|m| m.data_type_id == input.data_type_id && !m.is_test_value)
            .map(|m| MarkedMatch {
                start: m.start,
                end: m.end,
                data_type_id: m.data_type_id,
                kind: OccurrenceExcerptPartKind::Match,
                from_model: m.is_from_model,
            })
            .collect()
        } else {
            Vec::new()
        };

    if own.is_empty() {
        let masked = if input.recognized.is_some() {
            mask_model_found_value(value)
        } else {
            mask_value(input.data_type_id, value.trim())
        };
        return named(
            vec![OccurrenceExcerptPart {
                kind: OccurrenceExcerptPartKind::Match,
                text: masked,
            }],
            false,
            false,
        );
    }

    // Every other sensitive value of any type, whatever the project turned off.
    let all_scanner = if input.options.custom_detectors.is_empty() {
        Scanner::built_in().clone()
    } else {
        let mut detectors = built_in_detectors().to_vec();
        detectors.extend(input.options.custom_detectors.iter().cloned());
        Scanner::new(ScannerOptions {
            detectors: Some(detectors),
            ..ScannerOptions::default()
        })
    };
    let all_found: Vec<MarkedMatch> = find_sensitive_values_with(
        value,
        &all_scanner,
        &TextScanOptions {
            hinted_data_type_ids: &hinted,
            recognized,
        },
    )
    .into_iter()
    .map(|m| MarkedMatch {
        start: m.start,
        end: m.end,
        data_type_id: m.data_type_id,
        kind: OccurrenceExcerptPartKind::Masked,
        from_model: m.is_from_model,
    })
    .collect();
    let others = without_overlaps(&own, all_found);
    let anchor = own[0].clone();
    let mut matches = own;
    matches.extend(others);
    matches.sort_by_key(|m| m.start);

    let mut start = anchor.start.saturating_sub(EXCERPT_CONTEXT_BEFORE);
    let mut end = (anchor.end + EXCERPT_CONTEXT_AFTER).min(units.len());

    if start > 0 {
        start = to_word_edge(&units, start, 1, anchor.start);
    }
    if end < units.len() {
        end = to_word_edge(&units, end, -1, anchor.end);
    }

    for m in &matches {
        if m.start < start && m.end > start {
            start = m.start;
        }
        if m.start < end && m.end > end {
            end = m.end;
        }
    }

    if start > 0 && units.get(start).copied().is_some_and(is_low_surrogate) {
        start -= 1;
    }
    if end < units.len() && units.get(end).copied().is_some_and(is_low_surrogate) {
        end += 1;
    }

    let mut parts: Vec<OccurrenceExcerptPart> = Vec::new();
    let mut position = start;
    let push_text = |parts: &mut Vec<OccurrenceExcerptPart>, raw: &str| {
        let readable = to_readable_text(raw);
        if readable.is_empty() {
            return;
        }
        if let Some(last) = parts
            .last_mut()
            .filter(|p| p.kind == OccurrenceExcerptPartKind::Text)
        {
            last.text.push_str(&readable);
        } else {
            parts.push(OccurrenceExcerptPart {
                kind: OccurrenceExcerptPartKind::Text,
                text: readable,
            });
        }
    };

    for m in &matches {
        if m.end <= start || m.start >= end {
            continue;
        }
        push_text(&mut parts, &slice_u16(&units, position, m.start));
        parts.push(OccurrenceExcerptPart {
            kind: m.kind,
            text: mask_match(m, &slice_u16(&units, m.start, m.end)),
        });
        position = m.end;
    }
    push_text(&mut parts, &slice_u16(&units, position, end));

    named(parts, start > 0, end < units.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn readable_text_strips_ansi_and_control_chars() {
        assert_eq!(
            to_readable_text("\x1b[31mError\x1b[0m:\r\nline\x00two\tok"),
            "Error:\nlinetwo\tok"
        );
    }

    #[test]
    fn excerpt_masks_own_match_and_neighboring_sensitive_values() {
        let empty = HashSet::new();
        let excerpt = build_occurrence_excerpt(BuildExcerptInput {
            value: "Sent invite to alice@acme.io from 8.8.4.4 today",
            data_type_id: "email-address",
            location: "body",
            field: None,
            event: None,
            options: ExcerptOptions {
                custom_detectors: &[],
                extra_hints: &[],
                disabled_data_type_ids: &empty,
                allowed_values: &empty,
            },
            recognized: None,
        });
        assert!(!excerpt.is_cut_at_start);
        assert!(!excerpt.is_cut_at_end);
        assert!(
            excerpt
                .parts
                .iter()
                .any(|p| p.kind == OccurrenceExcerptPartKind::Match && p.text.contains("a***@")),
            "parts={:?}",
            excerpt.parts
        );
        assert!(
            excerpt
                .parts
                .iter()
                .any(|p| p.kind == OccurrenceExcerptPartKind::Masked && p.text.contains("8.")),
            "parts={:?}",
            excerpt.parts
        );
        let joined: String = excerpt.parts.iter().map(|p| p.text.as_str()).collect();
        assert!(!joined.contains("alice@acme.io"));
        assert!(!joined.contains("8.8.4.4"));
    }

    #[test]
    fn mask_sensitive_text_reports_when_anything_was_masked() {
        let (safe, is_masked) = mask_sensitive_text("http.server.duration", &[]);
        assert_eq!(safe, "http.server.duration");
        assert!(!is_masked);

        let (masked, is_masked) = mask_sensitive_text("user.alice@example.com.calls", &[]);
        assert!(is_masked);
        assert!(!masked.contains("alice@example.com"));
    }
}
