//! How a resolved issue was resolved (Node's `Types/DataSecurity/DataSecurityIssueResolution.ts`
//! and the words of `Server/Utils/DataSecurity/DataSecurityIssueResolutions.ts`, #10368, at
//! `9d77202ce4e`).
//!
//! "Resolved" alone cannot tell a leak fixed in the code from one a scrub rule only hides at
//! ingest, or a bucket fixed by a change from one whose check was turned off: each resolved
//! issue says how (`DataSecurityIssue.resolution`), with the facts behind it
//! (`resolutionDetails`), read strictly - a field of the wrong shape is left out, never trusted
//! as written.

use chrono::{DateTime, Duration, SecondsFormat, Utc};
use ou_database_agent::js::{is_js_uuid, js_trim, utf16_prefix};
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use serde_json::{json, Map, Value};

/// How an issue resolved (`DataSecurityIssueResolution`).
pub mod resolution {
    /// A code fix shipped, and its version writes no more of the data.
    pub const FIXED_IN_CODE: &str = "FixedInCode";
    /// A change to the code that declares the store merged, and its check passed.
    pub const FIXED_IN_INFRASTRUCTURE_CODE: &str = "FixedInInfrastructureCode";
    /// A response action changed the store, and its check passed after.
    pub const FIXED_FROM_HERE: &str = "FixedFromHere";
    /// A scrub rule hides the data; the code still writes it.
    pub const CONTAINED_AT_INGEST: &str = "ContainedAtIngest";
    /// Its check passes.
    pub const CHECK_PASSED: &str = "CheckPassed";
    /// A person marked it resolved.
    pub const RESOLVED_BY_PERSON: &str = "ResolvedByPerson";
    /// Its check was turned off, or no longer applies.
    pub const NO_LONGER_CHECKED: &str = "NoLongerChecked";
    /// Its store is gone from its source.
    pub const STORE_ARCHIVED: &str = "StoreArchived";
}

/// `isVerifiedFixResolution`: a fix OneUptime followed to production.
pub fn is_verified_fix(value: Option<&str>) -> bool {
    matches!(
        value,
        Some(resolution::FIXED_IN_CODE | resolution::FIXED_IN_INFRASTRUCTURE_CODE)
    )
}

/// `ALL_DATA_SECURITY_RESPONSE_ACTIONS`.
pub const RESPONSE_ACTIONS: [&str; 8] = [
    "Block public access",
    "Revoke sharing",
    "Turn on versioning",
    "Turn on soft delete",
    "Turn off object ACLs",
    "Turn on uniform access",
    "Require secure transfer",
    "Turn on point-in-time recovery",
];

/// The longest text a resolution keeps of a name, a version or an address.
const MAX_TEXT_LENGTH: usize = 300;
/// The most scrub rules a resolution names.
const MAX_SCRUB_RULES: usize = 20;
/// How long a response action's change waits for its check to pass.
const PENDING_RESOLUTION_DAYS: i64 = 7;

fn read_text(value: Option<&Value>) -> Option<String> {
    let text = js_trim(value?.as_str()?);
    (!text.is_empty()).then(|| utf16_prefix(text, MAX_TEXT_LENGTH).to_string())
}

fn read_time(value: Option<&Value>) -> Option<String> {
    ou_database_agent::rows::js_date_parse(value?.as_str()?)
        .and_then(DateTime::from_timestamp_millis)
        .map(|at| at.to_rfc3339_opts(SecondsFormat::Millis, true))
}

fn read_id(value: Option<&Value>) -> Option<String> {
    read_text(value).filter(|text| is_js_uuid(text))
}

/// `readResolutionUrl`: a web address a link can open, only http or https.
fn read_url(value: Option<&Value>) -> Option<String> {
    read_text(value).filter(|text| {
        let lower = text.to_lowercase();
        lower.starts_with("http://") || lower.starts_with("https://")
    })
}

