//! The release channel an installation follows, the releases above the one
//! it runs and the breaking changes their notes list, and why a check
//! failed (Node's `Common/Types/UpdateCheck/{ReleaseChannel,NewerReleases,
//! ReleaseNotes,UpdateCheckFailure}.ts`).

use super::advisory::parse_date;
use super::stable_sort_by;
use super::version;
use ou_config::js;
use serde_json::{json, Value};
use std::cmp::Ordering;

/// The release channel an installation follows (`ReleaseChannel`, #12895).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ReleaseChannel {
    /// Every release, as soon as it is out: the default.
    #[default]
    Release,
    /// The newest release that has been out a week with no fix release.
    Stable,
}

/// What `Scripts/Release/StableChannel.js` puts on top of a stable
/// release's notes (`STABLE_RELEASE_LABEL`).
pub const STABLE_RELEASE_LABEL: &str = "<!-- oneuptime:stable-channel -->";

impl ReleaseChannel {
    /// As stored and sent.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Release => "release",
            Self::Stable => "stable",
        }
    }

    /// The channel `UPDATE_CHANNEL` names (`fromSetting`): `stable` and
    /// `enterprise-stable` are the stable channel's, anything else the
    /// release channel's.
    pub fn from_setting(value: Option<&str>) -> Self {
        let text = value
            .map(|value| js::trim(value).to_lowercase())
            .unwrap_or_default();
        let tag = text.strip_prefix("enterprise-").unwrap_or(&text);
        if tag == "stable" {
            Self::Stable
        } else {
            Self::Release
        }
    }

    /// The channel the update check follows (`getFollowed`): the setting's
    /// on a self-hosted installation; OneUptime Cloud reads the newest
    /// release.
    pub fn followed(setting: Self, is_self_hosted: bool) -> Self {
        if is_self_hosted && setting == Self::Stable {
            Self::Stable
        } else {
            Self::Release
        }
    }

    /// A channel as stored, the release channel for none (`fromStored`).
    pub fn from_stored(value: Option<&str>) -> Self {
        if value == Some("stable") {
            Self::Stable
        } else {
            Self::Release
        }
    }
}

/// Whether a release's notes carry the stable channel's label
/// (`isStableRelease`).
pub fn is_stable_release(notes: Option<&str>) -> bool {
    notes.is_some_and(|notes| notes.contains(STABLE_RELEASE_LABEL))
}

/// The newest release as stored, when it was read for the channel followed
/// now (`getLatestVersion`).
pub fn latest_version(
    followed: ReleaseChannel,
    stored_channel: Option<&str>,
    stored_version: Option<&str>,
) -> Option<String> {
    if ReleaseChannel::from_stored(stored_channel) != followed {
        return None;
    }
    stored_version
        .filter(|stored| !stored.is_empty())
        .map(ToString::to_string)
}

/// Why the last check could not read GitHub (`UpdateCheckFailure`): a code
/// the Admin Dashboard words, never text from outside.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateCheckFailure {
    /// GitHub refused the request for its limit.
    RateLimited,
    /// No answer at all.
    Unreachable,
    /// No answer within the time the check waits.
    TimedOut,
    /// An HTTP error other than the rate limit.
    HttpError,
    /// An answer, but not the shape GitHub sends.
    MalformedResponse,
}

impl UpdateCheckFailure {
    /// As stored and sent.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::RateLimited => "rate-limited",
            Self::Unreachable => "unreachable",
            Self::TimedOut => "timed-out",
            Self::HttpError => "http-error",
            Self::MalformedResponse => "malformed-response",
        }
    }

    /// A stored code, or `None` for anything else
    /// (`parseUpdateCheckFailure`).
    pub fn parse(value: Option<&str>) -> Option<Self> {
        [
            Self::RateLimited,
            Self::Unreachable,
            Self::TimedOut,
            Self::HttpError,
            Self::MalformedResponse,
        ]
        .into_iter()
        .find(|failure| Some(failure.as_str()) == value)
    }
}

/// The most releases kept: ten of GitHub's pages (`MAX_NEWER_RELEASES`).
pub const MAX_NEWER_RELEASES: usize = 1000;

/// A release lists at most this many breaking changes
/// (`MAX_BREAKING_CHANGES_PER_RELEASE`).
pub const MAX_BREAKING_CHANGES_PER_RELEASE: usize = 50;

