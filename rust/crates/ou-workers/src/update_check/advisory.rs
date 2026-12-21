//! Security advisories as an installation keeps them, which of them affect
//! the version it runs and what to upgrade to, and the update status the
//! server answers with (Node's `Common/Types/UpdateCheck/SecurityAdvisory.ts`,
//! `Common/Utils/SecurityAdvisoryMatcher.ts` and
//! `Common/Types/UpdateCheck/UpdateStatus.ts`).
//!
//! Every value GitHub sends is checked and capped on the way in, and again
//! when the stored list is read back: an advisory's link is only ever an
//! `https://github.com/` address, its identifiers have GitHub's shape and
//! its text is plain and short.
//!
//! What a range means here (Node's matcher):
//! - a range with operators (`<= 14.0.66`) is taken at its word;
//! - a range that is one version with no operator (`10.0.23`) names the
//!   version the issue was found in: every version up to it is affected,
//!   and every one below the release that fixes it;
//! - a range that is missing or cannot be read falls back to the patched
//!   versions (below the fix, on the version's own major line); with
//!   neither, nobody can tell, and the advisory is never reported.

use super::releases::{
    self, NewerReleases, ReleaseBreakingChanges, ReleaseChannel, UpdateCheckFailure,
};
use super::stable_sort_by;
use super::version::{self, VersionRange};
use chrono::{DateTime, SecondsFormat, Utc};
use ou_config::js;
use serde_json::{json, Map, Value};
use std::cmp::Ordering;

/// The longest summary kept (`MAX_SUMMARY_LENGTH`).
pub const MAX_SUMMARY_LENGTH: usize = 300;

/// The longest version text kept (`MAX_VERSION_TEXT_LENGTH`).
pub const MAX_VERSION_TEXT_LENGTH: usize = 256;

/// The most vulnerabilities kept of one advisory
/// (`MAX_VULNERABILITIES_PER_ADVISORY`).
pub const MAX_VULNERABILITIES_PER_ADVISORY: usize = 20;

/// Longer than GitHub's longest repository address (`MAX_URL_LENGTH`).
const MAX_URL_LENGTH: usize = 512;

/// Where an advisory may link: GitHub's own pages, over HTTPS.
const GITHUB_ADVISORY_URL_PREFIX: &str = "https://github.com/";

/// Releases with a breaking change sent at most
/// (`MAX_BREAKING_RELEASES_SHOWN`).
pub const MAX_BREAKING_RELEASES_SHOWN: usize = 100;

/// How severe an advisory is (`SecurityAdvisorySeverity`), most severe
/// first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Severity {
    /// `critical`
    Critical,
    /// `high`
    High,
    /// `medium` (GitHub's `moderate`)
    Medium,
    /// `low`
    Low,
    /// GitHub left the severity out.
    Unknown,
}

impl Severity {
    /// A severity as GitHub or the stored list writes it.
    pub fn parse(value: Option<&str>) -> Self {
        let Some(value) = value else {
            return Self::Unknown;
        };
        match js::trim(value).to_lowercase().as_str() {
            "critical" => Self::Critical,
            "high" => Self::High,
            "medium" | "moderate" => Self::Medium,
            "low" => Self::Low,
            _ => Self::Unknown,
        }
    }

    /// As stored and sent.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Critical => "critical",
            Self::High => "high",
            Self::Medium => "medium",
            Self::Low => "low",
            Self::Unknown => "unknown",
        }
    }

    /// As the email names it (`SEVERITY_LABELS`).
    pub fn label(self) -> &'static str {
        match self {
            Self::Critical => "Critical",
            Self::High => "High",
            Self::Medium => "Medium",
            Self::Low => "Low",
            Self::Unknown => "Unrated",
        }
    }
}

/// The versions one package of an advisory affects, and the ones that fix
/// it, as GitHub writes them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Vulnerability {
    /// `< 12.0.34`, `>= 6.0.1, < 12.0.34`, `10.0.23`.
    pub vulnerable_version_range: Option<String>,
    /// `12.0.34`, `>= 12.0.14`.
    pub patched_versions: Option<String>,
}

/// A published advisory as the installation keeps it
/// (`GlobalConfig.securityAdvisories`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecurityAdvisory {
    /// `GHSA-xxxx-xxxx-xxxx`.
    pub ghsa_id: String,
    /// `CVE-2026-12345`, when one was assigned.
    pub cve_id: Option<String>,
    /// One line of plain text.
    pub summary: String,
    /// How severe it is.
    pub severity: Severity,
    /// The advisory on github.com.
    pub url: Option<String>,
    /// ISO 8601.
    pub published_at: Option<String>,
    /// What it affects.
    pub vulnerabilities: Vec<Vulnerability>,
}

/// Whether `value` is GitHub's advisory identifier (`isGhsaId`):
/// `GHSA` and three groups of four, any case.
pub fn is_ghsa_id(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() == 19
        && bytes[..4].eq_ignore_ascii_case(b"GHSA")
        && bytes[4..].chunks(5).all(|group| {
            group.first() == Some(&b'-') && group[1..].iter().all(u8::is_ascii_alphanumeric)
        })
}

/// As GitHub writes it: `GHSA-` and lower-case groups (`normalizeGhsaId`).
pub fn normalize_ghsa_id(value: &str) -> String {
    format!("GHSA{}", value.get(4..).unwrap_or_default().to_lowercase())
}

/// A CVE identifier, upper-cased, or `None` (`parseCveId`).
pub fn parse_cve_id(value: Option<&str>) -> Option<String> {
    let value = value?;
    if js::utf16_len(value) > 32 {
        return None;
    }
    let trimmed = js::trim(value);
    let bytes = trimmed.as_bytes();
    let is_cve = bytes.len() >= 13
        && bytes[..4].eq_ignore_ascii_case(b"CVE-")
        && bytes[4..8].iter().all(u8::is_ascii_digit)
        && bytes[8] == b'-'
        && (4..=10).contains(&bytes[9..].len())
        && bytes[9..].iter().all(u8::is_ascii_digit);
    is_cve.then(|| trimmed.to_uppercase())
}