fn read_fix(value: Option<&Value>) -> Option<Map<String, Value>> {
    let raw = value?.as_object()?;
    let mut fix = Map::new();
    fix.insert(
        "pullRequestId".to_string(),
        json!(read_id(raw.get("pullRequestId"))?),
    );
    let mut keep = |key: &str, value: Option<Value>| {
        if let Some(value) = value {
            fix.insert(key.to_string(), value);
        }
    };
    keep("taskId", read_id(raw.get("taskId")).map(Value::from));
    keep(
        "number",
        raw.get("number")
            .and_then(Value::as_u64)
            .filter(|number| *number > 0 && *number <= 9_007_199_254_740_991)
            .map(Value::from),
    );
    keep("url", read_url(raw.get("url")).map(Value::from));
    for key in ["repository", "version", "commitSha"] {
        keep(key, read_text(raw.get(key)).map(Value::from));
    }
    for key in ["mergedAt", "deployedAt"] {
        keep(key, read_time(raw.get(key)).map(Value::from));
    }
    Some(fix)
}

fn read_scrub_rules(value: Option<&Value>) -> Option<Vec<Value>> {
    let mut seen: Vec<String> = Vec::new();
    let mut rules = Vec::new();
    for item in value?.as_array()? {
        let (Some(id), Some(signal)) = (read_id(item.get("id")), read_text(item.get("signal")))
        else {
            continue;
        };
        if seen.contains(&id) {
            continue;
        }
        rules.push(json!({
            "id": id,
            "signal": signal,
            "name": read_text(item.get("name")).unwrap_or_default(),
        }));
        seen.push(id);
        if rules.len() >= MAX_SCRUB_RULES {
            break;
        }
    }
    (!rules.is_empty()).then_some(rules)
}

/// A leak that came back after a code fix production had verified
/// (`DataSecurityIssueRegression`).
#[derive(Debug, Clone, PartialEq)]
pub struct Regression(Map<String, Value>);

impl Regression {
    fn read(value: Option<&Value>) -> Option<Self> {
        let raw = value?.as_object()?;
        let mut regression = Map::new();
        regression.insert("at".to_string(), json!(read_time(raw.get("at"))?));
        if let Some(version) = read_text(raw.get("version")) {
            regression.insert("version".to_string(), json!(version));
        }
        if let Some(fix) = read_fix(raw.get("fix")) {
            regression.insert("fix".to_string(), Value::Object(fix));
        }
        Some(Self(regression))
    }

    /// `describeRegression`: which version brought it back, and which fix it came back after.
    pub fn describe(&self) -> MarkdownText {
        let text = |key: &str| self.0.get(key).and_then(Value::as_str);
        let fix = self.0.get("fix").and_then(Value::as_object);
        let fixed = match fix {
            Some(fix) => {
                let pull_request = describe_pull_request(Some(fix));
                match fix.get("version").and_then(Value::as_str) {
                    Some(version) => FeedMarkdown::template(
                        &[" after ", " fixed it in version ", ""],
                        &[
                            MarkdownArg::Markdown(&pull_request),
                            MarkdownArg::Text(version),
                        ],
                    ),
                    None => FeedMarkdown::template(
                        &[" after ", " fixed it"],
                        &[MarkdownArg::Markdown(&pull_request)],
                    ),
                }
            }
            None => FeedMarkdown::template(&[" after its fix was verified"], &[]),
        };
        match text("version") {
            Some(version) => FeedMarkdown::template(
                &["The leak came back in version ", ",", "."],
                &[MarkdownArg::Text(version), MarkdownArg::Markdown(&fixed)],
            ),
            None => FeedMarkdown::template(
                &["The leak came back", "."],
                &[MarkdownArg::Markdown(&fixed)],
            ),
        }
    }
}

/// An issue's resolution details, each field read on its own
/// (`readDataSecurityIssueResolutionDetails`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ResolutionDetails {
    fields: Map<String, Value>,
}