/// A breaking change's title, at most (`MAX_BREAKING_CHANGE_LENGTH`).
pub const MAX_BREAKING_CHANGE_LENGTH: usize = 500;

/// One release above the running one (`NewerRelease`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewerRelease {
    /// Canonical: `18.4.0`.
    pub version: String,
    /// ISO, when GitHub said.
    pub published_at: Option<String>,
    /// As its notes list them.
    pub breaking_changes: Vec<String>,
}

/// What the update check stored on `GlobalConfig.newerReleases`
/// (`NewerReleases`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewerReleases {
    /// The version that ran when they were read: every release is above it.
    pub read_above: String,
    /// The newest release the read saw.
    pub newest_read: Option<String>,
    /// Whether the read reached `read_above`.
    pub is_complete: bool,
    /// Newest first.
    pub releases: Vec<NewerRelease>,
}

/// One release's breaking changes (`ReleaseBreakingChanges`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseBreakingChanges {
    /// Canonical.
    pub version: String,
    /// As its notes list them.
    pub breaking_changes: Vec<String>,
}

impl ReleaseBreakingChanges {
    /// As sent.
    pub fn to_json(&self) -> Value {
        json!({ "version": self.version, "breakingChanges": self.breaking_changes })
    }
}

/// What lies between the running release and the latest (`ReleaseRange`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ReleaseRange {
    /// Releases with a breaking change, newest first.
    pub breaking_changes: Vec<ReleaseBreakingChanges>,
    /// How many breaking changes there are in all.
    pub breaking_change_count: usize,
    /// Whether every release in between was read.
    pub is_known: bool,
    /// When the first release above the running one came out, when known.
    pub newer_since: Option<String>,
}

/// `VersionUtil.compare(left, right) ?? 0`.
fn compare_or_equal(left: &str, right: &str) -> Ordering {
    version::compare(left, right).unwrap_or(Ordering::Equal)
}

/// A breaking change list as stored, read strictly (`readBreakingChanges`).
pub fn read_breaking_changes(value: Option<&Value>) -> Vec<String> {
    let Some(items) = value.and_then(Value::as_array) else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(Value::as_str)
        .filter(|item| !js::trim(item).is_empty())
        .take(MAX_BREAKING_CHANGES_PER_RELEASE)
        .map(|item| js::substring(js::trim(item), MAX_BREAKING_CHANGE_LENGTH))
        .collect()
}

impl NewerReleases {
    /// What the update check stored, or `None` when it is not that
    /// (`fromJSON`).
    pub fn from_json(value: Option<&Value>) -> Option<Self> {
        let json = value?.as_object()?;
        let read_above = version::canonicalize_opt(json.get("readAbove").and_then(Value::as_str))?;
        let items = json.get("releases")?.as_array()?;
        let mut releases: Vec<NewerRelease> = Vec::new();
        for item in items.iter().take(MAX_NEWER_RELEASES) {
            let Some(item) = item.as_object() else {
                continue;
            };
            let Some(version) =
                version::canonicalize_opt(item.get("version").and_then(Value::as_str))
            else {
                continue;
            };
            if releases.iter().any(|release| release.version == version) {
                continue;
            }
            releases.push(NewerRelease {
                version,
                published_at: parse_date(item.get("publishedAt").and_then(Value::as_str)),
                breaking_changes: read_breaking_changes(item.get("breakingChanges")),
            });
        }
        let mut keyed: Vec<(Option<version::ParsedVersion>, NewerRelease)> = releases
            .into_iter()
            .map(|release| (version::parse(&release.version), release))
            .collect();
        stable_sort_by(&mut keyed, |(left, _), (right, _)| match (left, right) {
            (Some(left), Some(right)) => version::compare_parsed(right, left),
            _ => Ordering::Equal,
        });
        Some(Self {
            read_above,
            newest_read: version::canonicalize_opt(json.get("newestRead").and_then(Value::as_str)),
            is_complete: json.get("isComplete") == Some(&Value::Bool(true)),
            releases: keyed.into_iter().map(|(_, release)| release).collect(),
        })
    }

