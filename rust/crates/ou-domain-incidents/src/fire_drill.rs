//! What an on-call fire drill rehearses (`Types/OnCallDutyPolicy/OnCallFireDrill.ts`,
//! `OnCallFireDrillService.ts`, #7012): the failures of a monitor a drill can rehearse, keyed
//! as a drill asks for them; the failure a preview or a start picks; which of its policies
//! the caller may test; and the words a drill is refused with.
//!
//! Node reads a monitor's failures from "When this goes down" (`WhoIsToldService
//! .getForMonitor`): its criteria, what each opens, and the policies each pages, worked out as
//! the caller may read them. That service is not ported, so the routes cannot read the
//! failures yet; what a drill does with them is here, for them to call once it is.

use crate::escalation::TestedKind;
use crate::incidents_api::is_uuid_text;
use crate::state::{DomainError, MonitorSummary, OnCallRuleRecord};
use crate::twilio::js_trim;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{HashMap, HashSet};

/// The longest failure key a drill is asked for by, in UTF-16 units
/// (`OnCallTestPageAPI.FIRE_DRILL_EVENT_KEY_MAX_LENGTH`).
pub const FIRE_DRILL_EVENT_KEY_MAX_LENGTH: usize = 200;

/// The last part of a declared incident's key (`ON_CALL_FIRE_DRILL_DECLARED_KEY_PART`).
pub const ON_CALL_FIRE_DRILL_DECLARED_KEY_PART: &str = "declared";

/// Why a drill with a policy the caller may not test is not started
/// (`ON_CALL_FIRE_DRILL_NOT_ALLOWED_MESSAGE`).
pub const ON_CALL_FIRE_DRILL_NOT_ALLOWED_MESSAGE: &str = "A fire drill tests every on-call policy this failure pages, so it needs you to be able to test each of them: that is, to edit them. Ask a Project Admin, or the policies' owners.";

/// Why a monitor nothing of which pages a policy has no drill
/// (`ON_CALL_FIRE_DRILL_NOTHING_TO_PAGE_MESSAGE`).
pub const ON_CALL_FIRE_DRILL_NOTHING_TO_PAGE_MESSAGE: &str = "Nothing this monitor opens pages an on-call policy, so a fire drill has nothing to test. Add an on-call policy to an incident or alert of its criteria, or an on-call rule that matches one.";

/// Why a drill asked for a failure the monitor no longer has is not started
/// (`ON_CALL_FIRE_DRILL_FAILURE_CHANGED_MESSAGE`).
pub const ON_CALL_FIRE_DRILL_FAILURE_CHANGED_MESSAGE: &str = "This monitor's criteria or on-call rules changed since the fire drill was opened, so nothing was paged. Open the fire drill again to see what it pages now.";

/// Why a start that names no failure is refused (`POST .../fire-drill/start`).
pub const ON_CALL_FIRE_DRILL_EVENT_KEY_MISSING_MESSAGE: &str =
    "Say which failure to drill: eventKey.";

/// What a failure opens (`OnCallTestPageRecordKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FireDrillRecordKind {
    /// An incident.
    Incident,
    /// An alert.
    Alert,
}

impl FireDrillRecordKind {
    /// Its name, as a key and an answer write it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Incident => "Incident",
            Self::Alert => "Alert",
        }
    }

    /// The page of it, as a test stands in for it.
    const fn tested(self) -> TestedKind {
        match self {
            Self::Incident => TestedKind::Incident,
            Self::Alert => TestedKind::Alert,
        }
    }
}

/// One on-call policy a failure pages (`WhoIsToldPolicy`), as far as a drill reads it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WhoIsToldPolicy {
    /// The policy's id.
    pub id: String,
    /// Its name; empty while the caller may not read the policy.
    pub name: String,
    /// The caller may not read the policy.
    pub is_hidden: bool,
}

/// A rule "When this goes down" names (`WhoIsToldRule`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WhoIsToldRule {
    /// The rule's id.
    pub id: String,
    /// Its name; empty while the caller may not read the rule.
    pub name: String,
}

/// The incident an alert incident rule declares from an alert (`WhoIsToldDeclaration`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WhoIsToldDeclaration {
    /// The alert incident rule.
    pub rule: WhoIsToldRule,
    /// How long the alert stays open first; 0 when it declares right away.
    pub wait_in_minutes: i64,
    /// The incident it declares.
    pub incident: WhoIsToldEvent,
}

