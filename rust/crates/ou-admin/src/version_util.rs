//! Release versions as the Node release reads them (`Common/Utils/VersionUtil`):
//! `11.5.13`, `v11.5.13`, `11.6.0-rc.1` and `11.5.13+sha` are versions, and
//! anything else (`unknown`, an empty text) is none, so it compares with
//! nothing.

use std::cmp::Ordering;

/// The longest text read as a version (`ColumnLength.ShortText`).
const MAX_VERSION_LENGTH: usize = 100;

/// A version's parts (`ParsedVersion`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedVersion {
    /// The major release.
    pub major: u64,
    /// The minor release.
    pub minor: u64,
    /// The patch.
    pub patch: u64,
    /// The `rc.1` of `11.6.0-rc.1`, as written; `None` for a release.
    pub prerelease: Option<String>,
}

/// `value` trimmed, cut to 100 characters, without one leading `v` (`normalize`).
fn normalize(value: &str) -> String {
    let cut = ou_config::js::substring(ou_config::js::trim(value), MAX_VERSION_LENGTH);
    match cut.strip_prefix(['v', 'V']) {
        Some(rest) => rest.to_string(),
        None => cut,
    }
}

/// One to ten digits (`\d{1,10}`).
fn number(part: &str) -> Option<u64> {
    (!part.is_empty() && part.len() <= 10 && part.bytes().all(|b| b.is_ascii_digit()))
        .then(|| part.parse().ok())
        .flatten()
}

/// Dot-separated identifiers of letters, digits and `-`, none empty
/// (`[0-9a-z-]+(?:\.[0-9a-z-]+)*`, case-insensitive).
fn is_identifiers(text: &str) -> bool {
    text.split('.').all(|identifier| {
        !identifier.is_empty()
            && identifier
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    })
}

/// The parts of `value`, or `None` when it is not a full major.minor.patch
/// version (`parse`).
pub fn parse(value: &str) -> Option<ParsedVersion> {
    let normalized = normalize(value);
    let (head, build) = match normalized.split_once('+') {
        Some((head, build)) => (head, Some(build)),
        None => (normalized.as_str(), None),
    };
    if build.is_some_and(|build| !is_identifiers(build)) {
        return None;
    }
    let (core, prerelease) = match head.split_once('-') {
        Some((core, prerelease)) => (core, Some(prerelease)),
        None => (head, None),
    };
    if prerelease.is_some_and(|prerelease| !is_identifiers(prerelease)) {
        return None;
    }
    let mut parts = core.split('.');
    let major = number(parts.next()?)?;
    let minor = number(parts.next()?)?;
    let patch = number(parts.next()?)?;
    if parts.next().is_some() {
        return None;
    }
    Some(ParsedVersion {
        major,
        minor,
        patch,
        prerelease: prerelease.map(str::to_string),
    })
}

/// Whether `value` is a version (`isValid`).
pub fn is_valid(value: &str) -> bool {
    parse(value).is_some()
}

/// The version as its parts spell it, without build metadata, or `None`
/// when it is not one (`canonicalize`).
pub fn canonicalize(value: &str) -> Option<String> {
    let parsed = parse(value)?;
    Some(match parsed.prerelease {
        Some(prerelease) => format!(
            "{}.{}.{}-{prerelease}",
            parsed.major, parsed.minor, parsed.patch
        ),
        None => format!("{}.{}.{}", parsed.major, parsed.minor, parsed.patch),
    })
}