    /// As stored (`toJSON`).
    pub fn to_json(&self) -> Value {
        json!({
            "readAbove": self.read_above,
            "newestRead": self.newest_read,
            "isComplete": self.is_complete,
            "releases": self.releases.iter().map(|release| json!({
                "version": release.version,
                "publishedAt": release.published_at,
                "breakingChanges": release.breaking_changes,
            })).collect::<Vec<Value>>(),
        })
    }

    /// What lies above `current`, up to `latest`, as far as `stored` says
    /// (`getRange`): nothing to say is an empty range, known.
    pub fn range(stored: Option<&Value>, current: &str, latest: Option<&str>) -> ReleaseRange {
        let (Some(current), Some(latest)) = (
            version::canonicalize(current),
            version::canonicalize_opt(latest),
        ) else {
            return ReleaseRange {
                is_known: true,
                ..ReleaseRange::default()
            };
        };
        if !version::is_update_available(&current, Some(&latest)) {
            return ReleaseRange {
                is_known: true,
                ..ReleaseRange::default()
            };
        }
        let Some(stored) = Self::from_json(stored) else {
            return ReleaseRange::default();
        };
        let in_range: Vec<&NewerRelease> = stored
            .releases
            .iter()
            .filter(|release| {
                compare_or_equal(&release.version, &current) == Ordering::Greater
                    && compare_or_equal(&release.version, &latest) != Ordering::Greater
            })
            .collect();
        let breaking_changes: Vec<ReleaseBreakingChanges> = in_range
            .iter()
            .filter(|release| !release.breaking_changes.is_empty())
            .map(|release| ReleaseBreakingChanges {
                version: release.version.clone(),
                breaking_changes: release.breaking_changes.clone(),
            })
            .collect();
        let is_known = stored.is_complete
            && compare_or_equal(&stored.read_above, &current) != Ordering::Greater
            && stored
                .newest_read
                .as_deref()
                .is_some_and(|newest| compare_or_equal(newest, &latest) != Ordering::Less);
        // Newest first: the oldest in range is the first one out.
        let newer_since = if is_known {
            in_range
                .last()
                .and_then(|oldest| oldest.published_at.clone())
        } else {
            None
        };
        ReleaseRange {
            breaking_change_count: breaking_changes
                .iter()
                .map(|release| release.breaking_changes.len())
                .sum(),
            breaking_changes,
            is_known,
            newer_since,
        }
    }

    /// Whether the check is to read the releases above `current`
    /// (`isReadDue`): an update is out, and what is stored was read for
    /// another range.
    pub fn is_read_due(stored: Option<&Value>, current: &str, latest: Option<&str>) -> bool {
        let (Some(current), Some(latest)) = (
            version::canonicalize(current),
            version::canonicalize_opt(latest),
        ) else {
            return false;
        };
        if !version::is_update_available(&current, Some(&latest)) {
            return false;
        }
        let Some(stored) = Self::from_json(stored) else {
            return true;
        };
        compare_or_equal(&stored.read_above, &current) == Ordering::Greater
            || stored
                .newest_read
                .as_deref()
                .is_none_or(|newest| compare_or_equal(newest, &latest) == Ordering::Less)
    }
}

/// Whether `ch` ends a line to JavaScript's `.` (`\n`, `\r`, U+2028,
/// U+2029).
fn is_line_terminator(ch: char) -> bool {
    matches!(ch, '\n' | '\r' | '\u{2028}' | '\u{2029}')
}

/// What `\s+(.+)$` at the start of `text` captures, backtracking as the
/// expression does: white space, then the rest of the line.
fn after_spaces(text: &str) -> Option<&str> {
    let starts: Vec<usize> = text.char_indices().map(|(at, _)| at).collect();
    let spaces = text.chars().take_while(|ch| js::is_whitespace(*ch)).count();
    if spaces == 0 {
        return None;
    }
    let most = spaces.min(starts.len().saturating_sub(1));
    (1..=most)
        .rev()
        .map(|split| &text[starts[split]..])
        .find(|rest| !rest.is_empty() && !rest.chars().any(is_line_terminator))
}

/// A list item's marker: `[-*]` and white space, then what follows it.
fn after_marker(line: &str) -> Option<&str> {
    let rest = line.strip_prefix(['-', '*'])?;
    let after = rest.trim_start_matches(js::is_whitespace);
    (after.len() < rest.len()).then_some(after)
}