/// The episode a grouping rule opens for what opens (`WhoIsToldEpisode`), as far as a drill reads
/// it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WhoIsToldEpisode {
    /// The policies it pages.
    pub policies: Vec<WhoIsToldPolicy>,
    /// How many ongoing records the rule waits for before it opens it; absent when it does not.
    #[serde(default)]
    pub records_to_open: Option<i64>,
}

/// The grouping rule that groups what opens (`WhoIsToldGroupingRule`), as far as a drill reads it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WhoIsToldGroupingRule {
    /// Whether it notifies on its episodes instead of each alert in them.
    #[serde(default)]
    pub notifies_on_episode_only: bool,
    /// The episode it opens.
    #[serde(default)]
    pub episode: Option<WhoIsToldEpisode>,
}

/// One incident or alert a criteria opens (`WhoIsToldEvent`), as far as a drill reads it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WhoIsToldEvent {
    /// What it opens.
    pub kind: FireDrillRecordKind,
    /// The criteria's template it is opened from; absent from an older answer.
    #[serde(default)]
    pub id: Option<String>,
    /// The severity it opens at; absent from an older answer.
    #[serde(default)]
    pub severity_id: Option<String>,
    /// Its title, as "When this goes down" renders it.
    pub title: String,
    /// Its severity's name.
    pub severity_name: String,
    /// The policies it pages.
    pub policies: Vec<WhoIsToldPolicy>,
    /// A private record the reader may not see; absent from an older answer.
    #[serde(default)]
    pub is_hidden: Option<bool>,
    /// The incident an alert incident rule declares from this alert.
    #[serde(default)]
    pub declares: Option<Box<WhoIsToldDeclaration>>,
    /// The grouping rule that groups it into an episode.
    #[serde(default)]
    pub grouping_rule: Option<WhoIsToldGroupingRule>,
}

/// One policy that a drill tests.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PolicyToTest<'a> {
    pub(crate) policy: &'a WhoIsToldPolicy,
    /// Which page the test stands in for: that of the failure, or of its episode.
    pub(crate) kind: TestedKind,
}

impl WhoIsToldEvent {
    /// The policies a drill of it tests, each once: its own, unless it leaves everybody it would
    /// tell to its episode, then those of the episode that its grouping rule opens with it. A rule
    /// that waits for more records opens none for one failure. Those that only the episode pages
    /// are tested as pages of an episode, which go by other rules of each person, and all at the
    /// severity that the failure has, and its episode with it.
    pub(crate) fn policies_to_test(&self) -> Vec<PolicyToTest<'_>> {
        let rule = self.grouping_rule.as_ref();
        let episode = rule
            .and_then(|rule| rule.episode.as_ref())
            .filter(|episode| episode.records_to_open.unwrap_or(0) <= 1);
        let is_left_to_episode =
            episode.is_some() && rule.is_some_and(|rule| rule.notifies_on_episode_only);
        let kind = self.kind.tested();
        let own = self.policies.iter().filter(|_| !is_left_to_episode);
        let own = own.map(|policy| PolicyToTest { policy, kind });
        let kind = kind.of_its_episode();
        let of_episode = episode.into_iter().flat_map(|episode| &episode.policies);
        let of_episode = of_episode.map(|policy| PolicyToTest { policy, kind });
        let mut seen = HashSet::new();
        own.chain(of_episode)
            .filter(|tested| seen.insert(tested.policy.id.to_lowercase()))
            .collect()
    }
}

/// One criteria of the monitor, in the order they are checked (`WhoIsToldCriteria`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WhoIsToldCriteria {
    /// The criteria's id.
    pub id: String,
    /// Its name.
    pub name: String,
    /// What it opens.
    pub events: Vec<WhoIsToldEvent>,
}

/// "When this goes down" of a monitor (`WhoIsToldResult`), as far as a drill reads it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WhoIsToldResult {
    /// The monitor's id.
    pub monitor_id: String,
    /// The monitor's name.
    pub monitor_name: String,
    /// Its criteria, in the order they are checked.
    pub criteria: Vec<WhoIsToldCriteria>,
}

