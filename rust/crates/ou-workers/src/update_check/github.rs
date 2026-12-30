//! The questions the daily update check asks GitHub, and nothing else
//! (Node's `Common/Server/Utils/UpdateCheck/GitHubUpdateCheck.ts`):
//!
//! - which OneUptime release is the latest (`releases/latest`) or, on the
//!   stable channel, the newest release labelled stable (`releases`);
//! - when an update is out, the releases above the running version and the
//!   breaking changes their notes list (`releases`);
//! - which security advisories OneUptime published
//!   (`security-advisories?state=published`).
//!
//! All are public, read without a token, and carry nothing about the
//! installation: the request names OneUptime as its User-Agent, never the
//! version it runs or its address. None ever fails the job: no route to
//! GitHub, a proxy that refuses, GitHub's limit of 60 requests an hour, a
//! timeout or an answer of another shape comes back as a
//! [`CheckFailure`], which the job records, keeping the last good answer.

use super::advisory::{
    self, SecurityAdvisory, Severity, Vulnerability, MAX_SUMMARY_LENGTH,
    MAX_VULNERABILITIES_PER_ADVISORY,
};
use super::releases::{
    self, NewerRelease, NewerReleases, ReleaseChannel, UpdateCheckFailure, MAX_NEWER_RELEASES,
};
use super::version;
use crate::execution::JobDeadline;
use chrono::{DateTime, Utc};
use ou_config::js;
use ou_http_kit::MeasuredRequestExt;
use serde_json::{Map, Value};
use std::cmp::Ordering;
use std::time::Duration;
use url::Url;

/// How long one request waits for GitHub (`REQUEST_TIMEOUT_IN_MS`).
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);

/// The most one answer may hold (`MAX_RESPONSE_BYTES`).
pub const MAX_RESPONSE_BYTES: usize = 10 * 1024 * 1024;

/// Advisories asked for per page (`ADVISORIES_PER_PAGE`).
pub const ADVISORIES_PER_PAGE: usize = 100;

/// Pages of advisories read at most, newest first (`MAX_ADVISORY_PAGES`).
pub const MAX_ADVISORY_PAGES: usize = 10;

/// Releases asked for per page (`RELEASES_PER_PAGE`).
pub const RELEASES_PER_PAGE: usize = 100;

/// Pages of releases read at most: as many releases as are kept
/// (`MAX_RELEASE_PAGES`).
pub const MAX_RELEASE_PAGES: usize = MAX_NEWER_RELEASES / RELEASES_PER_PAGE;

/// The Link header of a page, capped before it is read.
const MAX_LINK_HEADER_LENGTH: usize = 4096;

/// What GitHub is told of the request (`GITHUB_REQUEST_HEADERS`).
const GITHUB_REQUEST_HEADERS: [(&str, &str); 3] = [
    ("Accept", "application/vnd.github+json"),
    ("X-GitHub-Api-Version", "2022-11-28"),
    ("User-Agent", "OneUptime"),
];

/// Why a question went unanswered: the code the Admin Dashboard words, and
/// what happened, for the log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckFailure {
    /// The code stored on `updateCheckLastFailure`.
    pub failure: UpdateCheckFailure,
    /// What happened (logged at debug, never shown).
    pub detail: String,
}

impl CheckFailure {
    fn malformed(detail: impl Into<String>) -> Self {
        Self {
            failure: UpdateCheckFailure::MalformedResponse,
            detail: detail.into(),
        }
    }
}

/// The newest release of a channel (`LatestRelease`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LatestRelease {
    /// Canonical: `14.0.80`.
    pub version: String,
    /// When it came out, when GitHub said.
    pub published_at: Option<DateTime<Utc>>,
}

/// One answer: its JSON (`null` for a body that is none), and its Link
/// header.
#[derive(Debug)]
struct Answer {
    data: Value,
    link: Option<String>,
}

/// Asks GitHub, or the mirror the settings name.
#[derive(Debug, Clone)]
pub struct GitHubUpdateCheck {
    client: reqwest::Client,
    deadline: JobDeadline,
}

impl GitHubUpdateCheck {
    /// A client that waits 15 seconds for each answer, and gives up when
    /// the job's `deadline` passes.
    pub fn new(deadline: JobDeadline) -> Result<Self, String> {
        let client = ou_http_kit::trusting_process_roots(reqwest::Client::builder())
            .timeout(REQUEST_TIMEOUT)
            .build()
            .map_err(|err| format!("Could not build the update check's HTTP client: {err}"))?;
        Ok(Self { client, deadline })
    }

