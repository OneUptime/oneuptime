//! Which release an installation follows, and whether a newer one is out:
//! Node's `ReleaseChannelUtil` (`Common/Types/UpdateCheck/ReleaseChannel.ts`)
//! and `VersionUtil` (`Common/Utils/VersionUtil.ts`), as a license answer
//! reads them.

use std::cmp::Ordering;

use ou_config::js;

/// A release channel (Node's `ReleaseChannel`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum ReleaseChannel {
    /// Every release (`"release"`).
    #[default]
    Release,
    /// Only the releases marked stable (`"stable"`).
    Stable,
}

/// What `UPDATE_CHANNEL` may start with: the image tag's prefix.
const ENTERPRISE_PREFIX: &str = "enterprise-";

impl ReleaseChannel {
    /// The channel a setting names (`fromSetting`): `stable` in any case,
    /// with or without the `enterprise-` of an image tag, is the stable
    /// channel; anything else, or nothing, every release.
    pub fn from_setting(value: Option<&str>) -> Self {
        let text = js::trim(value.unwrap_or_default()).to_lowercase();
        let tag = text.strip_prefix(ENTERPRISE_PREFIX).unwrap_or(&text);
        if tag == "stable" {
            Self::Stable
        } else {
            Self::Release
        }
    }

    /// The channel an installation follows (`getFollowed`): the stable one
    /// only where it is self-hosted and asks for it.
    pub fn followed(setting: Self, is_self_hosted: bool) -> Self {
        if is_self_hosted && setting == Self::Stable {
            Self::Stable
        } else {
            Self::Release
        }
    }

    /// The channel the update check stored (`fromStored`).
    pub fn from_stored(value: Option<&str>) -> Self {
        if value == Some("stable") {
            Self::Stable
        } else {
            Self::Release
        }
    }

    /// The newest release the update check stored, when it read it for the
    /// channel `self` is (`getLatestVersion`, `self` followed).
    pub fn latest_version<'a>(
        self,
        stored_channel: Option<&str>,
        stored_version: Option<&'a str>,
    ) -> Option<&'a str> {
        if Self::from_stored(stored_channel) != self {
            return None;
        }
        stored_version.filter(|version| !version.is_empty())
    }
}

/// The longest version string read (`maxVersionLength`).
const MAX_VERSION_LENGTH: usize = 100;

/// A version as `VersionUtil.parse` reads it: its numbers, and whether it
/// is a prerelease.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Version {
    numbers: (u64, u64, u64),
    is_prerelease: bool,
}

/// `VersionUtil.normalize`: trimmed, cut to its first 100 UTF-16 code units,
/// a leading `v` or `V` taken off.
fn normalize(value: &str) -> String {
    let cut = js::substring(js::trim(value), MAX_VERSION_LENGTH);
    match cut.strip_prefix(['v', 'V']) {
        Some(rest) => rest.to_string(),
        None => cut,
    }
}

/// 1 to 10 ASCII digits, as `\d{1,10}` takes them.
fn number(text: &str) -> Option<u64> {
    let valid = (1..=10).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_digit());
    valid.then(|| text.parse().ok()).flatten()
}

/// Dot-separated identifiers of `[0-9a-z-]`, in any case, none empty.
fn identifiers(text: &str) -> bool {
    text.split('.').all(|identifier| {
        !identifier.is_empty()
            && identifier
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    })
}

/// `VersionUtil.parse`: `major.minor.patch`, an optional `-prerelease` and
/// an optional `+build`, as its regular expression takes them.
fn parse(value: &str) -> Option<Version> {
    let normalized = normalize(value);
    let (head, build) = match normalized.split_once('+') {
        Some((head, build)) => (head, Some(build)),
        None => (normalized.as_str(), None),
    };
    let (core, prerelease) = match head.split_once('-') {
        Some((core, prerelease)) => (core, Some(prerelease)),
        None => (head, None),
    };
    if !build.into_iter().chain(prerelease).all(identifiers) {
        return None;
    }
    let mut parts = core.split('.');
    let numbers = (
        number(parts.next()?)?,
        number(parts.next()?)?,
        number(parts.next()?)?,
    );
    if parts.next().is_some() {
        return None;
    }
    Some(Version {
        numbers,
        is_prerelease: prerelease.is_some(),
    })
}

/// Whether `latest` is a release newer than `current`
/// (`VersionUtil.isUpdateAvailable`): never a prerelease, and never when
/// either is not a version. A release is newer than its own prerelease, as
/// `VersionUtil.compare` orders them.
pub fn is_update_available(current: Option<&str>, latest: Option<&str>) -> bool {
    let Some(latest) = latest.and_then(parse) else {
        return false;
    };
    if latest.is_prerelease {
        return false;
    }
    let Some(current) = current.and_then(parse) else {
        return false;
    };
    match latest.numbers.cmp(&current.numbers) {
        Ordering::Greater => true,
        Ordering::Less => false,
        Ordering::Equal => current.is_prerelease,
    }
}