/// A failure of the monitor that pages at least one policy (`OnCallFireDrillFailure`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FireDrillFailure<'a> {
    /// What a drill asks for it by.
    pub key: String,
    /// The criteria that opens it.
    pub criteria: &'a WhoIsToldCriteria,
    /// What opens: the incident an alert incident rule declares, for a declaration.
    pub event: &'a WhoIsToldEvent,
    /// The declaration it is, for the incident an alert incident rule declares.
    pub declaration: Option<&'a WhoIsToldDeclaration>,
}

/// What a failure is asked for by (`getOnCallFireDrillEventKey`): its criteria, the kind and
/// template of what it opens and where it sits among the criteria's, with "declared" after
/// for the incident an alert incident rule declares.
pub fn fire_drill_event_key(
    criteria_id: &str,
    record_kind: FireDrillRecordKind,
    template_id: Option<&str>,
    index: usize,
    is_declared: bool,
) -> String {
    let mut parts = vec![
        criteria_id.to_string(),
        record_kind.as_str().to_string(),
        template_id.unwrap_or("").to_string(),
        index.to_string(),
    ];
    if is_declared {
        parts.push(ON_CALL_FIRE_DRILL_DECLARED_KEY_PART.to_string());
    }
    parts.join(":")
}

/// Whether a drill can rehearse an incident or alert (`isDrillable`): one the reader may see,
/// that pages a policy and says the severity to test it at.
fn is_drillable(event: &WhoIsToldEvent) -> bool {
    event.is_hidden != Some(true)
        && !event.policies_to_test().is_empty()
        && event
            .severity_id
            .as_deref()
            .is_some_and(|id| !id.is_empty())
}

/// The failures a drill can rehearse (`getOnCallFireDrillFailures`): each incident or alert a
/// criteria opens that pages a policy, and after an alert the incident an alert incident rule
/// declares from it. An alert the reader may not see says nothing of what it declares.
pub fn fire_drill_failures(result: &WhoIsToldResult) -> Vec<FireDrillFailure<'_>> {
    let mut failures = Vec::new();
    for criteria in &result.criteria {
        for (index, event) in criteria.events.iter().enumerate() {
            if is_drillable(event) {
                failures.push(FireDrillFailure {
                    key: fire_drill_event_key(
                        &criteria.id,
                        event.kind,
                        event.id.as_deref(),
                        index,
                        false,
                    ),
                    criteria,
                    event,
                    declaration: None,
                });
            }
            let Some(declaration) = event.declares.as_deref() else {
                continue;
            };
            if event.is_hidden == Some(true) || !is_drillable(&declaration.incident) {
                continue;
            }
            failures.push(FireDrillFailure {
                key: fire_drill_event_key(
                    &criteria.id,
                    declaration.incident.kind,
                    event.id.as_deref(),
                    index,
                    true,
                ),
                criteria,
                event: &declaration.incident,
                declaration: Some(declaration),
            });
        }
    }
    failures
}

/// Whether a monitor has a failure a drill can rehearse (`hasOnCallFireDrill`).
pub fn has_fire_drill(result: &WhoIsToldResult) -> bool {
    !fire_drill_failures(result).is_empty()
}

/// An id from the request's body (`OnCallTestPageAPI.readObjectId`): a string that is a UUID
/// once trimmed, lower-cased as ids are kept here; otherwise "`name` is required.".
pub fn read_object_id(value: Option<&Value>, name: &str) -> Result<String, DomainError> {
    let text = value.and_then(Value::as_str).map_or("", js_trim);
    if is_uuid_text(text) {
        return Ok(text.to_lowercase());
    }
    Err(DomainError::BadData(format!("{name} is required.")))
}

/// The failure a drill is asked for, from the request's body (`readFireDrillEventKey`): a
/// string, trimmed, of at most [`FIRE_DRILL_EVENT_KEY_MAX_LENGTH`] UTF-16 units.
pub fn read_fire_drill_event_key(value: Option<&Value>) -> Option<String> {
    let text = value.and_then(Value::as_str).map_or("", js_trim);
    (!text.is_empty() && text.encode_utf16().count() <= FIRE_DRILL_EVENT_KEY_MAX_LENGTH)
        .then(|| text.to_string())
}