/// `^[-*]\s+\*\*(.+?):\*\*\s+(.+)$`: an area and its change.
fn area_and_text(line: &str) -> Option<(&str, &str)> {
    let inner = after_marker(line)?.strip_prefix("**")?;
    if inner.chars().next().is_some_and(is_line_terminator) {
        return None;
    }
    for (at, ch) in inner.char_indices().skip(1) {
        if is_line_terminator(ch) {
            return None;
        }
        if let Some(text) = inner[at..].strip_prefix(":**").and_then(after_spaces) {
            return Some((&inner[..at], text));
        }
    }
    None
}

/// `^[-*]\s+\*\*(.+?)\*\*\s*$`: an area alone, its changes under it.
fn area_alone(line: &str) -> Option<&str> {
    let inner = after_marker(line)?.strip_prefix("**")?;
    if inner.chars().next().is_some_and(is_line_terminator) {
        return None;
    }
    for (at, ch) in inner.char_indices().skip(1) {
        if is_line_terminator(ch) {
            return None;
        }
        if inner[at..]
            .strip_prefix("**")
            .is_some_and(|rest| rest.chars().all(js::is_whitespace))
        {
            return Some(&inner[..at]);
        }
    }
    None
}

/// `^\s+[-*]\s+(.+)$`: a change under an area.
fn nested_item(line: &str) -> Option<&str> {
    let rest = line.trim_start_matches(js::is_whitespace);
    if rest.len() == line.len() {
        return None;
    }
    after_spaces(rest.strip_prefix(['-', '*'])?)
}

/// `^[-*]\s+(.+)$`: a change with no area.
fn top_item(line: &str) -> Option<&str> {
    after_spaces(line.strip_prefix(['-', '*'])?)
}

/// `^##\s+(?:\S+\s+)?Breaking changes\s*$`, any case, of a trimmed line.
fn is_breaking_heading(line: &str) -> bool {
    let Some(rest) = line.strip_prefix("##") else {
        return false;
    };
    let body = rest.trim_start_matches(js::is_whitespace);
    if body.len() == rest.len() {
        return false;
    }
    let body = body.trim_end_matches(js::is_whitespace);
    let is_heading = |text: &str| text.eq_ignore_ascii_case("Breaking changes");
    if is_heading(body) {
        return true;
    }
    let Some(word_end) = body.find(js::is_whitespace) else {
        return false;
    };
    word_end > 0 && is_heading(body[word_end..].trim_start_matches(js::is_whitespace))
}

/// `^(#{1,2}\s|<details>)`, any case, of a trimmed line: the next section.
fn is_section_end(line: &str) -> bool {
    let after_hashes = |hashes: &str| {
        line.strip_prefix(hashes)
            .and_then(|rest| rest.chars().next())
            .is_some_and(js::is_whitespace)
    };
    after_hashes("#")
        || after_hashes("##")
        || line
            .as_bytes()
            .get(..9)
            .is_some_and(|start| start.eq_ignore_ascii_case(b"<details>"))
}

/// The text of a title as a person reads it (`toPlainText`): a commit
/// link as its hash, code spans and the notes' escapes taken off, white
/// space as single spaces.
pub fn to_plain_text(markdown: &str) -> String {
    let text = replace_commit_links(markdown);
    let text = take_off_code_spans(&text);
    let text = take_off_escapes(&text);
    let mut spaced = String::with_capacity(text.len());
    let mut in_space = false;
    for ch in text.chars() {
        if js::is_whitespace(ch) {
            if !in_space {
                spaced.push(' ');
            }
            in_space = true;
        } else {
            spaced.push(ch);
            in_space = false;
        }
    }
    js::trim(&spaced).to_string()
}

/// `/\[([0-9a-f]{7,40})\]\([^)]*\)/g` as `$1`.
fn replace_commit_links(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(ch) = rest.chars().next() {
        if ch == '[' {
            let after = &rest[1..];
            let hex = after
                .bytes()
                .take_while(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(b))
                .count();
            if (7..=40).contains(&hex) {
                if let Some(link) = after[hex..].strip_prefix("](") {
                    if let Some(close) = link.find(')') {
                        out.push_str(&after[..hex]);
                        rest = &link[close + 1..];
                        continue;
                    }
                }
            }
        }
        out.push(ch);
        rest = &rest[ch.len_utf8()..];
    }
    out
}

