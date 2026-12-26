//! The sentences of a Data Security scan's warnings, for a test that holds what a scan writes
//! against them.

use std::path::Path;

/// Where the sentences are written, each with the values it holds.
const SENTENCES: &str = "packages/Common/Types/DataSecurity/ScanWarnings.ts";

/// The sentences of `ScanWarnings.ts`. The Dashboard finds the translation of a scan's warning
/// by its exact words, so that a warning worded otherwise stays in English for everybody.
#[derive(Debug)]
pub struct ScanWarnings {
    /// Each sentence by its key, in the order the Dashboard tries them.
    sentences: Vec<(String, Vec<Part>)>,
    /// The names of the formats a sentence may hold.
    formats: Vec<String>,
}

/// A part of a sentence: its own words, or a value of one kind.
#[derive(Debug)]
enum Part {
    Words(String),
    Count,
    Duration,
    Format,
    /// A name, or an error's own words.
    Text,
}

impl ScanWarnings {
    /// The sentences of this repository's Dashboard.
    pub fn read() -> std::io::Result<Self> {
        let repository = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
        Ok(Self::of(&std::fs::read_to_string(
            repository.join(SENTENCES),
        )?))
    }

    /// The key of the sentence that `warning` is, or `None` for one the Dashboard does not know.
    pub fn key_of(&self, warning: &str) -> Option<&str> {
        self.sentences
            .iter()
            .find(|(_, parts)| self.is_sentence(warning, parts))
            .map(|(key, _)| key.as_str())
    }

    /// Those of a scan's `warnings` that the Dashboard does not know.
    pub fn unknown<'w>(&self, warnings: &'w [String]) -> Vec<&'w str> {
        warnings
            .iter()
            .map(String::as_str)
            .filter(|warning| self.key_of(warning).is_none())
            .collect()
    }

    fn is_sentence(&self, text: &str, parts: &[Part]) -> bool {
        let Some((part, rest)) = parts.split_first() else {
            return text.is_empty();
        };
        let digits = text.bytes().take_while(u8::is_ascii_digit).count();
        match part {
            Part::Words(words) => text
                .strip_prefix(words.as_str())
                .is_some_and(|left| self.is_sentence(left, rest)),
            Part::Count => digits > 0 && self.is_sentence(&text[digits..], rest),
            Part::Duration => {
                digits > 0
                    && [" seconds", " second", " minutes", " minute"]
                        .iter()
                        .filter_map(|unit| text[digits..].strip_prefix(unit))
                        .any(|left| self.is_sentence(left, rest))
            }
            Part::Format => self
                .formats
                .iter()
                .filter_map(|format| text.strip_prefix(format.as_str()))
                .any(|left| self.is_sentence(left, rest)),
            Part::Text => text
                .char_indices()
                .map(|(at, letter)| at + letter.len_utf8())
                .any(|end| self.is_sentence(&text[end..], rest)),
        }
    }

    /// Reads the sentences out of `source`.
    fn of(source: &str) -> Self {
        let formats = between(source, "export const SCAN_FORMAT_NAMES", "\n];")
            .split("translationKey(\"")
            .skip(1)
            .filter_map(|name| Some(name.split_once('"')?.0.to_string()))
            .collect();
        let sentences = between(source, "export const SCAN_WARNINGS", "\n};")
            .split("\n  },")
            .filter_map(|entry| {
                let (key, entry) = entry.split_once(": {\n    english: translationKey(")?;
                let (_, english) = entry.split_once('"')?;
                let (english, entry) = english.split_once('"')?;
                let (_, values) = entry.split_once("values: {")?;
                Some((
                    key.split_whitespace().last()?.to_string(),
                    parts_of(english, values),
                ))
            })
            .collect();
        Self { sentences, formats }
    }
}

/// What stands in `source` after `start`, up to `end`.
fn between<'s>(source: &'s str, start: &str, end: &str) -> &'s str {
    source
        .split_once(start)
        .and_then(|(_, rest)| rest.split_once(end))
        .map_or("", |(inside, _)| inside)
}

/// A sentence in its parts: every other one is the name of a value, whose kind stands in
/// `values`.
fn parts_of(english: &str, values: &str) -> Vec<Part> {
    let kind_of = |name: &str| {
        values
            .split([',', '}'])
            .filter_map(|value| value.split_once(':'))
            .find(|(named, _)| named.trim() == name)
            .map_or("", |(_, kind)| kind.trim())
    };
    english
        .split("{{")
        .flat_map(|piece| piece.split("}}"))
        .enumerate()
        .map(|(at, piece)| match (at % 2, kind_of(piece)) {
            (0, _) => Part::Words(piece.to_string()),
            (_, "COUNT") => Part::Count,
            (_, "DURATION") => Part::Duration,
            (_, "FORMAT") => Part::Format,
            _ => Part::Text,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_sentence_of_the_dashboard_is_read() -> std::io::Result<()> {
        let source = std::fs::read_to_string(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../..")
                .join(SENTENCES),
        )?;
        let keys: Vec<&str> = between(&source, "export type ScanWarningKey =", ";")
            .split('"')
            .skip(1)
            .step_by(2)
            .collect();
        let warnings = ScanWarnings::read()?;
        let read: Vec<&str> = warnings
            .sentences
            .iter()
            .map(|(key, _)| key.as_str())
            .collect();
        assert!(!keys.is_empty());
        assert_eq!(read, keys);
        assert!(warnings.formats.iter().any(|format| format == "Parquet"));
        Ok(())
    }

    #[test]
    fn a_warning_is_known_by_its_exact_words_and_the_kinds_of_its_values() -> std::io::Result<()> {
        let warnings = ScanWarnings::read()?;
        for (warning, key) in [
            (
                "Could not read this service's logs in this scan; the next scan reads them again.",
                "telemetryServiceLogsUnread",
            ),
            (
                "12 tables were not sampled: the scan reads at most 200 tables.",
                "databaseTablesNotSampled",
            ),
            (
                "Could not sample shop.orders: permission denied: orders",
                "databaseCouldNotSampleTable",
            ),
            (
                "exports/*.bin: not scanned: Parquet is not supported yet",
                "patternFormatNotSupported",
            ),
            (
                "Names and street addresses were looked for in 3 of 40 free-text values: the scan's 2 minutes of model time ran out.",
                "modelScanTimeRanOut",
            ),
        ] {
            assert_eq!(warnings.key_of(warning), Some(key), "{warning}");
        }
        let unknown = [
            "Could not read logs during this telemetry scan.",
            "Could not read this service's logs in this scan; the next scan reads them again",
            "Some tables were not sampled: the scan reads at most 200 tables.",
            "exports/*.bin: not scanned: papyrus is not supported yet",
        ]
        .map(str::to_string);
        assert_eq!(warnings.unknown(&unknown), unknown);
        Ok(())
    }
}