/// Semver's order of two prereleases' identifiers: numbers by their value
/// and before words, then the longer list (`comparePrereleaseIdentifiers`).
fn compare_prerelease(a: &str, b: &str) -> Ordering {
    let mut left = a.split('.');
    let mut right = b.split('.');
    loop {
        match (left.next(), right.next()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(a), Some(b)) if a == b => {}
            (Some(a), Some(b)) => {
                let is_numeric = |text: &str| text.bytes().all(|b| b.is_ascii_digit());
                return match (is_numeric(a), is_numeric(b)) {
                    (true, true) => {
                        // `Number(a) < Number(b)`: their values, whatever their length.
                        let a = a.trim_start_matches('0');
                        let b = b.trim_start_matches('0');
                        match a.len().cmp(&b.len()).then_with(|| a.cmp(b)) {
                            Ordering::Less => Ordering::Less,
                            _ => Ordering::Greater,
                        }
                    }
                    (true, false) => Ordering::Less,
                    (false, true) => Ordering::Greater,
                    (false, false) => {
                        if a < b {
                            Ordering::Less
                        } else {
                            Ordering::Greater
                        }
                    }
                };
            }
        }
    }
}

/// How `a` compares with `b` as releases, or `None` when either is not a
/// version: never read as equal (`compare`).
pub fn compare(a: &str, b: &str) -> Option<Ordering> {
    let a = parse(a)?;
    let b = parse(b)?;
    let by_release = (a.major, a.minor, a.patch).cmp(&(b.major, b.minor, b.patch));
    if by_release != Ordering::Equal {
        return Some(by_release);
    }
    Some(match (a.prerelease.as_deref(), b.prerelease.as_deref()) {
        (None, None) => Ordering::Equal,
        (Some(a), Some(b)) if a == b => Ordering::Equal,
        // A release outranks its own prerelease.
        (None, Some(_)) => Ordering::Greater,
        (Some(_), None) => Ordering::Less,
        (Some(a), Some(b)) => compare_prerelease(a, b),
    })
}

/// Whether `a` is a newer release than `b` (`compare(a, b) === 1`).
pub fn is_newer(a: &str, b: &str) -> bool {
    compare(a, b) == Some(Ordering::Greater)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_are_read_as_the_node_release_reads_them() {
        assert_eq!(
            parse(" v18.8.0 "),
            Some(ParsedVersion {
                major: 18,
                minor: 8,
                patch: 0,
                prerelease: None
            })
        );
        assert_eq!(
            parse("18.9.0-rc.1+abc.def").and_then(|v| v.prerelease),
            Some("rc.1".to_string())
        );
        for not_a_version in [
            "",
            "unknown",
            "18.8",
            "18.8.0.1",
            "vv18.8.0",
            "18.8.0-",
            "18.8.0+",
            "18.8.x",
            "18.8.0-rc..1",
            "12345678901.0.0",
        ] {
            assert_eq!(parse(not_a_version), None, "{not_a_version}");
        }
        assert!(is_valid("V1.2.3"));
        assert_eq!(
            canonicalize("v18.9.0-rc.1+sha"),
            Some("18.9.0-rc.1".to_string())
        );
        assert_eq!(canonicalize("18.9.0"), Some("18.9.0".to_string()));
        assert_eq!(canonicalize("unknown"), None);
    }

    #[test]
    fn versions_compare_by_semver_precedence() {
        assert_eq!(compare("18.9.0", "18.8.0"), Some(Ordering::Greater));
        assert_eq!(compare("18.8.0", "18.10.0"), Some(Ordering::Less));
        assert_eq!(compare("v18.8.0", "18.8.0+build"), Some(Ordering::Equal));
        assert_eq!(compare("18.8.0", "18.8.0-rc.1"), Some(Ordering::Greater));
        assert_eq!(compare("18.8.0-rc.2", "18.8.0-rc.10"), Some(Ordering::Less));
        assert_eq!(
            compare("18.8.0-alpha", "18.8.0-alpha.1"),
            Some(Ordering::Less)
        );
        assert_eq!(compare("18.8.0-1", "18.8.0-alpha"), Some(Ordering::Less));
        assert_eq!(
            compare("18.8.0-beta", "18.8.0-alpha"),
            Some(Ordering::Greater)
        );
        assert_eq!(compare("unknown", "18.8.0"), None);
        assert!(is_newer("19.0.0", "18.8.0"));
        assert!(!is_newer("18.8.0", "18.8.0"));
        assert!(!is_newer("19.0.0", "unknown"));
    }
}