    /// The latest release (`fetchLatestRelease`).
    pub async fn fetch_latest_release(&self, url: &str) -> Result<LatestRelease, CheckFailure> {
        let answer = self.get(address(url, &[])?).await?;
        let Some(payload) = answer.data.as_object() else {
            return Err(CheckFailure::malformed(
                "The latest release answer is not a JSON object.",
            ));
        };
        let tag = payload.get("tag_name");
        let Some(version) = tag.and_then(Value::as_str).and_then(version::canonicalize) else {
            return Err(CheckFailure::malformed(format!(
                "The latest release is tagged \"{}\", which is not a version.",
                js::substring(&js_string(tag), 100)
            )));
        };
        Ok(LatestRelease {
            version,
            published_at: published_at(payload),
        })
    }

    /// The newest release of `channel` (`fetchChannelRelease`): GitHub's
    /// latest release on the release channel; the newest labelled stable on
    /// the stable channel, `None` while no release is.
    pub async fn fetch_channel_release(
        &self,
        channel: ReleaseChannel,
        latest_release_url: &str,
    ) -> Result<Option<LatestRelease>, CheckFailure> {
        if channel != ReleaseChannel::Stable {
            return self
                .fetch_latest_release(latest_release_url)
                .await
                .map(Some);
        }
        let Some(releases_url) = releases_url(latest_release_url) else {
            return Err(CheckFailure::malformed(
                "The latest release's address does not end in /releases/latest, so there is no list of releases to find the newest stable release in.",
            ));
        };
        self.fetch_newest_stable_release(&releases_url).await
    }

    /// The newest release labelled stable that is no draft or pre-release
    /// (`fetchNewestStableRelease`): on the first page that has one, up to
    /// 10 pages.
    pub async fn fetch_newest_stable_release(
        &self,
        url: &str,
    ) -> Result<Option<LatestRelease>, CheckFailure> {
        let mut newest: Option<LatestRelease> = None;
        for page in 1..=MAX_RELEASE_PAGES {
            let items = self.releases_page(url, page).await?;
            let mut read_on_page = 0usize;
            for json in items.iter().filter_map(release_shaped) {
                read_on_page += 1;
                if is_true(json.get("draft"))
                    || is_true(json.get("prerelease"))
                    || !releases::is_stable_release(json.get("body").and_then(Value::as_str))
                {
                    continue;
                }
                let Some(version) = json
                    .get("tag_name")
                    .and_then(Value::as_str)
                    .and_then(version::canonicalize)
                else {
                    continue;
                };
                let is_prerelease =
                    version::parse(&version).is_some_and(|parsed| parsed.prerelease.is_some());
                let is_not_newer = newest.as_ref().is_some_and(|newest| {
                    version::compare(&version, &newest.version).unwrap_or(Ordering::Equal)
                        != Ordering::Greater
                });
                if is_prerelease || is_not_newer {
                    continue;
                }
                newest = Some(LatestRelease {
                    version,
                    published_at: published_at(json),
                });
            }
            if !items.is_empty() && read_on_page == 0 {
                return Err(CheckFailure::malformed(
                    "The releases answer holds no release.",
                ));
            }
            if newest.is_some() || items.len() < RELEASES_PER_PAGE {
                break;
            }
        }
        Ok(newest)
    }

    /// The releases above `above_version`, newest first, with when each came
    /// out and the breaking changes its notes list (`fetchReleasesAbove`).
    /// Complete at the end of the page where it first meets `above_version`
    /// or an older release, or when GitHub has no more; one page that fails
    /// fails the read.
    pub async fn fetch_releases_above(
        &self,
        url: &str,
        above_version: &str,
    ) -> Result<NewerReleases, CheckFailure> {
        let Some(above) = version::canonicalize(above_version) else {
            return Err(CheckFailure::malformed(format!(
                "\"{}\" is not a version to read the releases above.",
                js::substring(above_version, 100)
            )));
        };
        let mut releases: Vec<NewerRelease> = Vec::new();
        let mut newest_read: Option<String> = None;
        let mut is_complete = false;
        for page in 1..=MAX_RELEASE_PAGES {
            let items = self.releases_page(url, page).await?;
            let mut read_on_page = 0usize;
            let mut is_at_or_below = false;
            for json in items.iter().filter_map(release_shaped) {
                read_on_page += 1;
                if is_true(json.get("draft")) || is_true(json.get("prerelease")) {
                    continue;
                }
                let Some(version) = json
                    .get("tag_name")
                    .and_then(Value::as_str)
                    .and_then(version::canonicalize)
                else {
                    continue;
                };
                if version::parse(&version).is_some_and(|parsed| parsed.prerelease.is_some()) {
                    continue;
                }
                let is_newest = newest_read.as_deref().is_none_or(|newest| {
                    version::compare(&version, newest) == Some(Ordering::Greater)
                });
                if is_newest {
                    newest_read = Some(version.clone());
                }
                if version::compare(&version, &above).unwrap_or(Ordering::Equal)
                    != Ordering::Greater
                {
                    is_at_or_below = true;
                    continue;
                }
                if releases.iter().any(|release| release.version == version)
                    || releases.len() >= MAX_NEWER_RELEASES
                {
                    continue;
                }
                releases.push(NewerRelease {
                    version,
                    published_at: advisory::parse_date(
                        json.get("published_at").and_then(Value::as_str),
                    ),
                    breaking_changes: releases::breaking_changes(
                        json.get("body").and_then(Value::as_str),
                    ),
                });
            }
            if !items.is_empty() && read_on_page == 0 {
                return Err(CheckFailure::malformed(
                    "The releases answer holds no release.",
                ));
            }
            if is_at_or_below || items.len() < RELEASES_PER_PAGE {
                is_complete = true;
                break;
            }
        }
        let read = NewerReleases {
            read_above: above,
            newest_read,
            is_complete,
            releases,
        };
        NewerReleases::from_json(Some(&read.to_json()))
            .ok_or_else(|| CheckFailure::malformed("The releases answer could not be read."))
    }