impl ResolutionDetails {
    /// The details `value` holds.
    pub fn read(value: Option<&Value>) -> Self {
        let Some(raw) = value.and_then(Value::as_object) else {
            return Self::default();
        };
        let mut fields = Map::new();
        let mut keep = |key: &str, value: Option<Value>| {
            if let Some(value) = value {
                fields.insert(key.to_string(), value);
            }
        };
        keep("at", read_time(raw.get("at")).map(Value::from));
        keep("fix", read_fix(raw.get("fix")).map(Value::Object));
        keep(
            "scrubRules",
            read_scrub_rules(raw.get("scrubRules")).map(Value::from),
        );
        keep(
            "responseAction",
            raw.get("responseAction")
                .filter(|action| {
                    action
                        .as_str()
                        .is_some_and(|action| RESPONSE_ACTIONS.contains(&action))
                })
                .cloned(),
        );
        keep("userId", read_id(raw.get("userId")).map(Value::from));
        keep(
            "regression",
            Regression::read(raw.get("regression")).map(|regression| Value::Object(regression.0)),
        );
        Self { fields }
    }

    /// The details of an issue that resolved at `at` (`toResolutionDetailsJSON`).
    pub fn at(at: DateTime<Utc>) -> Self {
        Self::read(Some(
            &json!({ "at": at.to_rfc3339_opts(SecondsFormat::Millis, true) }),
        ))
    }

    /// The same, naming the response action that fixed it and who took it.
    pub fn by_response_action(mut self, pending: &PendingResolution) -> Self {
        self.fields
            .insert("responseAction".to_string(), json!(pending.response_action));
        if let Some(user_id) = &pending.user_id {
            self.fields.insert("userId".to_string(), json!(user_id));
        }
        self
    }

    /// The same, naming the person who marked it resolved.
    pub fn by_person(mut self, user_id: Option<&str>) -> Self {
        if let Some(user_id) = user_id.filter(|id| is_js_uuid(id)) {
            self.fields.insert("userId".to_string(), json!(user_id));
        }
        self
    }

    /// The leak that came back after its verified fix, when one did.
    pub fn regression(&self) -> Option<Regression> {
        Regression::read(self.fields.get("regression"))
    }

    /// Only the leak that came back, as an issue that opens again keeps it.
    pub fn only_regression(&self) -> Option<Value> {
        self.fields
            .get("regression")
            .map(|regression| json!({ "regression": regression }))
    }

    /// The pull request a verified fix came in, when there was one.
    pub fn fix(&self) -> Option<&Map<String, Value>> {
        self.fields.get("fix").and_then(Value::as_object)
    }

    /// The details as the issue's JSON column takes them.
    pub fn to_json(&self) -> Value {
        Value::Object(self.fields.clone())
    }
}

/// `describePullRequest`: `pull request [#482](...)`, or `its pull request` for one with no
/// number.
pub fn describe_pull_request(fix: Option<&Map<String, Value>>) -> MarkdownText {
    let Some(number) = fix
        .and_then(|fix| fix.get("number"))
        .and_then(Value::as_u64)
    else {
        return FeedMarkdown::template(&["its pull request"], &[]);
    };
    let label = format!("#{number}");
    match fix.and_then(|fix| fix.get("url")).and_then(Value::as_str) {
        Some(url) => {
            let link = FeedMarkdown::link(MarkdownArg::Text(&label), url);
            FeedMarkdown::template(&["pull request ", ""], &[MarkdownArg::Markdown(&link)])
        }
        None => FeedMarkdown::template(&["pull request ", ""], &[MarkdownArg::Text(&label)]),
    }
}

/// A change made to fix an open issue, waiting for its check to pass
/// (`DataSecurityIssuePendingResolution`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingResolution {
    /// The response action that changed the store.
    pub response_action: String,
    /// When it did.
    pub at: DateTime<Utc>,
    /// Who took it.
    pub user_id: Option<String>,
}

