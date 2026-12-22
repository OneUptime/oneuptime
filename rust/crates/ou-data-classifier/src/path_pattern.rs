//! The shape of an object's name, so a bucket is sampled by kind, not by count (Node's
//! `PathPattern.ts`).
//!
//! A bucket of ten million objects is usually a handful of kinds written many times:
//! `exports/2026-10-27/users-0001.csv`, `exports/2026-10-28/users-0002.csv`. Reading a few objects
//! of each kind finds what the bucket holds; reading the first thousand names in order finds one
//! day's export. So every name is turned into its pattern - dates, UUIDs, long hex runs and numbers
//! each become "*" - and a scan samples a few recent objects of each pattern.

use crate::js::{JsStr, JsString};
use crate::regexp::Regex;
use std::sync::LazyLock;

/// The most characters of a name that are read.
const MAX_NAME_LENGTH: usize = 1_024;

/// What each part of a name's segment becomes, in order.
static REPLACEMENTS: LazyLock<[(Regex, &str); 6]> = LazyLock::new(|| {
    [
        (
            Regex::built_in(
                "[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}",
                "g",
            ),
            "*",
        ),
        // A date, and a time after it, that is its own run of digits: in 2026-10-27-00042 the 0004
        // of the sequence number is no time.
        (
            Regex::built_in(
                r"(?<![0-9])(?:19|20)[0-9]{2}-?(?:0[1-9]|1[0-2])-?(?:0[1-9]|[12][0-9]|3[01])(?:[T_ -]?[0-9]{2}[:-]?[0-9]{2}(?:[:-]?[0-9]{2})?(?:\.[0-9]{1,9})?Z?)?(?![0-9])",
                "g",
            ),
            "*",
        ),
        (
            Regex::built_in("(?<![A-Za-z0-9])[0-9a-fA-F]{8,64}(?![A-Za-z0-9])", "g"),
            "*",
        ),
        // A partition of a data lake: year=2026.
        (Regex::built_in("[=][^/]{1,128}", "g"), "=*"),
        (Regex::built_in("[0-9]{2,32}", "g"), "*"),
        (Regex::built_in(r"\*{2,64}", "g"), "*"),
    ]
});

/// An object's name as its pattern.
pub fn to_path_pattern(name: &str) -> String {
    let name = JsString::from(name);
    let segments: Vec<String> = name
        .as_js()
        .slice_to(MAX_NAME_LENGTH)
        .split("/")
        .into_iter()
        .map(|segment| {
            REPLACEMENTS
                .iter()
                .fold(JsString::from(segment), |segment, (pattern, with)| {
                    pattern.replace_all(segment.as_js(), |_| JsString::from(*with))
                })
                .to_string()
        })
        .collect();
    segments.join("/")
}

/// The extension of an object's name, lower-cased, without a compression suffix.
pub fn object_extension(name: &str) -> String {
    let base = JsString::from(name.rsplit('/').next().unwrap_or(name));
    let base = base.as_js().to_lower_case();
    let base = without_gzip_suffix(base.as_js());
    base.last_index_of(".")
        .filter(|dot| *dot > 0)
        .map(|dot| base.slice_from(dot + 1).to_string())
        .unwrap_or_default()
}

/// A name without the `.gz` it ends in.
pub(crate) fn without_gzip_suffix(name: JsStr<'_>) -> JsStr<'_> {
    if name.ends_with(".gz") {
        name.without_last(3)
    } else {
        name
    }
}

/// Whether a name says its object is gzipped.
pub fn is_gzip_name(name: &str) -> bool {
    name.to_lowercase().ends_with(".gz")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_of_one_kind_have_one_pattern() {
        for (name, pattern) in [
            ("exports/2026-10-27/users-0001.csv", "exports/*/users-*.csv"),
            (
                "logs/year=2026/month=10/app.log.gz",
                "logs/year=*/month=*/app.log.gz",
            ),
            ("a/3f2504e0-4f89-11d3-9a0c-0305e82c3301.json", "a/*.json"),
            ("backup_20261027T101530Z.sql", "backup_*.sql"),
            ("cache/deadbeefcafe.bin", "cache/*.bin"),
            ("report-2026-10-27-00042.pdf", "report-*-*.pdf"),
            ("plain/name.txt", "plain/name.txt"),
        ] {
            assert_eq!(to_path_pattern(name), pattern);
        }
    }

    #[test]
    fn an_extension_is_read_past_a_compression_suffix() {
        for (name, extension) in [
            ("a/b.CSV", "csv"),
            ("a/b.json.gz", "json"),
            ("a.b/c", ""),
            (".env", ""),
            ("x.tar.gz", "tar"),
            ("data.gz", ""),
        ] {
            assert_eq!(object_extension(name), extension, "{name}");
        }
        assert!(is_gzip_name("A.GZ") && !is_gzip_name("a.gzip"));
    }
}