/// ``/`([^`]*)`/g`` as `$1`.
fn take_off_code_spans(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(ch) = rest.chars().next() {
        if ch == '`' {
            if let Some(close) = rest[1..].find('`') {
                out.push_str(&rest[1..1 + close]);
                rest = &rest[close + 2..];
                continue;
            }
        }
        out.push(ch);
        rest = &rest[ch.len_utf8()..];
    }
    out
}

/// ``/\\([\\*_~[\]`])/g`` as `$1`.
fn take_off_escapes(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            if let Some(next) = chars.next_if(|next| "\\*_~[]`".contains(*next)) {
                out.push(next);
                continue;
            }
        }
        out.push(ch);
    }
    out
}

/// The breaking changes a release's notes list, in their order, as plain
/// text; none without the "Breaking changes" section
/// (`ReleaseNotesUtil.getBreakingChanges`).
pub fn breaking_changes(notes: Option<&str>) -> Vec<String> {
    let Some(notes) = notes.filter(|notes| !notes.is_empty()) else {
        return Vec::new();
    };
    let lines: Vec<&str> = notes
        .split('\n')
        .map(|line| line.strip_suffix('\r').unwrap_or(line))
        .collect();
    let Some(start) = lines
        .iter()
        .position(|line| is_breaking_heading(js::trim(line)))
    else {
        return Vec::new();
    };
    let mut changes: Vec<String> = Vec::new();
    let mut add = |text: &str| {
        let plain = to_plain_text(text);
        if !plain.is_empty() && changes.len() < MAX_BREAKING_CHANGES_PER_RELEASE {
            changes.push(js::substring(&plain, MAX_BREAKING_CHANGE_LENGTH));
        }
    };
    let mut area: Option<&str> = None;
    for line in lines.iter().skip(start + 1) {
        if is_section_end(js::trim(line)) {
            break;
        }
        if let Some((item_area, text)) = area_and_text(line) {
            area = None;
            add(&format!("{item_area}: {text}"));
        } else if let Some(alone) = area_alone(line) {
            area = Some(alone);
        } else if let Some(text) = nested_item(line) {
            match area {
                Some(area) => add(&format!("{area}: {text}")),
                None => add(text),
            }
        } else if let Some(text) = top_item(line) {
            area = None;
            add(text);
        }
    }
    changes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn channels_read_as_node_reads_them() {
        assert_eq!(
            ReleaseChannel::from_setting(Some(" Enterprise-Stable ")),
            ReleaseChannel::Stable
        );
        assert_eq!(
            ReleaseChannel::from_setting(Some("18.2.1")),
            ReleaseChannel::Release
        );
        assert_eq!(ReleaseChannel::from_setting(None), ReleaseChannel::Release);
        assert_eq!(
            ReleaseChannel::followed(ReleaseChannel::Stable, false),
            ReleaseChannel::Release
        );
        assert_eq!(
            latest_version(ReleaseChannel::Stable, Some("release"), Some("1.2.3")),
            None
        );
        assert_eq!(
            latest_version(ReleaseChannel::Release, None, Some("1.2.3")).as_deref(),
            Some("1.2.3")
        );
        assert_eq!(
            UpdateCheckFailure::parse(Some("timed-out")),
            Some(UpdateCheckFailure::TimedOut)
        );
        assert_eq!(UpdateCheckFailure::parse(Some("nope")), None);
    }

    #[test]
    fn what_a_person_may_write_reads_as_the_notes_mean_it() {
        let read = |notes: &str| breaking_changes(Some(notes));
        assert!(read("").is_empty());
        assert!(read("## 🚀 Features\n\n- **Monitors:** New (#1)\n").is_empty());
        assert_eq!(
            read("## ⚠️ Breaking changes\n\n- **Forms:** Require incident create permissions to configure forms (#11833)\n"),
            ["Forms: Require incident create permissions to configure forms (#11833)"]
        );
        assert_eq!(
            read("## ⚠️ Breaking changes\n\n- **Security**\n  - Keep the keys encrypted (#9281)\n  - Webhook addresses are encrypted at rest (#9282)\n- A change with no area (#9300)\n"),
            [
                "Security: Keep the keys encrypted (#9281)",
                "Security: Webhook addresses are encrypted at rest (#9282)",
                "A change with no area (#9300)",
            ]
        );
        assert_eq!(
            read("## ⚠️ Breaking changes\n\n- **On-Call:** Let POST /api/acknowledge/\\* through, and set `ONEUPTIME_HTTP_HOST` ([b278bcf](https://github.com/OneUptime/oneuptime/commit/b278bcf0000000000000000000000000000000000))\n"),
            ["On-Call: Let POST /api/acknowledge/* through, and set ONEUPTIME_HTTP_HOST (b278bcf)"]
        );
        assert_eq!(
            read("## ⚠️ Breaking changes\n\n- **API:** One\n\n## ✨ New and improved\n\n- **API:** Not breaking\n"),
            ["API: One"]
        );
        assert_eq!(
            read("## ⚠️ Breaking changes\n\n- **API:** One\n<details>\n<summary>Maintenance</summary>\n\n- **CI:** Not breaking\n</details>\n"),
            ["API: One"]
        );
        assert_eq!(
            read("## Breaking changes\r\n\r\n- **API:** One\r\n- **Helm**\r\n  - Two\r\n"),
            ["API: One", "Helm: Two"]
        );
        assert_eq!(
            read("## ⚠️ Breaking changes\n\nRead these first.\n\n  - Nested, with no area\n- **Area**\n\n- Plain\n"),
            ["Nested, with no area", "Plain"]
        );
        assert!(read("Notes about ## ⚠️ Breaking changes\n- **API:** Not a section\n").is_empty());
        assert!(breaking_changes(None).is_empty());
    }

    #[test]
    fn at_most_fifty_changes_of_at_most_five_hundred_characters() {
        let mut notes = vec![
            "## ⚠️ Breaking changes".to_string(),
            String::new(),
            format!("- **Long:** {}", "x".repeat(MAX_BREAKING_CHANGE_LENGTH * 2)),
        ];
        notes.extend(
            (0..MAX_BREAKING_CHANGES_PER_RELEASE + 10)
                .map(|index| format!("- **Area:** Change {index}")),
        );
        let changes = breaking_changes(Some(&notes.join("\n")));
        assert_eq!(changes.len(), MAX_BREAKING_CHANGES_PER_RELEASE);
        assert_eq!(
            changes.first().map(String::len),
            Some(MAX_BREAKING_CHANGE_LENGTH)
        );
    }

    #[test]
    fn the_releases_in_between_are_known_only_when_all_were_read() {
        let stored = json!({
            "readAbove": "18.0.0",
            "newestRead": "18.2.0",
            "isComplete": true,
            "releases": [
                {"version": "18.1.0", "publishedAt": "2026-11-01T00:00:00.000Z", "breakingChanges": ["One"]},
                {"version": "v18.2.0", "publishedAt": "2026-11-08T00:00:00.000Z", "breakingChanges": []},
                {"version": "18.1.0", "publishedAt": null, "breakingChanges": ["Repeat"]},
                "not a release",
            ],
        });
        let range = NewerReleases::range(Some(&stored), "18.0.0", Some("18.2.0"));
        assert!(range.is_known);
        assert_eq!(range.breaking_change_count, 1);
        assert_eq!(
            range.newer_since.as_deref(),
            Some("2026-11-01T00:00:00.000Z")
        );
        assert!(!NewerReleases::is_read_due(
            Some(&stored),
            "18.0.0",
            Some("18.2.0")
        ));
        assert!(NewerReleases::is_read_due(
            Some(&stored),
            "18.0.0",
            Some("18.3.0")
        ));
        assert!(NewerReleases::is_read_due(None, "18.0.0", Some("18.3.0")));
        assert!(!NewerReleases::is_read_due(None, "18.3.0", Some("18.3.0")));
        let unknown = NewerReleases::range(None, "18.0.0", Some("18.2.0"));
        assert!(!unknown.is_known);
        assert!(NewerReleases::range(None, "18.2.0", Some("18.2.0")).is_known);
        let read = NewerReleases::from_json(Some(&stored)).map(|read| read.releases);
        assert_eq!(
            read.map(|releases| releases
                .into_iter()
                .map(|release| release.version)
                .collect::<Vec<_>>()),
            Some(vec!["18.2.0".to_string(), "18.1.0".to_string()])
        );
    }
}