impl PendingResolution {
    /// `readDataSecurityIssuePendingResolution`.
    pub fn read(value: Option<&Value>) -> Option<Self> {
        let raw = value?.as_object()?;
        if raw.get("resolution").and_then(Value::as_str) != Some(resolution::FIXED_FROM_HERE) {
            return None;
        }
        let response_action = raw
            .get("responseAction")
            .and_then(Value::as_str)
            .filter(|action| RESPONSE_ACTIONS.contains(action))?
            .to_string();
        let at = DateTime::parse_from_rfc3339(&read_time(raw.get("at"))?)
            .ok()?
            .with_timezone(&Utc);
        Some(Self {
            response_action,
            at,
            user_id: read_id(raw.get("userId")),
        })
    }

    /// `isPendingResolutionCurrent`: whether its change still explains a check passing now.
    pub fn is_current(&self, now: DateTime<Utc>) -> bool {
        now - self.at <= Duration::days(PENDING_RESOLUTION_DAYS)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "0b6b4fd3-4d3f-4f2e-9f43-6a1e2f3b4c5d";

    #[test]
    fn details_are_read_field_by_field_never_trusted_as_written() {
        let details = ResolutionDetails::read(Some(&json!({
            "at": "2026-11-21T14:10:00Z",
            "fix": { "pullRequestId": ID, "number": 482, "url": "javascript:alert(1)", "version": " 2.4.1 " },
            "scrubRules": [{ "id": ID, "signal": "log", "name": "Emails" }, { "id": ID, "signal": "log" }, { "id": "x" }],
            "responseAction": "Delete everything",
            "userId": "not-an-id",
            "regression": { "version": "2.5.0" },
        })));
        assert_eq!(
            details.to_json(),
            json!({
                "at": "2026-11-21T14:10:00.000Z",
                "fix": { "pullRequestId": ID, "number": 482, "version": "2.4.1" },
                "scrubRules": [{ "id": ID, "signal": "log", "name": "Emails" }],
            })
        );
        assert!(details.regression().is_none());
        assert_eq!(
            ResolutionDetails::read(Some(&json!([1]))),
            ResolutionDetails::default()
        );
    }

    #[test]
    fn a_leak_that_came_back_says_which_version_and_which_fix() {
        let details = ResolutionDetails::read(Some(&json!({
            "regression": {
                "at": "2026-11-21T14:10:00Z",
                "version": "2.5.0",
                "fix": { "pullRequestId": ID, "number": 482, "url": "https://github.com/acme/shop/pull/482", "version": "2.4.1" },
            }
        })));
        assert_eq!(
            details.regression().map(|r| r.describe().as_str().to_string()),
            Some("The leak came back in version 2.5.0, after pull request [#482](https://github.com/acme/shop/pull/482) fixed it in version 2.4.1.".to_string())
        );
        let bare = ResolutionDetails::read(Some(
            &json!({ "regression": { "at": "2026-11-21T14:10:00Z" } }),
        ));
        assert_eq!(
            bare.regression().map(|r| r.describe().as_str().to_string()),
            Some("The leak came back after its fix was verified.".to_string())
        );
    }

    #[test]
    fn a_response_actions_change_explains_a_passing_check_for_a_week() {
        let pending = PendingResolution::read(Some(&json!({
            "resolution": "FixedFromHere",
            "responseAction": "Block public access",
            "at": "2026-11-21T14:10:00Z",
            "userId": ID,
        })));
        let at = DateTime::parse_from_rfc3339("2026-11-21T14:10:00Z")
            .map(|at| at.with_timezone(&Utc))
            .unwrap_or_default();
        assert!(pending
            .as_ref()
            .is_some_and(|p| p.is_current(at + Duration::days(7))));
        assert!(!pending
            .as_ref()
            .is_some_and(|p| p.is_current(at + Duration::days(8))));
        assert_eq!(
            pending.map(|p| ResolutionDetails::at(at).by_response_action(&p).to_json()),
            Some(json!({
                "at": "2026-11-21T14:10:00.000Z",
                "responseAction": "Block public access",
                "userId": ID,
            }))
        );
        assert_eq!(
            PendingResolution::read(Some(&json!({ "resolution": "CheckPassed" }))),
            None
        );
    }
}