/// The failure a preview is of (`getPreview`): the one asked for, or the first.
pub fn failure_to_preview<'f, 'a>(
    failures: &'f [FireDrillFailure<'a>],
    event_key: Option<&str>,
) -> Result<&'f FireDrillFailure<'a>, DomainError> {
    if failures.is_empty() {
        return Err(DomainError::BadData(
            ON_CALL_FIRE_DRILL_NOTHING_TO_PAGE_MESSAGE.to_string(),
        ));
    }
    failures
        .iter()
        .find(|each| event_key.is_none_or(|key| each.key == key))
        .ok_or_else(|| DomainError::BadData(ON_CALL_FIRE_DRILL_FAILURE_CHANGED_MESSAGE.to_string()))
}

/// The failure a drill starts (`start`): the one asked for, read afresh.
pub fn failure_to_start<'f, 'a>(
    failures: &'f [FireDrillFailure<'a>],
    event_key: &str,
) -> Result<&'f FireDrillFailure<'a>, DomainError> {
    failure_to_preview(failures, Some(event_key))
}

/// The severity a failure opens at, which each of its policies is tested at
/// (`readSeverityId`).
pub fn fire_drill_severity_id(event: &WhoIsToldEvent) -> Result<String, DomainError> {
    event
        .severity_id
        .as_deref()
        .filter(|id| is_uuid_text(id))
        .map(str::to_string)
        .ok_or_else(|| DomainError::BadData(ON_CALL_FIRE_DRILL_FAILURE_CHANGED_MESSAGE.to_string()))
}

/// One policy a drill pages (`OnCallFireDrillPolicy`), without who its first level pages
/// (`preview`, which `OnCallTestPageService.getPreview` reads and is not ported).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OnCallFireDrillPolicy {
    /// The policy's id.
    pub policy_id: String,
    /// Its name; empty while the caller may not read the policy.
    pub policy_name: String,
    /// Whether the caller may test it.
    pub may_test: bool,
    /// Which page its test stands in for: that of the failure, or of its episode.
    pub record_kind: TestedKind,
}

/// The policies a failure pages, each marked as the caller may test it or not (`getPreview`):
/// `may_test` is asked only of a policy the caller may read, as Node asks it.
pub fn fire_drill_policies(
    event: &WhoIsToldEvent,
    may_test: &mut dyn FnMut(&str) -> bool,
) -> Vec<OnCallFireDrillPolicy> {
    event
        .policies_to_test()
        .into_iter()
        .map(|PolicyToTest { policy, kind }| OnCallFireDrillPolicy {
            policy_id: policy.id.clone(),
            policy_name: if policy.is_hidden {
                String::new()
            } else {
                policy.name.clone()
            },
            may_test: !policy.is_hidden && may_test(&policy.id),
            record_kind: kind,
        })
        .collect()
}

/// Every policy of a drill, or none (`start`): a drill that skipped one would say all is well.
pub fn assert_may_test_every_policy(
    event: &WhoIsToldEvent,
    may_test: &mut dyn FnMut(&str) -> bool,
) -> Result<(), DomainError> {
    let policies = event.policies_to_test();
    if policies.iter().all(|tested| may_test(&tested.policy.id)) {
        return Ok(());
    }
    Err(DomainError::NotAuthorized(
        ON_CALL_FIRE_DRILL_NOT_ALLOWED_MESSAGE.to_string(),
    ))
}

/// The incident an alert incident rule declares, as a drill offers it
/// (`OnCallFireDrillDeclaration`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OnCallFireDrillDeclaration {
    /// The rule's name; empty while the reader may not read it.
    pub rule_name: String,
    /// How long the alert stays open first.
    pub wait_in_minutes: i64,
}

/// One failure, as the drill's dialog offers it (`OnCallFireDrillEvent`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OnCallFireDrillEvent {
    /// What the drill is asked for by.
    pub key: String,
    /// Its criteria's name.
    pub criteria_name: String,
    /// What it opens.
    pub record_kind: FireDrillRecordKind,
    /// Its severity's name.
    pub severity_name: String,
    /// Its title.
    pub title: String,
    /// How many policies it pages.
    pub policy_count: usize,
    /// The incident an alert incident rule declares; absent otherwise.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub declared_by: Option<OnCallFireDrillDeclaration>,
}

/// A failure, as the dialog offers it (`toDrillEvent`).
pub fn fire_drill_event(failure: &FireDrillFailure<'_>) -> OnCallFireDrillEvent {
    OnCallFireDrillEvent {
        key: failure.key.clone(),
        criteria_name: failure.criteria.name.clone(),
        record_kind: failure.event.kind,
        severity_name: failure.event.severity_name.clone(),
        title: failure.event.title.clone(),
        policy_count: failure.event.policies_to_test().len(),
        declared_by: failure
            .declaration
            .map(|declaration| OnCallFireDrillDeclaration {
                rule_name: declaration.rule.name.clone(),
                wait_in_minutes: declaration.wait_in_minutes,
            }),
    }
}