/// An `https://github.com/` address as WHATWG serializes it, or `None`
/// (`parseUrl`).
pub fn parse_url(value: Option<&str>) -> Option<String> {
    let value = value?;
    if js::utf16_len(value) > MAX_URL_LENGTH {
        return None;
    }
    let trimmed = js::trim(value);
    if !trimmed.starts_with(GITHUB_ADVISORY_URL_PREFIX) {
        return None;
    }
    let url = url::Url::parse(trimmed).ok()?;
    (url.scheme() == "https" && url.host_str() == Some("github.com")).then(|| url.to_string())
}

/// `new Date(value)`'s time, in milliseconds since 1970, for a value of at
/// most 64 characters; `None` for anything that is no date.
pub fn parse_date_millis(value: &str) -> Option<i64> {
    if js::utf16_len(value) > 64 {
        return None;
    }
    let time = ou_sandbox::js::date::parse(value);
    // A time value is a whole number of milliseconds within ±8.64e15.
    (!time.is_nan()).then_some(time as i64)
}

/// `new Date(value).toISOString()`, or `None` for anything that is no date
/// (`parseDate`).
pub fn parse_date(value: Option<&str>) -> Option<String> {
    let time = parse_date_millis(value?)?;
    ou_sandbox::js::date::iso_string(time as f64)
}

/// A stored moment as JavaScript writes a `Date` (`toISOString`).
pub fn iso_of(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// Plain text on one line, at most `max_length` characters: control
/// characters and runs of white space become one space, and a longer text
/// ends with `…` (`parseText`).
pub fn parse_text(value: Option<&str>, max_length: usize) -> Option<String> {
    let value = value?;
    let mut text = String::new();
    let mut last_was_space = false;
    for ch in js::substring(value, max_length.saturating_mul(4)).chars() {
        let code = u32::from(ch);
        let is_space =
            code <= 0x20 || (0x7f..=0x9f).contains(&code) || code == 0x2028 || code == 0x2029;
        if is_space {
            if !last_was_space && !text.is_empty() {
                text.push(' ');
            }
            last_was_space = true;
            continue;
        }
        text.push(ch);
        last_was_space = false;
    }
    let text = js::trim(&text);
    if text.is_empty() {
        return None;
    }
    if js::utf16_len(text) > max_length {
        let cut = js::substring(text, max_length.saturating_sub(1));
        let kept = cut.trim_end_matches(js::is_whitespace);
        return Some(format!("{kept}…"));
    }
    Some(text.to_string())
}

/// A version range or list, as kept (`parseVersionText`).
pub fn parse_version_text(value: Option<&str>) -> Option<String> {
    let value = value?;
    if js::utf16_len(value) > MAX_VERSION_TEXT_LENGTH {
        return None;
    }
    parse_text(Some(value), MAX_VERSION_TEXT_LENGTH)
}

impl SecurityAdvisory {
    /// An advisory as stored (`toJSON`'s shape), or `None` when it is not
    /// one (`SecurityAdvisoryUtil.fromJSON`): read back, never trusted.
    pub fn from_json(value: &Value) -> Option<Self> {
        let json = value.as_object()?;
        let ghsa_id = json.get("ghsaId").and_then(Value::as_str)?;
        if !is_ghsa_id(ghsa_id) {
            return None;
        }
        let vulnerabilities = json
            .get("vulnerabilities")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .take(MAX_VULNERABILITIES_PER_ADVISORY)
                    .filter_map(Value::as_object)
                    .map(|item| Vulnerability {
                        vulnerable_version_range: parse_version_text(
                            item.get("vulnerableVersionRange").and_then(Value::as_str),
                        ),
                        patched_versions: parse_version_text(
                            item.get("patchedVersions").and_then(Value::as_str),
                        ),
                    })
                    .collect()
            })
            .unwrap_or_default();
        Some(Self {
            ghsa_id: normalize_ghsa_id(ghsa_id),
            cve_id: parse_cve_id(json.get("cveId").and_then(Value::as_str)),
            summary: parse_text(
                json.get("summary").and_then(Value::as_str),
                MAX_SUMMARY_LENGTH,
            )
            .unwrap_or_else(|| ghsa_id.to_string()),
            severity: Severity::parse(json.get("severity").and_then(Value::as_str)),
            url: parse_url(json.get("url").and_then(Value::as_str)),
            published_at: parse_date(json.get("publishedAt").and_then(Value::as_str)),
            vulnerabilities,
        })
    }

    /// Every advisory of a stored list that is one, once each
    /// (`fromJSONArray`).
    pub fn from_json_array(value: Option<&Value>) -> Vec<Self> {
        let Some(items) = value.and_then(Value::as_array) else {
            return Vec::new();
        };
        let mut advisories: Vec<Self> = Vec::new();
        for item in items {
            if let Some(advisory) = Self::from_json(item) {
                if !advisories
                    .iter()
                    .any(|kept| kept.ghsa_id == advisory.ghsa_id)
                {
                    advisories.push(advisory);
                }
            }
        }
        advisories
    }

    /// As stored (`toJSON`).
    pub fn to_json(&self) -> Value {
        json!({
            "ghsaId": self.ghsa_id,
            "cveId": self.cve_id,
            "summary": self.summary,
            "severity": self.severity.as_str(),
            "url": self.url,
            "publishedAt": self.published_at,
            "vulnerabilities": self.vulnerabilities.iter().map(|vulnerability| json!({
                "vulnerableVersionRange": vulnerability.vulnerable_version_range,
                "patchedVersions": vulnerability.patched_versions,
            })).collect::<Vec<Value>>(),
        })
    }
}

/// A published advisory that affects the running version
/// (`AffectingAdvisory`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AffectingAdvisory {
    /// `GHSA-xxxx-xxxx-xxxx`.
    pub ghsa_id: String,
    /// `CVE-...`, when one was assigned.
    pub cve_id: Option<String>,
    /// One line of plain text.
    pub summary: String,
    /// How severe it is.
    pub severity: Severity,
    /// The advisory on github.com.
    pub url: Option<String>,
    /// ISO 8601.
    pub published_at: Option<String>,
    /// The ranges, as GitHub writes them, that affect the version.
    pub affected_versions: Option<String>,
    /// The first release that fixes it for this installation.
    pub fixed_in: Option<String>,
}

