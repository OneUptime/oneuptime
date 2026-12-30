//! Which published release a version names.

use crate::js;

/// The version every development build reports.
const DEVELOPMENT_VERSION: &str = "1.0.0";

/// The most of a version that is read (`VersionUtil.normalize`).
const MAX_VERSION_LENGTH: usize = 100;

/// The release `version` names, as its images and Helm charts are tagged (Node's
/// `ProbeImage.getTag`): `18.3.0` for `v18.3.0` and for `18.3.0+5`. None for a pre-release, for a
/// development build and for what is no version: nothing is published under those.
pub fn published_release(version: &str) -> Option<String> {
    let version = js::utf16_prefix(js::trim(version), MAX_VERSION_LENGTH);
    let version = version.strip_prefix(['v', 'V']).unwrap_or(version);
    let (numbers, build) = match version.split_once('+') {
        Some((numbers, build)) => (numbers, Some(build)),
        None => (version, None),
    };
    if !build.is_none_or(are_identifiers) {
        return None;
    }
    let numbers: Vec<u64> = numbers.split('.').map(number).collect::<Option<_>>()?;
    let [major, minor, patch] = numbers[..] else {
        return None;
    };
    let release = format!("{major}.{minor}.{patch}");
    (release != DEVELOPMENT_VERSION).then_some(release)
}

/// One to ten digits (`\d{1,10}`).
fn number(text: &str) -> Option<u64> {
    let is_number = (1..=10).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_digit());
    is_number.then(|| text.parse().ok()).flatten()
}

/// Identifiers of letters, digits and `-` with dots between them, none empty.
fn are_identifiers(text: &str) -> bool {
    text.split('.')
        .all(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_release_is_named_as_its_images_and_charts_are_tagged() {
        for version in [
            "18.3.0",
            "v18.3.0",
            "V18.3.0",
            " v18.3.0+build-5.x ",
            "18.03.0",
        ] {
            assert_eq!(
                published_release(version).as_deref(),
                Some("18.3.0"),
                "{version}"
            );
        }
        let ten_digits = "1234567890.0.0";
        assert_eq!(published_release(ten_digits).as_deref(), Some(ten_digits));
    }

    #[test]
    fn what_is_no_release_names_none() {
        for version in [
            "",
            "unknown",
            "1.0.0",
            "v1.0.0+5",
            "18.3.0-rc.1",
            "18.3.0-test",
            "18.3.0+",
            "18.3",
            "1.2.3.4",
            "18.x.0",
            "12345678901.0.0",
        ] {
            assert_eq!(published_release(version), None, "{version}");
        }
        let long = format!("18.3.0+{}.", "5".repeat(100));
        assert_eq!(published_release(&long).as_deref(), Some("18.3.0"));
    }
}