    /// Every published, not withdrawn, advisory, newest first, page by page
    /// as GitHub's Link header leads (`fetchPublishedSecurityAdvisories`);
    /// one page that fails fails the read.
    pub async fn fetch_published_security_advisories(
        &self,
        url: &str,
    ) -> Result<Vec<SecurityAdvisory>, CheckFailure> {
        let mut advisories: Vec<SecurityAdvisory> = Vec::new();
        let mut cursor: Option<String> = None;
        for _ in 0..MAX_ADVISORY_PAGES {
            let per_page = ADVISORIES_PER_PAGE.to_string();
            let mut params = vec![
                ("state", "published"),
                ("sort", "published"),
                ("direction", "desc"),
                ("per_page", per_page.as_str()),
            ];
            if let Some(cursor) = cursor.as_deref() {
                params.push(("after", cursor));
            }
            let answer = self.get(address(url, &params)?).await?;
            let Some(items) = answer.data.as_array() else {
                return Err(CheckFailure::malformed(
                    "The security advisories answer is not a JSON array.",
                ));
            };
            let mut read_on_page = 0usize;
            for item in items {
                if is_advisory_shaped(item) {
                    read_on_page += 1;
                }
                if let Some(advisory) = parse_advisory(item) {
                    if !advisories
                        .iter()
                        .any(|kept| kept.ghsa_id == advisory.ghsa_id)
                    {
                        advisories.push(advisory);
                    }
                }
            }
            if !items.is_empty() && read_on_page == 0 {
                return Err(CheckFailure::malformed(
                    "The security advisories answer holds no advisory.",
                ));
            }
            cursor = next_page_cursor(answer.link.as_deref());
            if cursor.is_none() || items.is_empty() {
                break;
            }
        }
        Ok(advisories)
    }

    /// One page of GitHub's list of releases.
    async fn releases_page(&self, url: &str, page: usize) -> Result<Vec<Value>, CheckFailure> {
        let per_page = RELEASES_PER_PAGE.to_string();
        let page = page.to_string();
        let answer = self
            .get(address(url, &[("per_page", &per_page), ("page", &page)])?)
            .await?;
        match answer.data {
            Value::Array(items) => Ok(items),
            _ => Err(CheckFailure::malformed(
                "The releases answer is not a JSON array.",
            )),
        }
    }

    /// One question, as Node's `API.get` asks it: an answer only for 200,
    /// at most 10 MiB, within 15 seconds and the job's time.
    async fn get(&self, url: Url) -> Result<Answer, CheckFailure> {
        let mut request = self.client.get(url.clone());
        for (name, value) in GITHUB_REQUEST_HEADERS {
            request = request.header(name, value);
        }
        let out_of_time = || CheckFailure {
            failure: UpdateCheckFailure::TimedOut,
            detail: format!("Could not reach {url}: the job ran out of time."),
        };
        let response = tokio::select! {
            biased;
            () = self.deadline.cancelled() => return Err(out_of_time()),
            response = request.send_measured() => response.map_err(|err| no_response(&url, &err))?,
        };
        let status = response.status();
        let header = |name: &str| {
            response
                .headers()
                .get(name)
                .and_then(|value| value.to_str().ok())
                .map(ToString::to_string)
        };
        let remaining = header("x-ratelimit-remaining");
        let link = header("link");
        let body = tokio::select! {
            biased;
            () = self.deadline.cancelled() => return Err(out_of_time()),
            body = read_capped(response, &url) => body?,
        };
        let data: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
        if status.as_u16() == 200 {
            return Ok(Answer { data, link });
        }
        let message = if status.is_success() {
            String::new()
        } else {
            error_message(&data)
        };
        let failure = if status.is_success() {
            UpdateCheckFailure::HttpError
        } else {
            classify_error_response(status.as_u16(), remaining.as_deref(), &message)
        };
        Err(CheckFailure {
            failure,
            detail: if message.is_empty() {
                format!("{url} answered {}", status.as_u16())
            } else {
                format!(
                    "{url} answered {}: {}",
                    status.as_u16(),
                    js::substring(&message, 500)
                )
            },
        })
    }
}