impl AffectingAdvisory {
    /// As sent.
    pub fn to_json(&self) -> Value {
        json!({
            "ghsaId": self.ghsa_id,
            "cveId": self.cve_id,
            "summary": self.summary,
            "severity": self.severity.as_str(),
            "url": self.url,
            "publishedAt": self.published_at,
            "affectedVersions": self.affected_versions,
            "fixedIn": self.fixed_in,
        })
    }
}

/// Whether an advisory affects a version, and what fixes it
/// (`AdvisoryVerdict`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Verdict {
    /// `Some(true)`: affected; `Some(false)`: not; `None`: cannot tell.
    pub is_affected: Option<bool>,
    /// The first release that fixes it for the version, when known.
    pub fixed_in: Option<String>,
}

/// Whether one package's range affects `version` (`evaluateVulnerability`).
pub fn evaluate_vulnerability(version: &str, vulnerability: &Vulnerability) -> Verdict {
    if version::parse(version).is_none() {
        return Verdict {
            is_affected: None,
            fixed_in: None,
        };
    }
    let patched = version::parse_version_list(vulnerability.patched_versions.as_deref());
    let range: Option<VersionRange> =
        version::parse_range(vulnerability.vulnerable_version_range.as_deref());
    let mut fix_from_range = None;
    let is_affected = match &range {
        Some(range) if range.single_version.is_none() => {
            fix_from_range = version::exclusive_upper_bound(range);
            version::matches(range, version)
        }
        Some(VersionRange {
            single_version: Some(single),
            ..
        }) => Some(
            version::compare(version, single).is_some_and(|ordering| ordering != Ordering::Greater)
                || is_below_fix(version, &patched),
        ),
        _ if !patched.is_empty() => Some(is_below_fix(version, &patched)),
        _ => None,
    };
    if is_affected != Some(true) {
        return Verdict {
            is_affected,
            fixed_in: None,
        };
    }
    let fixed_in = first_above(version, &patched).or_else(|| {
        fix_from_range.filter(|fix| version::compare(fix, version) == Some(Ordering::Greater))
    });
    Verdict {
        is_affected: Some(true),
        fixed_in,
    }
}

/// Whether an advisory affects `version` - any of its packages' ranges
/// does - and the release that fixes them all, when each names one
/// (`evaluateAdvisory`).
pub fn evaluate_advisory(version: &str, advisory: &SecurityAdvisory) -> Verdict {
    let mut is_affected = Some(false);
    let mut fixes: Vec<Option<String>> = Vec::new();
    for vulnerability in &advisory.vulnerabilities {
        let verdict = evaluate_vulnerability(version, vulnerability);
        if verdict.is_affected == Some(true) {
            is_affected = Some(true);
            fixes.push(verdict.fixed_in);
        } else if verdict.is_affected.is_none() && is_affected == Some(false) {
            is_affected = None;
        }
    }
    if is_affected != Some(true) {
        return Verdict {
            is_affected: if advisory.vulnerabilities.is_empty() {
                None
            } else {
                is_affected
            },
            fixed_in: None,
        };
    }
    let Some(fixes) = fixes.into_iter().collect::<Option<Vec<String>>>() else {
        return Verdict {
            is_affected: Some(true),
            fixed_in: None,
        };
    };
    Verdict {
        is_affected: Some(true),
        fixed_in: version::sort_ascending(&fixes).pop(),
    }
}

/// Whether the advisory affects `version` (`isAffected`).
pub fn is_affected(version: &str, advisory: &SecurityAdvisory) -> bool {
    evaluate_advisory(version, advisory).is_affected == Some(true)
}

/// The advisories that affect `version`, most severe and newest first
/// (`getAffectingAdvisories`).
pub fn affecting_advisories(
    version: &str,
    advisories: &[SecurityAdvisory],
) -> Vec<AffectingAdvisory> {
    if version::parse(version).is_none() {
        return Vec::new();
    }
    let mut affecting: Vec<(&SecurityAdvisory, Option<String>)> = advisories
        .iter()
        .filter_map(|advisory| {
            let verdict = evaluate_advisory(version, advisory);
            (verdict.is_affected == Some(true)).then_some((advisory, verdict.fixed_in))
        })
        .collect();
    stable_sort_by(&mut affecting, |(a, _), (b, _)| {
        a.severity
            .cmp(&b.severity)
            .then_with(|| {
                b.published_at
                    .as_deref()
                    .unwrap_or_default()
                    .cmp(a.published_at.as_deref().unwrap_or_default())
            })
            .then_with(|| a.ghsa_id.cmp(&b.ghsa_id))
    });
    affecting
        .into_iter()
        .map(|(advisory, fixed_in)| AffectingAdvisory {
            ghsa_id: advisory.ghsa_id.clone(),
            cve_id: advisory.cve_id.clone(),
            summary: advisory.summary.clone(),
            severity: advisory.severity,
            url: advisory.url.clone(),
            published_at: advisory.published_at.clone(),
            affected_versions: describe_affected_versions(version, advisory),
            fixed_in,
        })
        .collect()
}

/// The release to upgrade to (`getRecommendedVersion`): the latest when no
/// known advisory affects it, else the first release none affects among the
/// fixes the advisories name. `None` when nothing affects `current`, it is
/// no version, or no release fixes everything yet. A fix above the latest
/// release is not out yet, as far as the installation knows - except on the
/// stable channel, where the latest release is the newest stable one and a
/// fix released since is still the one to take.
pub fn recommended_version(
    current: &str,
    latest: Option<&str>,
    advisories: &[SecurityAdvisory],
    is_stable_channel: bool,
) -> Option<String> {
    version::parse(current)?;
    let is_free = |candidate: &str| {
        advisories
            .iter()
            .all(|advisory| !is_affected(candidate, advisory))
    };
    if is_free(current) {
        return None;
    }
    let latest = version::canonicalize_opt(latest);
    let released_up_to = if is_stable_channel {
        None
    } else {
        latest.clone()
    };
    let is_above =
        |candidate: &str| version::compare(candidate, current) == Some(Ordering::Greater);
    if let Some(latest) = &latest {
        if is_above(latest) && is_free(latest) {
            return Some(latest.clone());
        }
    }
    let mut candidates: Vec<String> = Vec::new();
    let mut add = |candidate: String| {
        if !candidates.contains(&candidate) {
            candidates.push(candidate);
        }
    };
    for advisory in advisories {
        for vulnerability in &advisory.vulnerabilities {
            for fix in version::parse_version_list(vulnerability.patched_versions.as_deref()) {
                add(fix);
            }
            if let Some(bound) =
                version::parse_range(vulnerability.vulnerable_version_range.as_deref())
                    .and_then(|range| version::exclusive_upper_bound(&range))
            {
                add(bound);
            }
        }
    }
    version::sort_ascending(&candidates)
        .into_iter()
        .filter(|candidate| {
            is_above(candidate)
                && version::parse(candidate).is_some_and(|parsed| parsed.prerelease.is_none())
                && released_up_to.as_deref().is_none_or(|up_to| {
                    // `(compare(version, releasedUpTo) ?? 1) <= 0`.
                    version::compare(candidate, up_to)
                        .is_some_and(|ordering| ordering != Ordering::Greater)
                })
        })
        .find(|candidate| is_free(candidate))
}