/// What a drill keeps of the failure it rehearsed, on each of its tests
/// (`OnCallFireDrillFailureRecord`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OnCallFireDrillFailureRecord {
    /// The criteria's name, as it is now.
    pub criteria_name: String,
    /// For a declared incident, how long its alert stays open first.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub declared_after_minutes: Option<i64>,
}

/// What a drill keeps of a failure (`getOnCallFireDrillFailureRecord`).
pub fn fire_drill_failure_record(failure: &FireDrillFailure<'_>) -> OnCallFireDrillFailureRecord {
    OnCallFireDrillFailureRecord {
        criteria_name: failure.criteria.name.clone(),
        declared_after_minutes: failure
            .declaration
            .map(|declaration| declaration.wait_in_minutes),
    }
}

/// How long to wait, in whole minutes from a minute on, else in whole seconds
/// (`describeOnCallTestPageWait`).
pub fn describe_test_page_wait(seconds: f64) -> String {
    let whole = seconds.ceil().max(1.0);
    if whole >= 60.0 {
        let minutes = (whole / 60.0).ceil();
        let unit = if minutes == 1.0 { "minute" } else { "minutes" };
        return format!("{minutes} {unit}");
    }
    let unit = if whole == 1.0 { "second" } else { "seconds" };
    format!("{whole} {unit}")
}

/// Why a drill with a policy tested a moment ago is not started, by the policy's name when
/// the caller may read it (`getOnCallFireDrillPolicyTooSoonMessage`).
pub fn fire_drill_policy_too_soon_message(policy_name: &str, wait_in_seconds: f64) -> String {
    let wait = describe_test_page_wait(wait_in_seconds);
    if policy_name.is_empty() {
        format!("An on-call policy of this fire drill was tested a moment ago, so the fire drill was not started. Wait {wait}, then run it again.")
    } else {
        format!("On-call policy {policy_name} was tested a moment ago, so the fire drill was not started. Wait {wait}, then run it again.")
    }
}

/// Extracts a UUID string from either a raw JSON string or Node's `{ "_type": "ObjectID", "value": "..." }` wrapper.
fn extract_json_id(val: &Value) -> Option<String> {
    if let Some(s) = val.as_str() {
        let trimmed = js_trim(s);
        return (!trimmed.is_empty()).then(|| trimmed.to_lowercase());
    }
    val.get("value")
        .and_then(Value::as_str)
        .map(js_trim)
        .filter(|s| !s.is_empty())
        .map(str::to_lowercase)
}

fn extract_json_id_list(val: Option<&Value>) -> Vec<String> {
    let Some(arr) = val.and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for item in arr {
        if let Some(id) = extract_json_id(item) {
            if seen.insert(id.clone()) {
                out.push(id);
            }
        }
    }
    out
}

/// Inputs used to project a [`MonitorSummary`] into Node's [`WhoIsToldResult`] for Fire Drill
/// (`WhoIsToldService.getForMonitor`, `#13876`).
#[derive(Debug)]
pub struct MonitorWhoIsToldContext<'a> {
    /// Policy names indexed by lowercase policy UUID (only policies belonging to this project).
    pub policy_names: &'a HashMap<String, String>,
    /// Whether the caller may read on-call policies (`is_hidden = !can_read_policies`).
    pub can_read_policies: bool,
    /// Incident severity names by lowercase severity UUID.
    pub incident_severity_names: &'a HashMap<String, String>,
    /// Fallback incident severity UUID when a criteria incident omits one (project's first).
    pub default_incident_severity_id: Option<&'a str>,
    /// Alert severity names by lowercase severity UUID.
    pub alert_severity_names: &'a HashMap<String, String>,
    /// Fallback alert severity UUID when a criteria alert omits one (project's first).
    pub default_alert_severity_id: Option<&'a str>,
    /// Project `IncidentOnCallRule` rows (enabled rules add their policies to matching criteria).
    pub incident_on_call_rules: &'a [OnCallRuleRecord],
    /// Project `AlertOnCallRule` rows (enabled rules add their policies to matching criteria).
    pub alert_on_call_rules: &'a [OnCallRuleRecord],
}