/// The body, refused past [`MAX_RESPONSE_BYTES`] as Node's
/// `maxContentLength` refuses it.
async fn read_capped(mut response: reqwest::Response, url: &Url) -> Result<Vec<u8>, CheckFailure> {
    let too_long = || CheckFailure {
        failure: UpdateCheckFailure::Unreachable,
        detail: format!(
            "Could not reach {url}: maxContentLength size of {MAX_RESPONSE_BYTES} exceeded"
        ),
    };
    if response
        .content_length()
        .is_some_and(|length| length > MAX_RESPONSE_BYTES as u64)
    {
        return Err(too_long());
    }
    let mut body: Vec<u8> = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|err| no_response(url, &err))?
    {
        if body.len() + chunk.len() > MAX_RESPONSE_BYTES {
            return Err(too_long());
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

/// Why a request that got no answer failed (`classifyNoResponse`): it
/// timed out, or GitHub could not be reached.
fn no_response(url: &Url, err: &reqwest::Error) -> CheckFailure {
    let message = err.to_string();
    let lowered = js::substring(&message, 500).to_lowercase();
    let failure =
        if err.is_timeout() || lowered.contains("timeout") || lowered.contains("timed out") {
            UpdateCheckFailure::TimedOut
        } else {
            UpdateCheckFailure::Unreachable
        };
    CheckFailure {
        failure,
        detail: format!("Could not reach {url}: {}", js::substring(&message, 500)),
    }
}

/// Why an HTTP error answer is a failure (`classifyErrorResponse`): GitHub's
/// rate limit - 429, or 403 with no requests remaining or a message that
/// says so - or any other error.
pub fn classify_error_response(
    status: u16,
    rate_limit_remaining: Option<&str>,
    message: &str,
) -> UpdateCheckFailure {
    if status == 429 {
        return UpdateCheckFailure::RateLimited;
    }
    if status == 403 {
        if rate_limit_remaining == Some("0") {
            return UpdateCheckFailure::RateLimited;
        }
        if js::substring(message, 500)
            .to_lowercase()
            .contains("rate limit")
        {
            return UpdateCheckFailure::RateLimited;
        }
    }
    UpdateCheckFailure::HttpError
}

/// What an error answer says (Node's `HTTPErrorResponse.message`): the first
/// of its `data`, `message` and `error` that says anything.
fn error_message(data: &Value) -> String {
    let Some(json) = data.as_object() else {
        return String::new();
    };
    ["data", "message", "error"]
        .into_iter()
        .map(|key| coerce_to_message(json.get(key)))
        .find(|message| !message.is_empty())
        .unwrap_or_default()
}

/// One value of an error answer as text (`coerceToMessage`).
fn coerce_to_message(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(text)) => text.clone(),
        Some(nested @ (Value::Object(_) | Value::Array(_))) => {
            let inner = nested
                .get("message")
                .filter(|message| !message.is_null())
                .or_else(|| nested.get("error"));
            match inner.and_then(Value::as_str) {
                Some(text) if !text.is_empty() => text.to_string(),
                _ => nested.to_string(),
            }
        }
        Some(other) => other.to_string(),
    }
}

/// Where GitHub lists the releases: the latest release's address without
/// its `/latest` (`getReleasesUrl`); `None` for an address that does not end
/// so.
pub fn releases_url(latest_release_url: &str) -> Option<String> {
    let address = Url::parse(latest_release_url).ok()?.to_string();
    let without = address
        .strip_suffix("/releases/latest/")
        .or_else(|| address.strip_suffix("/releases/latest"))?;
    Some(format!("{without}/releases"))
}