/// Below the release that fixes it on `version`'s own major line, else
/// below the lowest fix (`isBelowFix`).
fn is_below_fix(version: &str, patched: &[String]) -> bool {
    let Some(first) = patched.first() else {
        return false;
    };
    let major = version::parse(version).map(|parsed| parsed.major);
    let fix = patched
        .iter()
        .find(|fix| version::parse(fix).map(|parsed| parsed.major) == major)
        .unwrap_or(first);
    version::compare(version, fix) == Some(Ordering::Less)
}

/// The lowest of the (ascending) versions above `version` (`firstAbove`).
fn first_above(version: &str, versions: &[String]) -> Option<String> {
    versions
        .iter()
        .find(|candidate| version::compare(candidate, version) == Some(Ordering::Greater))
        .cloned()
}

/// The ranges, as GitHub writes them, of the packages that affect
/// `version` (`describeAffectedVersions`).
fn describe_affected_versions(version: &str, advisory: &SecurityAdvisory) -> Option<String> {
    let mut ranges: Vec<&str> = Vec::new();
    for vulnerability in &advisory.vulnerabilities {
        let Some(range) = vulnerability
            .vulnerable_version_range
            .as_deref()
            .filter(|range| !range.is_empty())
        else {
            continue;
        };
        if evaluate_vulnerability(version, vulnerability).is_affected == Some(true)
            && !ranges.contains(&range)
        {
            ranges.push(range);
        }
    }
    (!ranges.is_empty()).then(|| ranges.join("; "))
}

/// Whether an installation should be upgraded (`UpdateState`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateState {
    /// An advisory affects the running version, and a release fixes it.
    SecurityUpdate,
    /// An advisory affects the running version, and no release fixes it yet.
    SecurityAdvisory,
    /// A newer release is out, and no advisory affects this version.
    UpdateAvailable,
    /// The latest release, as of the last check.
    UpToDate,
    /// Nothing to say: the check is off or has not answered, the build
    /// reports no version, or this is OneUptime Cloud.
    Unknown,
}

impl UpdateState {
    /// As sent.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::SecurityUpdate => "security-update",
            Self::SecurityAdvisory => "security-advisory",
            Self::UpdateAvailable => "update-available",
            Self::UpToDate => "up-to-date",
            Self::Unknown => "unknown",
        }
    }
}

/// What the daily check stored on `GlobalConfig`: the columns it writes,
/// as read back.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct StoredUpdateCheck {
    /// `latestReleaseVersion`: the newest release of the channel it was
    /// read for (canonical, `14.0.80`).
    pub latest_release_version: Option<String>,
    /// `latestReleasePublishedAt`.
    pub latest_release_published_at: Option<DateTime<Utc>>,
    /// `latestReleaseCheckedAt`: when GitHub last answered with it.
    pub latest_release_checked_at: Option<DateTime<Utc>>,
    /// `latestReleaseChannel`: `stable`, `release`, or none (the release
    /// channel, before a channel was kept).
    pub latest_release_channel: Option<String>,
    /// `securityAdvisories`: the published advisories, as
    /// [`SecurityAdvisory::to_json`] writes them.
    pub security_advisories: Option<Value>,
    /// `securityAdvisoriesCheckedAt`.
    pub security_advisories_checked_at: Option<DateTime<Utc>>,
    /// `securityAdvisoriesEmailed`: GHSA id to when its email went out.
    pub security_advisories_emailed: Option<Value>,
    /// `updateCheckLastAttemptAt`: when the check last asked, answered or
    /// not.
    pub update_check_last_attempt_at: Option<DateTime<Utc>>,
    /// `updateCheckLastFailure`: why that attempt failed.
    pub update_check_last_failure: Option<String>,
    /// `newerReleases`: the releases above the running version
    /// ([`NewerReleases::to_json`]).
    pub newer_releases: Option<Value>,
    /// `adminNotificationEmail`.
    pub admin_notification_email: Option<String>,
}

/// What the update status is built from (`BuildUpdateStatusData`).
#[derive(Debug, Clone, Copy)]
pub struct UpdateStatusInput<'a> {
    /// The version the server runs, as it reports it.
    pub current_version: &'a str,
    /// `DISABLE_UPDATE_CHECK`.
    pub is_update_check_disabled: bool,
    /// False on OneUptime Cloud, which is not told to upgrade itself.
    pub is_self_hosted: bool,
    /// The channel the installation follows.
    pub channel: ReleaseChannel,
    /// What the check stored; `None` before the first check, and on Cloud.
    pub stored: Option<&'a StoredUpdateCheck>,
}