/// Builds a [`WhoIsToldResult`] directly from a monitor's `monitorSteps` criteria (and matching
/// project on-call rules), falling back to `monitor.on_call_policy_ids` when `monitor_steps` is
/// absent (`#13876`). Policies are strictly derived from the monitor and project rules, never from
/// request payloads.
pub fn build_who_is_told_from_monitor(
    monitor: &MonitorSummary,
    ctx: &MonitorWhoIsToldContext<'_>,
) -> WhoIsToldResult {
    let build_policies =
        |raw_ids: Vec<String>, rules: &[OnCallRuleRecord]| -> Vec<WhoIsToldPolicy> {
            let mut seen = HashSet::new();
            let mut ordered = Vec::new();
            for id in raw_ids {
                let lower = id.to_lowercase();
                if seen.insert(lower.clone()) {
                    ordered.push(lower);
                }
            }
            for rule in rules {
                if !rule.is_enabled {
                    continue;
                }
                for pid in &rule.on_call_duty_policy_ids {
                    let lower = pid.to_lowercase();
                    if seen.insert(lower.clone()) {
                        ordered.push(lower);
                    }
                }
            }
            // A policy that is deleted or another project's pages nobody, so it is left out, as
            // the card leaves it out.
            ordered
                .into_iter()
                .filter_map(|id| {
                    let policy_name = ctx.policy_names.get(&id)?;
                    Some(WhoIsToldPolicy {
                        name: if ctx.can_read_policies {
                            policy_name.clone()
                        } else {
                            String::new()
                        },
                        is_hidden: !ctx.can_read_policies,
                        id,
                    })
                })
                .collect()
        };

    let mut criteria_out = Vec::new();

    if let Some(steps_root) = monitor.monitor_steps.as_ref() {
        let step_instances = steps_root
            .pointer("/value/monitorStepsInstanceArray")
            .or_else(|| steps_root.get("monitorStepsInstanceArray"))
            .and_then(Value::as_array);
        if let Some(steps) = step_instances {
            for (step_idx, step) in steps.iter().enumerate() {
                let step_val = step.get("value").unwrap_or(step);
                let criteria_arr = step_val
                    .pointer("/monitorCriteria/value/monitorCriteriaInstanceArray")
                    .or_else(|| step_val.pointer("/monitorCriteria/monitorCriteriaInstanceArray"))
                    .and_then(Value::as_array);
                let Some(instances) = criteria_arr else {
                    continue;
                };
                for (crit_idx, crit) in instances.iter().enumerate() {
                    let crit_val = crit.get("value").unwrap_or(crit);
                    if crit_val.get("isEnabled").and_then(Value::as_bool) == Some(false) {
                        continue;
                    }
                    let crit_id = crit_val
                        .get("id")
                        .and_then(Value::as_str)
                        .map(js_trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                        .unwrap_or_else(|| format!("step-{step_idx}-criteria-{crit_idx}"));
                    let crit_name = crit_val
                        .get("name")
                        .and_then(Value::as_str)
                        .map(js_trim)
                        .filter(|s| !s.is_empty())
                        .unwrap_or("Offline")
                        .to_string();

                    let mut events = Vec::new();

                    // Incidents opened by this criteria.
                    let creates_incidents = crit_val
                        .get("createIncidents")
                        .and_then(Value::as_bool)
                        .unwrap_or(true);
                    if creates_incidents {
                        if let Some(incidents) = crit_val.get("incidents").and_then(Value::as_array)
                        {
                            for inc in incidents {
                                let inc_id = inc
                                    .get("id")
                                    .and_then(Value::as_str)
                                    .map(js_trim)
                                    .filter(|s| !s.is_empty())
                                    .map(str::to_string);
                                let title = inc
                                    .get("title")
                                    .and_then(Value::as_str)
                                    .map(js_trim)
                                    .filter(|s| !s.is_empty())
                                    .map(str::to_string)
                                    .unwrap_or_else(|| format!("{} is offline", monitor.name));
                                let severity_id = inc
                                    .get("incidentSeverityId")
                                    .and_then(extract_json_id)
                                    .or_else(|| {
                                        monitor
                                            .default_severity_id
                                            .as_ref()
                                            .map(|s| s.to_lowercase())
                                    })
                                    .or_else(|| {
                                        ctx.default_incident_severity_id.map(str::to_lowercase)
                                    });
                                let severity_name = severity_id
                                    .as_deref()
                                    .and_then(|sid| ctx.incident_severity_names.get(sid))
                                    .cloned()
                                    .unwrap_or_else(|| "Critical".to_string());
                                let raw_policies = extract_json_id_list(inc.get("onCallPolicyIds"));
                                let policies =
                                    build_policies(raw_policies, ctx.incident_on_call_rules);
                                events.push(WhoIsToldEvent {
                                    kind: FireDrillRecordKind::Incident,
                                    id: inc_id,
                                    severity_id,
                                    title,
                                    severity_name,
                                    policies,
                                    is_hidden: Some(false),
                                    declares: None,
                                    grouping_rule: None,
                                });
                            }
                        }
                    }

                    // Alerts opened by this criteria.
                    let creates_alerts = crit_val
                        .get("createAlerts")
                        .and_then(Value::as_bool)
                        .unwrap_or(true);
                    if creates_alerts {
                        if let Some(alerts) = crit_val.get("alerts").and_then(Value::as_array) {
                            for alert in alerts {
                                let alert_id = alert
                                    .get("id")
                                    .and_then(Value::as_str)
                                    .map(js_trim)
                                    .filter(|s| !s.is_empty())
                                    .map(str::to_string);
                                let title = alert
                                    .get("title")
                                    .and_then(Value::as_str)
                                    .map(js_trim)
                                    .filter(|s| !s.is_empty())
                                    .map(str::to_string)
                                    .unwrap_or_else(|| format!("{} alert", monitor.name));
                                let severity_id = alert
                                    .get("alertSeverityId")
                                    .and_then(extract_json_id)
                                    .or_else(|| {
                                        ctx.default_alert_severity_id.map(str::to_lowercase)
                                    })
                                    .or_else(|| {
                                        monitor
                                            .default_severity_id
                                            .as_ref()
                                            .map(|s| s.to_lowercase())
                                    })
                                    .or_else(|| {
                                        ctx.default_incident_severity_id.map(str::to_lowercase)
                                    });
                                let severity_name = severity_id
                                    .as_deref()
                                    .and_then(|sid| ctx.alert_severity_names.get(sid))
                                    .cloned()
                                    .unwrap_or_else(|| "Critical".to_string());
                                let raw_policies =
                                    extract_json_id_list(alert.get("onCallPolicyIds"));
                                let policies =
                                    build_policies(raw_policies, ctx.alert_on_call_rules);
                                events.push(WhoIsToldEvent {
                                    kind: FireDrillRecordKind::Alert,
                                    id: alert_id,
                                    severity_id,
                                    title,
                                    severity_name,
                                    policies,
                                    is_hidden: Some(false),
                                    declares: None,
                                    grouping_rule: None,
                                });
                            }
                        }
                    }

                    if !events.is_empty() {
                        criteria_out.push(WhoIsToldCriteria {
                            id: crit_id,
                            name: crit_name,
                            events,
                        });
                    }
                }
            }
        }
    }

    // Fallback for lightweight MonitorSummary rows constructed without `monitor_steps`.
    if criteria_out.is_empty() && !monitor.on_call_policy_ids.is_empty() {
        let severity_id = monitor
            .default_severity_id
            .as_ref()
            .map(|s| s.to_lowercase())
            .or_else(|| ctx.default_incident_severity_id.map(str::to_lowercase));
        let severity_name = severity_id
            .as_deref()
            .and_then(|sid| ctx.incident_severity_names.get(sid))
            .cloned()
            .unwrap_or_else(|| "Critical".to_string());
        let policies = build_policies(
            monitor.on_call_policy_ids.clone(),
            ctx.incident_on_call_rules,
        );
        criteria_out.push(WhoIsToldCriteria {
            id: "c".to_string(),
            name: "Monitor Offline".to_string(),
            events: vec![WhoIsToldEvent {
                kind: FireDrillRecordKind::Incident,
                id: Some("t".to_string()),
                severity_id,
                title: format!("{} is offline", monitor.name),
                severity_name,
                policies,
                is_hidden: Some(false),
                declares: None,
                grouping_rule: None,
            }],
        });
    }

    WhoIsToldResult {
        monitor_id: monitor.id.to_lowercase(),
        monitor_name: monitor.name.clone(),
        criteria: criteria_out,
    }
}