/// One advisory of GitHub's answer in the shape the installation keeps, or
/// `None` for a draft, a withdrawn one, or anything without GitHub's
/// identifier (`parseAdvisory`).
pub fn parse_advisory(value: &Value) -> Option<SecurityAdvisory> {
    if !is_advisory_shaped(value) {
        return None;
    }
    let json = value.as_object()?;
    // The list is asked for published advisories; a mirror may send others.
    if json
        .get("state")
        .is_some_and(|state| state.as_str() != Some("published"))
    {
        return None;
    }
    if is_truthy(json.get("withdrawn_at")) {
        return None;
    }
    let vulnerabilities = json
        .get("vulnerabilities")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .take(MAX_VULNERABILITIES_PER_ADVISORY)
                .filter(|item| matches!(item, Value::Object(_) | Value::Array(_)))
                .map(|item| Vulnerability {
                    vulnerable_version_range: advisory::parse_version_text(
                        item.get("vulnerable_version_range").and_then(Value::as_str),
                    ),
                    patched_versions: advisory::parse_version_text(
                        item.get("patched_versions").and_then(Value::as_str),
                    ),
                })
                .collect()
        })
        .unwrap_or_default();
    let ghsa_id = advisory::normalize_ghsa_id(json.get("ghsa_id").and_then(Value::as_str)?);
    Some(SecurityAdvisory {
        cve_id: advisory::parse_cve_id(json.get("cve_id").and_then(Value::as_str)),
        summary: advisory::parse_text(
            json.get("summary").and_then(Value::as_str),
            MAX_SUMMARY_LENGTH,
        )
        .unwrap_or_else(|| ghsa_id.clone()),
        severity: Severity::parse(json.get("severity").and_then(Value::as_str)),
        url: advisory::parse_url(json.get("html_url").and_then(Value::as_str)),
        published_at: advisory::parse_date(json.get("published_at").and_then(Value::as_str)),
        vulnerabilities,
        ghsa_id,
    })
}

/// The cursor of the page after this one, from GitHub's Link header
/// (`rel="next"`, its `after` parameter): only the cursor is taken, the
/// next page is asked of the configured address (`getNextPageCursor`).
pub fn next_page_cursor(link: Option<&str>) -> Option<String> {
    let link = link?;
    if link.is_empty() || js::utf16_len(link) > MAX_LINK_HEADER_LENGTH {
        return None;
    }
    for part in link.split(',') {
        let mut pieces = part.split(';');
        let target = pieces.next().unwrap_or_default();
        let is_next = pieces.any(|parameter| js::trim(parameter).to_lowercase() == "rel=\"next\"");
        if !is_next || target.is_empty() {
            continue;
        }
        let address = js::trim(target);
        let Some(inner) = address
            .strip_prefix('<')
            .and_then(|rest| rest.strip_suffix('>'))
        else {
            continue;
        };
        let Ok(url) = Url::parse(inner) else {
            return None;
        };
        let cursor = url
            .query_pairs()
            .find(|(key, _)| key == "after")
            .map(|(_, value)| value.into_owned());
        return cursor.filter(|cursor| is_page_cursor(cursor));
    }
    None
}

/// `^[A-Za-z0-9+/=_-]{1,512}$`.
fn is_page_cursor(cursor: &str) -> bool {
    (1..=512).contains(&cursor.len())
        && cursor
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'=' | b'_' | b'-'))
}

/// An advisory as GitHub writes one: an object with GitHub's identifier.
fn is_advisory_shaped(value: &Value) -> bool {
    value
        .get("ghsa_id")
        .and_then(Value::as_str)
        .is_some_and(advisory::is_ghsa_id)
        && value.is_object()
}

/// A release as GitHub writes one: an object with a tag.
fn release_shaped(item: &Value) -> Option<&Map<String, Value>> {
    item.as_object()
        .filter(|json| json.get("tag_name").is_some_and(Value::is_string))
}

/// When a release came out (`published_at`), when GitHub said.
fn published_at(json: &Map<String, Value>) -> Option<DateTime<Utc>> {
    let text = advisory::parse_date(json.get("published_at").and_then(Value::as_str))?;
    advisory::parse_date_millis(&text).and_then(DateTime::from_timestamp_millis)
}

/// `value === true`.
fn is_true(value: Option<&Value>) -> bool {
    value == Some(&Value::Bool(true))
}

/// Whether JavaScript reads a JSON value as true.
fn is_truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(flag)) => *flag,
        Some(Value::Number(number)) => number.as_f64().is_some_and(|number| number != 0.0),
        Some(Value::String(text)) => !text.is_empty(),
        Some(Value::Array(_) | Value::Object(_)) => true,
    }
}

/// `String(value)`.
fn js_string(value: Option<&Value>) -> String {
    match value {
        None => "undefined".to_string(),
        Some(Value::String(text)) => text.clone(),
        Some(Value::Object(_)) => "[object Object]".to_string(),
        Some(other) => other.to_string(),
    }
}