/// The answer of `GET /global-config/update-status` (`UpdateStatus`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateStatus {
    /// Whether, and why, to upgrade.
    pub state: UpdateState,
    /// What the installation runs, as it reports it.
    pub current_version: String,
    /// False for a build that reports no release version.
    pub is_version_comparable: bool,
    /// `DISABLE_UPDATE_CHECK` is set.
    pub is_update_check_disabled: bool,
    /// The newest release of the channel followed.
    pub latest_version: Option<String>,
    /// When it came out.
    pub latest_version_published_at: Option<String>,
    /// Whether a newer release is out.
    pub is_update_available: bool,
    /// Whether taking it crosses a major version.
    pub is_major_upgrade: bool,
    /// The breaking changes of the releases in between, newest first.
    pub breaking_changes: Vec<ReleaseBreakingChanges>,
    /// How many in all.
    pub breaking_change_count: usize,
    /// Whether every release in between was read.
    pub are_breaking_changes_known: bool,
    /// When the first release above this version came out.
    pub newer_release_since: Option<String>,
    /// The release to upgrade to, when an advisory affects this version.
    pub recommended_version: Option<String>,
    /// Most severe first.
    pub advisories: Vec<AffectingAdvisory>,
    /// When GitHub last answered with the latest release.
    pub latest_version_checked_at: Option<String>,
    /// When GitHub last answered with the advisories.
    pub advisories_checked_at: Option<String>,
    /// When the check last asked.
    pub last_check_attempted_at: Option<String>,
    /// Why that attempt failed.
    pub last_check_failure: Option<UpdateCheckFailure>,
    /// The stable channel, when it is the one followed.
    pub is_stable_channel: bool,
}

impl UpdateStatus {
    /// As sent (`UpdateStatusUtil.toJSON`): `channel` only for the stable
    /// channel.
    pub fn to_json(&self) -> Value {
        let mut json = Map::new();
        json.insert("state".into(), json!(self.state.as_str()));
        json.insert("currentVersion".into(), json!(self.current_version));
        json.insert(
            "isVersionComparable".into(),
            json!(self.is_version_comparable),
        );
        json.insert(
            "isUpdateCheckDisabled".into(),
            json!(self.is_update_check_disabled),
        );
        json.insert("latestVersion".into(), json!(self.latest_version));
        json.insert(
            "latestVersionPublishedAt".into(),
            json!(self.latest_version_published_at),
        );
        json.insert("isUpdateAvailable".into(), json!(self.is_update_available));
        json.insert("isMajorUpgrade".into(), json!(self.is_major_upgrade));
        json.insert(
            "breakingChanges".into(),
            Value::Array(
                self.breaking_changes
                    .iter()
                    .map(ReleaseBreakingChanges::to_json)
                    .collect(),
            ),
        );
        json.insert(
            "breakingChangeCount".into(),
            json!(self.breaking_change_count),
        );
        json.insert(
            "areBreakingChangesKnown".into(),
            json!(self.are_breaking_changes_known),
        );
        json.insert("newerReleaseSince".into(), json!(self.newer_release_since));
        json.insert("recommendedVersion".into(), json!(self.recommended_version));
        json.insert(
            "advisories".into(),
            Value::Array(
                self.advisories
                    .iter()
                    .map(AffectingAdvisory::to_json)
                    .collect(),
            ),
        );
        json.insert(
            "latestVersionCheckedAt".into(),
            json!(self.latest_version_checked_at),
        );
        json.insert(
            "advisoriesCheckedAt".into(),
            json!(self.advisories_checked_at),
        );
        json.insert(
            "lastCheckAttemptedAt".into(),
            json!(self.last_check_attempted_at),
        );
        json.insert(
            "lastCheckFailure".into(),
            json!(self.last_check_failure.map(UpdateCheckFailure::as_str)),
        );
        if self.is_stable_channel {
            json.insert("channel".into(), json!(ReleaseChannel::Stable.as_str()));
        }
        Value::Object(json)
    }
}

/// The update status, from what the daily check stored and the version the
/// server runs now (`SecurityAdvisoryMatcher.buildUpdateStatus`), so it
/// follows an upgrade the moment the new version starts.
pub fn build_update_status(input: &UpdateStatusInput<'_>) -> UpdateStatus {
    let stored = input.stored;
    let current_version = js::substring(input.current_version, 100);
    let is_version_comparable = version::is_valid(&current_version);
    let is_checking = input.is_self_hosted && !input.is_update_check_disabled;
    let latest_version = version::canonicalize_opt(
        releases::latest_version(
            input.channel,
            stored.and_then(|stored| stored.latest_release_channel.as_deref()),
            stored.and_then(|stored| stored.latest_release_version.as_deref()),
        )
        .as_deref(),
    );
    let is_update_available =
        is_checking && version::is_update_available(&current_version, latest_version.as_deref());
    let advisories = if is_checking {
        SecurityAdvisory::from_json_array(
            stored.and_then(|stored| stored.security_advisories.as_ref()),
        )
    } else {
        Vec::new()
    };
    let affecting = if is_version_comparable {
        affecting_advisories(&current_version, &advisories)
    } else {
        Vec::new()
    };
    let recommended = if affecting.is_empty() {
        None
    } else {
        recommended_version(
            &current_version,
            latest_version.as_deref(),
            &advisories,
            input.channel == ReleaseChannel::Stable,
        )
    };
    let mut state = UpdateState::Unknown;
    if is_checking && is_version_comparable {
        state = if !affecting.is_empty() {
            if recommended.is_some() {
                UpdateState::SecurityUpdate
            } else {
                UpdateState::SecurityAdvisory
            }
        } else if is_update_available {
            UpdateState::UpdateAvailable
        } else if latest_version.is_some() {
            UpdateState::UpToDate
        } else {
            UpdateState::Unknown
        };
    }
    let range = is_update_available.then(|| {
        NewerReleases::range(
            stored.and_then(|stored| stored.newer_releases.as_ref()),
            &current_version,
            latest_version.as_deref(),
        )
    });
    let checked = |at: Option<DateTime<Utc>>| if is_checking { at.map(iso_of) } else { None };
    UpdateStatus {
        state,
        is_version_comparable,
        is_update_check_disabled: input.is_update_check_disabled,
        latest_version_published_at: checked(
            stored.and_then(|stored| stored.latest_release_published_at),
        ),
        is_update_available,
        is_major_upgrade: is_update_available
            && version::is_major_upgrade(&current_version, latest_version.as_deref()),
        breaking_changes: range
            .as_ref()
            .map(|range| {
                range
                    .breaking_changes
                    .iter()
                    .take(MAX_BREAKING_RELEASES_SHOWN)
                    .cloned()
                    .collect()
            })
            .unwrap_or_default(),
        breaking_change_count: range
            .as_ref()
            .map_or(0, |range| range.breaking_change_count),
        are_breaking_changes_known: range.as_ref().is_some_and(|range| range.is_known),
        newer_release_since: range.and_then(|range| range.newer_since),
        recommended_version: recommended,
        advisories: if state == UpdateState::Unknown {
            Vec::new()
        } else {
            affecting
        },
        latest_version_checked_at: checked(
            stored.and_then(|stored| stored.latest_release_checked_at),
        ),
        advisories_checked_at: checked(
            stored.and_then(|stored| stored.security_advisories_checked_at),
        ),
        last_check_attempted_at: checked(
            stored.and_then(|stored| stored.update_check_last_attempt_at),
        ),
        last_check_failure: if is_checking {
            UpdateCheckFailure::parse(
                stored.and_then(|stored| stored.update_check_last_failure.as_deref()),
            )
        } else {
            None
        },
        latest_version: if is_checking { latest_version } else { None },
        is_stable_channel: is_checking && input.channel == ReleaseChannel::Stable,
        current_version,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn advisory(range: &str, patched: Option<&str>) -> SecurityAdvisory {
        SecurityAdvisory {
            ghsa_id: "GHSA-aaaa-bbbb-0001".into(),
            cve_id: None,
            summary: "Advisory".into(),
            severity: Severity::High,
            url: None,
            published_at: Some("2026-10-01T00:00:00.000Z".into()),
            vulnerabilities: vec![Vulnerability {
                vulnerable_version_range: Some(range.into()),
                patched_versions: patched.map(Into::into),
            }],
        }
    }

    #[test]
    fn identifiers_links_dates_and_text_are_read_strictly() {
        assert!(is_ghsa_id("GHSA-9q6r-9h5m-572w"));
        assert!(is_ghsa_id("ghsa-9Q6R-9h5m-572w"));
        assert!(!is_ghsa_id("GHSA-9q6r-9h5m-572"));
        assert!(!is_ghsa_id("GHSA_9q6r-9h5m-572w"));
        assert_eq!(
            normalize_ghsa_id("ghsa-9Q6R-9h5m-572w"),
            "GHSA-9q6r-9h5m-572w"
        );
        assert_eq!(
            parse_cve_id(Some(" cve-2026-12345 ")).as_deref(),
            Some("CVE-2026-12345")
        );
        assert_eq!(parse_cve_id(Some("CVE-2026-123")), None);
        assert_eq!(
            parse_url(Some(
                "https://github.com/OneUptime/oneuptime/security/advisories/GHSA-aaaa-bbbb-cccc"
            ))
            .as_deref(),
            Some("https://github.com/OneUptime/oneuptime/security/advisories/GHSA-aaaa-bbbb-cccc")
        );
        assert_eq!(
            parse_url(Some("https://github.com/a b")).as_deref(),
            Some("https://github.com/a%20b")
        );
        assert_eq!(parse_url(Some("http://github.com/x")), None);
        assert_eq!(parse_url(Some("https://github.com.evil.io/x")), None);
        assert_eq!(
            parse_date(Some("2026-10-01T12:34:56Z")).as_deref(),
            Some("2026-10-01T12:34:56.000Z")
        );
        assert_eq!(
            parse_date(Some("2026-10-01")).as_deref(),
            Some("2026-10-01T00:00:00.000Z")
        );
        assert_eq!(parse_date(Some("garbage")), None);
        assert_eq!(
            parse_text(Some(" a\u{a0}\n\tb  "), 300).as_deref(),
            Some("a\u{a0} b")
        );
        assert_eq!(parse_text(Some("   "), 300), None);
        // `text.substring(0, max - 1).trimEnd()` and the ellipsis: `max` in all.
        let long = parse_text(Some(&"x ".repeat(400)), 300).unwrap_or_default();
        assert_eq!(js::utf16_len(&long), 300);
        assert!(long.ends_with("x…"));
        // A cut that ends in a space drops it.
        let spaced = format!("{} {}", "a".repeat(298), "b".repeat(10));
        let spaced = parse_text(Some(&spaced), 300).unwrap_or_default();
        assert_eq!(js::utf16_len(&spaced), 299);
        assert!(spaced.ends_with("a…"));
    }

    #[test]
    fn what_a_range_means() {
        let affected = |range: &str, patched: Option<&str>, version: &str| {
            evaluate_advisory(version, &advisory(range, patched))
        };
        assert_eq!(
            affected("<= 14.0.66", Some("14.0.67"), "14.0.66").is_affected,
            Some(true)
        );
        assert_eq!(
            affected("<= 14.0.66", Some("14.0.67"), "14.0.66")
                .fixed_in
                .as_deref(),
            Some("14.0.67")
        );
        assert_eq!(
            affected("<= 14.0.66", Some("14.0.67"), "14.0.67").is_affected,
            Some(false)
        );
        // One version names where it was found: below the fix is affected.
        assert_eq!(
            affected("10.0.23", Some("10.0.34"), "10.0.30").is_affected,
            Some(true)
        );
        assert_eq!(
            affected("10.0.23", Some("10.0.34"), "10.0.34").is_affected,
            Some(false)
        );
        // Unreadable: the patched versions decide, per major line.
        assert_eq!(
            affected("All versions", Some("9.0.10, 10.0.5"), "9.0.12").is_affected,
            Some(false)
        );
        assert_eq!(
            affected("All versions", Some("9.0.10, 10.0.5"), "10.0.3").is_affected,
            Some(true)
        );
        assert_eq!(affected("All versions", None, "10.0.3").is_affected, None);
        // A pre-release is earlier than its release.
        assert_eq!(
            affected("< 14.0.67", None, "14.0.67-rc.1").is_affected,
            Some(true)
        );
        assert_eq!(
            affected("< 14.0.67", None, "14.0.60").fixed_in.as_deref(),
            Some("14.0.67")
        );
    }

    #[test]
    fn the_recommended_release_is_the_first_one_nothing_affects() {
        let advisories = [advisory("< 14.0.67", Some("14.0.67")), {
            let mut second = advisory("< 14.0.70", Some("14.0.70"));
            second.ghsa_id = "GHSA-aaaa-bbbb-0002".into();
            second
        }];
        assert_eq!(
            recommended_version("14.0.60", Some("14.0.80"), &advisories, false).as_deref(),
            Some("14.0.80")
        );
        assert_eq!(
            recommended_version("14.0.60", Some("14.0.68"), &advisories, false),
            None
        );
        // On the stable channel a fix released since is still the one.
        assert_eq!(
            recommended_version("14.0.60", Some("14.0.68"), &advisories, true).as_deref(),
            Some("14.0.70")
        );
        assert_eq!(
            recommended_version("14.0.75", Some("14.0.80"), &advisories, false),
            None
        );
    }

    #[test]
    fn severity_json_sorting_status_and_edge_cases_match_node() {
        // Severity parse / as_str / label across every variant
        for (raw, expected, s, label) in [
            (Some("CRITICAL"), Severity::Critical, "critical", "Critical"),
            (Some("high"), Severity::High, "high", "High"),
            (Some("moderate"), Severity::Medium, "medium", "Medium"),
            (Some("medium"), Severity::Medium, "medium", "Medium"),
            (Some("low"), Severity::Low, "low", "Low"),
            (Some("weird"), Severity::Unknown, "unknown", "Unrated"),
            (None, Severity::Unknown, "unknown", "Unrated"),
        ] {
            let parsed = Severity::parse(raw);
            assert_eq!(parsed, expected);
            assert_eq!(parsed.as_str(), s);
            assert_eq!(parsed.label(), label);
        }

        // Guardrails on CVE, URL, date, version text lengths and None inputs
        assert_eq!(parse_cve_id(None), None);
        assert_eq!(parse_cve_id(Some(&"CVE-2026-".repeat(5))), None);
        assert_eq!(parse_url(None), None);
        assert_eq!(
            parse_url(Some(&format!("https://github.com/{}", "a".repeat(600)))),
            None
        );
        assert_eq!(parse_date_millis(&"2".repeat(65)), None);
        assert_eq!(parse_date(None), None);
        assert_eq!(parse_version_text(None), None);
        assert_eq!(parse_version_text(Some(&"1".repeat(300))), None);
        assert_eq!(
            parse_version_text(Some("<= 1.2.3")).as_deref(),
            Some("<= 1.2.3")
        );
        assert_eq!(parse_text(None, 10), None);

        // SecurityAdvisory::from_json / from_json_array / to_json
        assert_eq!(SecurityAdvisory::from_json(&json!("not-object")), None);
        assert_eq!(
            SecurityAdvisory::from_json(&json!({ "ghsaId": "bad" })),
            None
        );
        let many_vulns: Vec<Value> = (0..25)
            .map(|i| json!({ "vulnerableVersionRange": format!("< 1.0.{i}"), "patchedVersions": format!("1.0.{i}") }))
            .collect();
        let adv_json = json!({
            "ghsaId": "ghsa-1111-2222-3333",
            "cveId": "cve-2026-99999",
            "severity": "moderate",
            "url": "https://github.com/OneUptime/oneuptime/security/advisories/GHSA-1111-2222-3333",
            "publishedAt": "2026-10-02T00:00:00Z",
            "vulnerabilities": many_vulns
        });
        let parsed = SecurityAdvisory::from_json(&adv_json);
        assert!(parsed.is_some());
        if let Some(a) = parsed {
            assert_eq!(a.ghsa_id, "GHSA-1111-2222-3333");
            assert_eq!(a.summary, "ghsa-1111-2222-3333");
            assert_eq!(a.vulnerabilities.len(), MAX_VULNERABILITIES_PER_ADVISORY);
            let roundtrip = a.to_json();
            assert_eq!(roundtrip["ghsaId"], json!("GHSA-1111-2222-3333"));
        }
        assert!(SecurityAdvisory::from_json_array(None).is_empty());
        assert!(SecurityAdvisory::from_json_array(Some(&json!({}))).is_empty());
        let deduped = SecurityAdvisory::from_json_array(Some(&json!([adv_json, adv_json])));
        assert_eq!(deduped.len(), 1);

        // evaluate_vulnerability & evaluate_advisory edge cases
        let bad_ver = evaluate_vulnerability(
            "not-a-version",
            &Vulnerability {
                vulnerable_version_range: Some("< 2.0.0".into()),
                patched_versions: Some("2.0.0".into()),
            },
        );
        assert_eq!(bad_ver.is_affected, None);

        let empty_adv = SecurityAdvisory {
            ghsa_id: "GHSA-aaaa-bbbb-0099".into(),
            cve_id: None,
            summary: "Empty".into(),
            severity: Severity::Low,
            url: None,
            published_at: None,
            vulnerabilities: Vec::new(),
        };
        assert_eq!(evaluate_advisory("10.0.0", &empty_adv).is_affected, None);

        // Multi-vulnerability advisory: one unaffected, one unknown, one affected without fix -> fixed_in None
        let mixed_adv = SecurityAdvisory {
            ghsa_id: "GHSA-aaaa-bbbb-0098".into(),
            cve_id: None,
            summary: "Mixed".into(),
            severity: Severity::High,
            url: None,
            published_at: None,
            vulnerabilities: vec![
                Vulnerability {
                    vulnerable_version_range: Some("< 5.0.0".into()),
                    patched_versions: Some("5.0.0".into()),
                },
                Vulnerability {
                    vulnerable_version_range: Some("unparseable".into()),
                    patched_versions: None,
                },
                Vulnerability {
                    vulnerable_version_range: Some("<= 12.0.0".into()),
                    patched_versions: None,
                },
            ],
        };
        let mixed_v = evaluate_advisory("10.0.0", &mixed_adv);
        assert_eq!(mixed_v.is_affected, Some(true));
        assert_eq!(mixed_v.fixed_in, None);
        // On a version not hit by the 3rd vulnerability, the 2nd unknown turns verdict to None
        assert_eq!(evaluate_advisory("15.0.0", &mixed_adv).is_affected, None);

        // Fallback to lowest patched version when running major has no matching major fix
        let other_major = advisory("All versions", Some("12.0.0"));
        assert_eq!(
            evaluate_advisory("10.0.0", &other_major).is_affected,
            Some(true)
        );

        // affecting_advisories: invalid version -> empty; tie-breaking & duplicate ranges
        assert!(affecting_advisories("bad", std::slice::from_ref(&other_major)).is_empty());
        let mut a1 = advisory("< 15.0.0", Some("15.0.0"));
        a1.ghsa_id = "GHSA-aaaa-bbbb-0010".into();
        a1.severity = Severity::High;
        a1.published_at = Some("2026-10-01T00:00:00.000Z".into());
        a1.vulnerabilities.push(Vulnerability {
            vulnerable_version_range: None,
            patched_versions: None,
        });
        a1.vulnerabilities.push(Vulnerability {
            vulnerable_version_range: Some("< 15.0.0".into()),
            patched_versions: Some("15.0.0".into()),
        });
        let mut a2 = advisory("< 15.0.0", Some("15.0.0"));
        a2.ghsa_id = "GHSA-aaaa-bbbb-0009".into();
        a2.severity = Severity::High;
        a2.published_at = Some("2026-10-01T00:00:00.000Z".into());
        let mut a3 = advisory("< 15.0.0", Some("15.0.0"));
        a3.ghsa_id = "GHSA-aaaa-bbbb-0011".into();
        a3.severity = Severity::Critical;
        let aff = affecting_advisories("14.0.0", &[a1, a2, a3]);
        assert_eq!(aff.len(), 3);
        assert_eq!(aff[0].ghsa_id, "GHSA-aaaa-bbbb-0011");
        assert_eq!(aff[1].ghsa_id, "GHSA-aaaa-bbbb-0009");
        assert_eq!(aff[2].ghsa_id, "GHSA-aaaa-bbbb-0010");
        assert_eq!(aff[2].affected_versions.as_deref(), Some("< 15.0.0"));
        assert_eq!(aff[0].to_json()["severity"], json!("critical"));

        // recommended_version: invalid current & candidate from exclusive_upper_bound
        assert_eq!(recommended_version("bad", Some("15.0.0"), &[], false), None);
        let bound_only = advisory("< 14.0.72", None);
        assert_eq!(
            recommended_version("14.0.60", None, &[bound_only], false).as_deref(),
            Some("14.0.72")
        );

        // UpdateState::as_str & build_update_status + UpdateStatus::to_json across all 5 states
        assert_eq!(UpdateState::SecurityUpdate.as_str(), "security-update");
        assert_eq!(UpdateState::SecurityAdvisory.as_str(), "security-advisory");
        assert_eq!(UpdateState::UpdateAvailable.as_str(), "update-available");
        assert_eq!(UpdateState::UpToDate.as_str(), "up-to-date");
        assert_eq!(UpdateState::Unknown.as_str(), "unknown");

        let now = Utc::now();
        let stored_with_adv = StoredUpdateCheck {
            latest_release_version: Some("15.0.0".into()),
            latest_release_published_at: Some(now),
            latest_release_checked_at: Some(now),
            latest_release_channel: Some("stable".into()),
            security_advisories: Some(json!([advisory("< 14.5.0", Some("14.5.0")).to_json()])),
            security_advisories_checked_at: Some(now),
            security_advisories_emailed: None,
            update_check_last_attempt_at: Some(now),
            update_check_last_failure: Some("rate-limited".into()),
            newer_releases: Some(json!({
                "sinceVersion": "14.0.0",
                "checkedUpToVersion": "15.0.0",
                "areAllReleasesRead": true,
                "firstNewerReleasePublishedAt": iso_of(now),
                "breakingChanges": [{ "version": "15.0.0", "changes": ["Breaking DB change"] }]
            })),
            admin_notification_email: None,
        };
        let sec_upd = build_update_status(&UpdateStatusInput {
            current_version: "14.0.0",
            is_update_check_disabled: false,
            is_self_hosted: true,
            channel: ReleaseChannel::Stable,
            stored: Some(&stored_with_adv),
        });
        assert_eq!(sec_upd.state, UpdateState::SecurityUpdate);
        assert!(sec_upd.is_major_upgrade);
        assert!(sec_upd.is_stable_channel);
        let j = sec_upd.to_json();
        assert_eq!(j["state"], json!("security-update"));
        assert_eq!(j["channel"], json!("stable"));

        let no_fix_stored = StoredUpdateCheck {
            security_advisories: Some(json!([advisory("<= 14.0.0", None).to_json()])),
            ..StoredUpdateCheck::default()
        };
        let sec_adv = build_update_status(&UpdateStatusInput {
            current_version: "14.0.0",
            is_update_check_disabled: false,
            is_self_hosted: true,
            channel: ReleaseChannel::Release,
            stored: Some(&no_fix_stored),
        });
        assert_eq!(sec_adv.state, UpdateState::SecurityAdvisory);

        let avail = build_update_status(&UpdateStatusInput {
            current_version: "14.6.0",
            is_update_check_disabled: false,
            is_self_hosted: true,
            channel: ReleaseChannel::Stable,
            stored: Some(&stored_with_adv),
        });
        assert_eq!(avail.state, UpdateState::UpdateAvailable);

        let up_to_date = build_update_status(&UpdateStatusInput {
            current_version: "15.0.0",
            is_update_check_disabled: false,
            is_self_hosted: true,
            channel: ReleaseChannel::Stable,
            stored: Some(&stored_with_adv),
        });
        assert_eq!(up_to_date.state, UpdateState::UpToDate);

        let unknown_empty = build_update_status(&UpdateStatusInput {
            current_version: "15.0.0",
            is_update_check_disabled: false,
            is_self_hosted: true,
            channel: ReleaseChannel::Release,
            stored: None,
        });
        assert_eq!(unknown_empty.state, UpdateState::Unknown);

        let unknown_cloud = build_update_status(&UpdateStatusInput {
            current_version: "not-semver",
            is_update_check_disabled: true,
            is_self_hosted: false,
            channel: ReleaseChannel::Release,
            stored: Some(&stored_with_adv),
        });
        assert_eq!(unknown_cloud.state, UpdateState::Unknown);
        assert!(unknown_cloud.advisories.is_empty());
        assert!(unknown_cloud.to_json().get("channel").is_none());
    }
}