/// `url` with the query parameters `params` set over its own, as Node's
/// `URL.addQueryParam` sets them.
fn address(url: &str, params: &[(&str, &str)]) -> Result<Url, CheckFailure> {
    let mut address = Url::parse(js::trim(url)).map_err(|err| CheckFailure {
        failure: UpdateCheckFailure::Unreachable,
        detail: format!(
            "\"{}\" is not an address to ask: {err}",
            js::substring(url, 200)
        ),
    })?;
    if params.is_empty() {
        return Ok(address);
    }
    // A parameter the address has keeps its place, with the new value.
    let mut pairs: Vec<(String, String)> = Vec::new();
    for (key, value) in address.query_pairs() {
        if pairs.iter().any(|(kept, _)| *kept == key) {
            continue;
        }
        let value = params
            .iter()
            .find(|(name, _)| *name == key)
            .map_or_else(|| value.into_owned(), |(_, new)| (*new).to_string());
        pairs.push((key.into_owned(), value));
    }
    for (name, value) in params {
        if !pairs.iter().any(|(kept, _)| kept == name) {
            pairs.push(((*name).to_string(), (*value).to_string()));
        }
    }
    address.query_pairs_mut().clear().extend_pairs(pairs);
    Ok(address)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_releases_list_is_the_latest_release_without_latest() {
        assert_eq!(
            releases_url("https://api.github.com/repos/OneUptime/oneuptime/releases/latest")
                .as_deref(),
            Some("https://api.github.com/repos/OneUptime/oneuptime/releases")
        );
        assert_eq!(
            releases_url("https://mirror.internal/releases/latest/").as_deref(),
            Some("https://mirror.internal/releases")
        );
        assert_eq!(releases_url("https://mirror.internal/latest.json"), None);
        assert_eq!(releases_url("not a url"), None);
    }

    #[test]
    fn only_a_next_page_cursor_is_taken_from_the_link_header() {
        let link = "<https://api.github.com/repositories/1/security-advisories?per_page=100&after=Y3Vyc29yOnYyOpK0>; rel=\"next\", <https://api.github.com/x?after=prev>; rel=\"prev\"";
        assert_eq!(
            next_page_cursor(Some(link)).as_deref(),
            Some("Y3Vyc29yOnYyOpK0")
        );
        assert_eq!(
            next_page_cursor(Some("<https://x.io/?after=a%20b>; rel=\"next\"")),
            None
        );
        assert_eq!(
            next_page_cursor(Some("<https://x.io/?page=2>; rel=\"next\"")),
            None
        );
        assert_eq!(
            next_page_cursor(Some("<https://x.io/?after=abc>; rel=\"prev\"")),
            None
        );
        assert_eq!(next_page_cursor(Some(&"x".repeat(4097))), None);
        assert_eq!(next_page_cursor(None), None);
    }

    #[test]
    fn rate_limits_are_told_from_other_errors() {
        assert_eq!(
            classify_error_response(429, None, ""),
            UpdateCheckFailure::RateLimited
        );
        assert_eq!(
            classify_error_response(403, Some("0"), ""),
            UpdateCheckFailure::RateLimited
        );
        assert_eq!(
            classify_error_response(403, Some("12"), "API rate limit exceeded for 203.0.113.7."),
            UpdateCheckFailure::RateLimited
        );
        assert_eq!(
            classify_error_response(403, Some("12"), "Forbidden"),
            UpdateCheckFailure::HttpError
        );
        assert_eq!(
            classify_error_response(404, Some("0"), ""),
            UpdateCheckFailure::HttpError
        );
        assert_eq!(
            error_message(&json!({"error": {"message": "API rate limit exceeded"}})),
            "API rate limit exceeded"
        );
        assert_eq!(error_message(&json!("plain")), "");
    }

    #[test]
    fn advisories_are_read_in_the_shape_kept() {
        let raw = json!({
            "ghsa_id": "GHSA-9Q6R-9h5m-572w",
            "cve_id": "cve-2026-0001",
            "summary": "  A   summary\n",
            "severity": "moderate",
            "html_url": "https://github.com/OneUptime/oneuptime/security/advisories/GHSA-9q6r-9h5m-572w",
            "published_at": "2026-10-01T00:00:00Z",
            "state": "published",
            "withdrawn_at": null,
            "vulnerabilities": [
                {"vulnerable_version_range": "< 14.0.67", "patched_versions": "14.0.67"},
                null,
                ["not", "one"],
            ],
        });
        let parsed = parse_advisory(&raw);
        assert_eq!(
            parsed.as_ref().map(SecurityAdvisory::to_json),
            Some(json!({
                "ghsaId": "GHSA-9q6r-9h5m-572w",
                "cveId": "CVE-2026-0001",
                "summary": "A summary",
                "severity": "medium",
                "url": "https://github.com/OneUptime/oneuptime/security/advisories/GHSA-9q6r-9h5m-572w",
                "publishedAt": "2026-10-01T00:00:00.000Z",
                "vulnerabilities": [
                    {"vulnerableVersionRange": "< 14.0.67", "patchedVersions": "14.0.67"},
                    {"vulnerableVersionRange": null, "patchedVersions": null},
                ],
            }))
        );
        let mut withdrawn = raw.clone();
        withdrawn["withdrawn_at"] = json!("2026-10-02T00:00:00Z");
        assert_eq!(parse_advisory(&withdrawn), None);
        let mut draft = raw.clone();
        draft["state"] = json!("draft");
        assert_eq!(parse_advisory(&draft), None);
        let mut nameless = raw;
        nameless["ghsa_id"] = json!("GHSA-1");
        assert_eq!(parse_advisory(&nameless), None);
    }

    #[test]
    fn addresses_take_the_page_parameters_over_their_own() -> Result<(), String> {
        let url = address(
            "https://mirror.internal/releases?per_page=5&token=x",
            &[("per_page", "100"), ("page", "2")],
        )
        .map_err(|failure| failure.detail)?;
        assert_eq!(
            url.as_str(),
            "https://mirror.internal/releases?per_page=100&token=x&page=2"
        );
        assert_eq!(
            address("no address", &[]).map_err(|failure| failure.failure),
            Err(UpdateCheckFailure::Unreachable)
        );
        Ok(())
    }

    #[tokio::test]
    async fn github_update_check_live_mock_covers_releases_stable_advisories_and_errors(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let app = axum::Router::new()
            .route(
                "/ok/releases/latest",
                axum::routing::get(|| async {
                    axum::Json(json!({
                        "tag_name": "v18.9.0",
                        "published_at": "2026-12-01T00:00:00Z"
                    }))
                }),
            )
            .route(
                "/ok/releases",
                axum::routing::get(|| async {
                    let marker = releases::STABLE_RELEASE_LABEL;
                    axum::Json(json!([
                        { "tag_name": "v18.10.0-rc.1", "draft": false, "prerelease": true, "body": marker },
                        { "tag_name": "v18.9.5", "draft": true, "prerelease": false, "body": marker },
                        { "tag_name": "v18.9.2", "draft": false, "prerelease": false, "published_at": "2026-12-03T00:00:00Z", "body": format!("{marker}\n\n### Breaking Changes\n- Drop old flag") },
                        { "tag_name": "v18.9.1", "draft": false, "prerelease": false, "published_at": "2026-12-02T00:00:00Z", "body": marker },
                        { "tag_name": "v18.8.0", "draft": false, "prerelease": false, "published_at": "2026-11-01T00:00:00Z", "body": "Old" },
                        { "tag_name": "not-semver", "draft": false, "prerelease": false, "body": marker }
                    ]))
                }),
            )
            .route("/not-object", axum::routing::get(|| async { axum::Json(json!([1, 2])) }))
            .route("/bad-tag", axum::routing::get(|| async { axum::Json(json!({"tag_name": "nope"})) }))
            .route("/not-array", axum::routing::get(|| async { axum::Json(json!({"a": 1})) }))
            .route("/no-releases", axum::routing::get(|| async { axum::Json(json!([{"foo": 1}])) }))
            .route("/status-204", axum::routing::get(|| async { axum::http::StatusCode::NO_CONTENT }))
            .route(
                "/rate-limited",
                axum::routing::get(|| async {
                    let mut h = axum::http::HeaderMap::new();
                    if let Ok(v) = "0".parse() {
                        h.insert("x-ratelimit-remaining", v);
                    }
                    (axum::http::StatusCode::FORBIDDEN, h, axum::Json(json!({"message": "rate limit"})))
                }),
            )
            .route(
                "/advisories",
                axum::routing::get(
                    |axum::extract::Query(params): axum::extract::Query<std::collections::HashMap<String, String>>| async move {
                        let mut h = axum::http::HeaderMap::new();
                        if !params.contains_key("after") {
                            if let Ok(v) = "<https://api.github.com/advisories?after=cur2>; rel=\"next\"".parse() {
                                h.insert("link", v);
                            }
                            (
                                axum::http::StatusCode::OK,
                                h,
                                axum::Json(json!([{
                                    "ghsa_id": "GHSA-aaaa-bbbb-cccc",
                                    "cve_id": "CVE-2026-1111",
                                    "summary": "Page 1 vuln",
                                    "severity": "high",
                                    "html_url": "https://github.com/OneUptime/oneuptime/security/advisories/GHSA-aaaa-bbbb-cccc",
                                    "published_at": "2026-12-01T00:00:00Z",
                                    "state": "published",
                                    "withdrawn_at": null,
                                    "vulnerabilities": [{"vulnerable_version_range": "< 18.9.0", "patched_versions": "18.9.0"}]
                                }])),
                            )
                        } else {
                            (
                                axum::http::StatusCode::OK,
                                h,
                                axum::Json(json!([
                                    {
                                        "ghsa_id": "GHSA-aaaa-bbbb-cccc",
                                        "summary": "Dup",
                                        "severity": "high",
                                        "html_url": "https://github.com/OneUptime/oneuptime/security/advisories/GHSA-aaaa-bbbb-cccc",
                                        "published_at": "2026-12-01T00:00:00Z",
                                        "state": "published"
                                    },
                                    {
                                        "ghsa_id": "GHSA-dddd-eeee-ffff",
                                        "summary": "Page 2 vuln",
                                        "severity": "critical",
                                        "html_url": "https://github.com/OneUptime/oneuptime/security/advisories/GHSA-dddd-eeee-ffff",
                                        "published_at": "2026-11-01T00:00:00Z",
                                        "state": "published"
                                    }
                                ])),
                            )
                        }
                    },
                ),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let srv = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let base = format!("http://{addr}");

        let checker = GitHubUpdateCheck::new(JobDeadline::none())?;
        // 1. fetch_latest_release & fetch_channel_release (Release + Stable + malformed URL).
        let latest = checker
            .fetch_channel_release(
                ReleaseChannel::Release,
                &format!("{base}/ok/releases/latest"),
            )
            .await
            .map_err(|e| e.detail)?;
        assert_eq!(latest.as_ref().map(|r| r.version.as_str()), Some("18.9.0"));
        let stable = checker
            .fetch_channel_release(
                ReleaseChannel::Stable,
                &format!("{base}/ok/releases/latest"),
            )
            .await
            .map_err(|e| e.detail)?;
        assert_eq!(stable.as_ref().map(|r| r.version.as_str()), Some("18.9.2"));
        assert!(checker
            .fetch_channel_release(ReleaseChannel::Stable, &format!("{base}/bad-suffix"))
            .await
            .is_err());

        // 2. fetch_releases_above (valid + bad above version + malformed shapes).
        let above = checker
            .fetch_releases_above(&format!("{base}/ok/releases"), "18.8.0")
            .await
            .map_err(|e| e.detail)?;
        assert!(above.is_complete);
        assert_eq!(above.releases.len(), 2);
        assert!(checker
            .fetch_releases_above(&format!("{base}/ok/releases"), "not-a-ver")
            .await
            .is_err());
        assert!(checker
            .fetch_releases_above(&format!("{base}/not-array"), "18.8.0")
            .await
            .is_err());
        assert!(checker
            .fetch_releases_above(&format!("{base}/no-releases"), "18.8.0")
            .await
            .is_err());
        assert!(checker
            .fetch_newest_stable_release(&format!("{base}/no-releases"))
            .await
            .is_err());

        // 3. fetch_published_security_advisories (Link pagination + dedupe + malformed shapes).
        let advs = checker
            .fetch_published_security_advisories(&format!("{base}/advisories"))
            .await
            .map_err(|e| e.detail)?;
        assert_eq!(advs.len(), 2);
        assert!(checker
            .fetch_published_security_advisories(&format!("{base}/not-array"))
            .await
            .is_err());
        assert!(checker
            .fetch_published_security_advisories(&format!("{base}/no-releases"))
            .await
            .is_err());

        // 4. Error responses: non-object, bad-tag, 204, 403 rate-limited, expired deadline, unreachable.
        assert_eq!(
            checker
                .fetch_latest_release(&format!("{base}/not-object"))
                .await
                .err()
                .map(|e| e.failure),
            Some(UpdateCheckFailure::MalformedResponse)
        );
        assert_eq!(
            checker
                .fetch_latest_release(&format!("{base}/bad-tag"))
                .await
                .err()
                .map(|e| e.failure),
            Some(UpdateCheckFailure::MalformedResponse)
        );
        assert_eq!(
            checker
                .fetch_latest_release(&format!("{base}/status-204"))
                .await
                .err()
                .map(|e| e.failure),
            Some(UpdateCheckFailure::HttpError)
        );
        assert_eq!(
            checker
                .fetch_latest_release(&format!("{base}/rate-limited"))
                .await
                .err()
                .map(|e| e.failure),
            Some(UpdateCheckFailure::RateLimited)
        );

        let expired = JobDeadline::with_timeout(Duration::from_secs(60));
        expired.end(crate::execution::DeadlineReason::Timeout("expired".into()));
        let exp_checker = GitHubUpdateCheck::new(expired)?;
        assert_eq!(
            exp_checker
                .fetch_latest_release(&format!("{base}/ok/releases/latest"))
                .await
                .err()
                .map(|e| e.failure),
            Some(UpdateCheckFailure::TimedOut)
        );

        srv.abort();
        let dead_l = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let dead_addr = dead_l.local_addr()?;
        drop(dead_l);
        assert_eq!(
            checker
                .fetch_latest_release(&format!("http://{dead_addr}/x"))
                .await
                .err()
                .map(|e| e.failure),
            Some(UpdateCheckFailure::Unreachable)
        );
        Ok(())
    }
}
