//! Security Case Response Plan builder and inputs (`ResponsePlanTypes.ts`, `ResponsePlanKeys.ts`,
//! `ResponsePlanInputs.ts`, `ResponsePlanLinks.ts`, `ResponsePlanWords.ts`,
//! `ResponsePlanBuilder.ts`, `RequestOutcomeSummary.ts`, `CaseClaimedClientAddress.ts`,
//! `SecurityCaseTriageDecision.ts`).

mod builder;
mod extractors;

pub use builder::*;
pub use extractors::*;

use crate::security_case_context::matches::{SecurityCaseMatchesJson, UnvouchedProxyReason};
use crate::security_case_step_checks::types::{
    format_english_number, ResponseLink, SecurityCaseStepCheckEvidence, SecurityCaseStepCheckState,
    SentenceTemplate,
};
use crate::security_signals::entities::SecurityEntity;
use chrono::{DateTime, Utc};
use ou_security::log_parsers::request_outcome::SecurityEventRequestOutcome;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};

// ============================================================================
// 1. ResponsePlanKeys (`ResponsePlanKeys.ts`)
// ============================================================================

/// Maximum length of a step key (`RESPONSE_STEP_KEY_MAX_LENGTH`).
pub const RESPONSE_STEP_KEY_MAX_LENGTH: usize = 100;

/// Prefix for rule-authored response step keys (`DETECTION_RULE_RESPONSE_STEP_KEY_PREFIX`).
pub const DETECTION_RULE_RESPONSE_STEP_KEY_PREFIX: &str = "rule:";

/// Step kind prefixes (`RESPONSE_STEP_KINDS`).
#[derive(Debug, Clone, Copy)]
pub struct ResponseStepKinds {
    /// Take the case.
    pub take: &'static str,
    /// Check how far requests got.
    pub requests: &'static str,
    /// Rule out a false positive.
    pub false_positive: &'static str,
    /// Block a public IP at the edge.
    pub block_ip: &'static str,
    /// Isolate a private IP.
    pub find_ip: &'static str,
    /// Contain a user account.
    pub user: &'static str,
    /// Contain a host.
    pub host: &'static str,
    /// Block a domain.
    pub block_domain: &'static str,
    /// Quarantine/block a file hash.
    pub quarantine_file: &'static str,
    /// Block a C2 IP on every machine.
    pub block_ip_everywhere: &'static str,
    /// Find an address hidden by a scrub rule.
    pub hidden_address: &'static str,
    /// Find an address only claimed by requests.
    pub claimed_address: &'static str,
    /// Find a user hidden by a scrub rule.
    pub hidden_user: &'static str,
    /// Declare an incident.
    pub incident: &'static str,
    /// Mark the case Contained.
    pub mark_contained: &'static str,
    /// Run an AI-suggested playbook.
    pub playbook: &'static str,
    /// An AI-suggested step.
    pub ai: &'static str,
    /// Close the case.
    pub close: &'static str,
    /// Fix an exploited public route.
    pub fix_public_app: &'static str,
    /// Reset credentials / tokens.
    pub fix_credentials: &'static str,
    /// Harden brute-forced accounts (MFA).
    pub fix_brute_force: &'static str,
    /// Undo attack account changes.
    pub fix_account_changes: &'static str,
    /// Lift CrowdSec's ban on project's own address.
    pub lift_crowdsec_ban: &'static str,
    /// Allowlist project's own address in CrowdSec.
    pub allowlist_in_crowdsec: &'static str,
}

/// Canonical step kind prefixes (`RESPONSE_STEP_KINDS`).
pub const RESPONSE_STEP_KINDS: ResponseStepKinds = ResponseStepKinds {
    take: "confirm:take",
    requests: "confirm:requests",
    false_positive: "confirm:false-positive",
    block_ip: "contain:block-ip",
    find_ip: "contain:find-ip",
    user: "contain:user",
    host: "contain:host",
    block_domain: "contain:block-domain",
    quarantine_file: "contain:quarantine-file",
    block_ip_everywhere: "contain:block-ip-everywhere",
    hidden_address: "contain:hidden-address",
    claimed_address: "contain:claimed-address",
    hidden_user: "contain:hidden-user",
    incident: "contain:incident",
    mark_contained: "contain:mark-contained",
    playbook: "playbook",
    ai: "ai",
    close: "close",
    fix_public_app: "fix:public-app",
    fix_credentials: "fix:credentials",
    fix_brute_force: "fix:brute-force",
    fix_account_changes: "fix:account-changes",
    lift_crowdsec_ban: "contain:lift-crowdsec-ban",
    allowlist_in_crowdsec: "fix:crowdsec-allowlist",
};

/// FNV-1a 32-bit hash over UTF-16 code units, matching Node's `hashText` (`charCodeAt`).
pub fn hash_text(text: &str) -> String {
    let mut hash: u32 = 0x811c_9dc5;
    for unit in text.encode_utf16() {
        hash ^= u32::from(unit);
        hash = hash.wrapping_mul(0x0100_0193);
    }
    format!("{hash:08x}")
}

/// Stable step key (`getResponseStepKey`).
pub fn get_response_step_key(kind: &str, value: Option<&str>) -> String {
    let about = value.unwrap_or("").trim().to_lowercase();
    if about.is_empty() {
        return kind.to_string();
    }
    let key = format!("{kind}:{about}");
    if key.encode_utf16().count() <= RESPONSE_STEP_KEY_MAX_LENGTH {
        key
    } else {
        format!("{kind}:#{}", hash_text(&about))
    }
}

/// Whether `step_key` is of `kind` (`isResponseStepOfKind`).
pub fn is_response_step_of_kind(step_key: &str, kind: &str) -> bool {
    step_key == kind
        || step_key
            .strip_prefix(kind)
            .is_some_and(|rest| rest.starts_with(':'))
}

/// Key for a rule-authored response step (`getDetectionRuleResponseStepKey`).
pub fn get_detection_rule_response_step_key(step_id: &str) -> String {
    format!("{DETECTION_RULE_RESPONSE_STEP_KEY_PREFIX}{step_id}")
}

// ============================================================================
// 2. ResponsePlanWords (`ResponsePlanWords.ts`)
// ============================================================================

/// Exact English templates for Response Plan steps (`ResponsePlanWords.ts`).
pub mod plan_words {
    use crate::security_case_step_checks::types::PluralTemplate;

    /// Playbook run waiting for approval.
    pub const STEP_RUN_WAITING: &str =
        "Its run is waiting for approval on the case's Playbooks page.";
    /// Playbook run still going.
    pub const STEP_RUN_RUNNING: &str = "Its run has not finished yet.";
    /// Playbook run failed.
    pub const STEP_RUN_FAILED: &str = "Its last run failed. See why on the case's Playbooks page.";
    /// All requests turned away detail.
    pub const REQUESTS_ALL_TURNED_AWAY: PluralTemplate = PluralTemplate {
        one: "The request was turned away.",
        other: "All {{count}} requests were turned away.",
    };
    /// Some requests got through detail.
    pub const REQUESTS_GOT_THROUGH: PluralTemplate = PluralTemplate {
        one: "{{through}} of {{count}} request got past the app's checks.",
        other: "{{through}} of {{count}} requests got past the app's checks.",
    };
    /// Take the case.
    pub const STEP_TAKE: &str = "Take the case, so the team knows who is on it.";
    /// Check traces of requests that got through.
    pub const STEP_REQUESTS_THROUGH: &str =
        "Find out what the requests that got through reached: open their traces.";
    /// Check nothing else from value got through.
    pub const STEP_REQUESTS_TURNED_AWAY: &str =
        "Check that nothing else from {{value}} got through.";
    /// Check whether any requests got through.
    pub const STEP_REQUESTS_UNKNOWN: &str =
        "Check whether any of the requests got through: open their traces.";
    /// False positive with named entity.
    pub const STEP_FALSE_POSITIVE_VALUE: &str =
        "Rule out a false positive: is {{value}} a scanner, a test or a job your team runs?";
    /// False positive general.
    pub const STEP_FALSE_POSITIVE: &str =
        "Rule out a false positive: is this something your team does on purpose?";
    /// Run AI-suggested playbook.
    pub const STEP_AI_PLAYBOOK: &str = "Run {{playbook}}, the playbook OneUptime AI suggests.";
    /// Block public IP by hand.
    pub const STEP_BLOCK_PUBLIC_IP: &str =
        "Block {{value}} at your firewall, WAF or load balancer.";
    /// Isolate private IP.
    pub const STEP_ISOLATE_PRIVATE_IP: &str =
        "Find the machine at {{value}}, and take it off the network if it is compromised.";
    /// Contain user with playbook.
    pub const STEP_CONTAIN_USER_PLAYBOOK: &str =
        "If {{value}}'s account is compromised, suspend it and end its sessions with {{playbook}}.";
    /// Contain user by hand.
    pub const STEP_CONTAIN_USER: &str =
        "If {{value}}'s account is compromised, suspend it and end its sessions in your identity provider.";
    /// Contain host with playbook.
    pub const STEP_CONTAIN_HOST_PLAYBOOK: &str =
        "If {{value}} is compromised, cut it off the network with {{playbook}}.";
    /// Contain host by hand.
    pub const STEP_CONTAIN_HOST: &str =
        "If {{value}} is compromised, take it off the network until it has been checked.";
    /// Block domain by hand.
    pub const STEP_BLOCK_DOMAIN: &str = "Block {{value}} at your DNS filter or web proxy.";
    /// Quarantine file by hand.
    pub const STEP_QUARANTINE_FILE: &str =
        "Find the file {{value}} on your machines and quarantine it.";
    /// Block C2 IP by hand.
    pub const STEP_BLOCK_C2_BY_HAND: &str =
        "Block {{value}} on every machine too, at your EDR or egress firewall, so none of them can reach it.";
    /// Lift CrowdSec ban by hand.
    pub const STEP_LIFT_CROWDSEC_BAN_BY_HAND: &str =
        "Lift CrowdSec's ban of {{value}}, your own address, on the CrowdSec host.";
    /// Allowlist own address in CrowdSec.
    pub const STEP_ALLOWLIST_IN_CROWDSEC: &str =
        "Allowlist {{value}} in CrowdSec, so it never bans your own address again.";
    /// Allowlist creation detail.
    pub const STEP_ALLOWLIST_IN_CROWDSEC_DETAIL: &str =
        "Make the allowlist once first: {{command}}";
    /// Hidden/claimed address step.
    pub const STEP_FIND_HIDDEN_ADDRESS: &str =
        "Find the address these requests came from in your load balancer's or firewall's logs, and block it there.";
    /// Hidden address detail.
    pub const ADDRESS_HIDDEN_FROM_CASE: &str = "A scrub rule hid it from every event of this case.";
    /// Hidden address by rule detail.
    pub const ADDRESS_HIDDEN_FROM_CASE_BY_RULE: &str =
        "The scrub rule {{rule}} hid it from every event of this case.";
    /// Claimed address detail without address.
    pub const CLAIMED_NOT_VERIFIED: &str = "Claimed by the request, not verified";
    /// Claimed address detail with address.
    pub const CLAIMED_ADDRESS_NOT_VERIFIED: &str =
        "Claimed by the request, not verified: {{address}}";
    /// Hidden user step.
    pub const STEP_FIND_HIDDEN_USER: &str =
        "If the account behind these events is compromised, find it in your identity provider's or your app's own logs, then suspend it and end its sessions.";
    /// Hidden user detail.
    pub const USER_HIDDEN_FROM_CASE: &str =
        "A scrub rule hid the user from every event of this case.";
    /// Declare incident.
    pub const STEP_DECLARE_INCIDENT: &str =
        "Declare an incident if customers or production are affected.";
    /// Mark contained.
    pub const STEP_MARK_CONTAINED: &str =
        "Mark the case Contained once the threat can no longer do harm.";
    /// Fix public app route.
    pub const STEP_FIX_PUBLIC_APP_ROUTE: &str =
        "Fix how {{route}} handles what it is sent, and patch the software behind it.";
    /// Fix public app general.
    pub const STEP_FIX_PUBLIC_APP: &str =
        "Patch the public-facing software the requests went to, and check how it handles what it is sent.";
    /// Fix brute force.
    pub const STEP_FIX_BRUTE_FORCE: &str =
        "Make sure the accounts it went after use MFA, and lock out repeated failed sign-ins.";
    /// Fix credentials with user.
    pub const STEP_FIX_CREDENTIALS_VALUE: &str =
        "Reset {{value}}'s password, and revoke their keys and tokens.";
    /// Fix credentials general.
    pub const STEP_FIX_CREDENTIALS: &str =
        "Rotate the passwords, keys and tokens that may have been exposed.";
    /// Fix account changes.
    pub const STEP_FIX_ACCOUNT_CHANGES: &str =
        "Undo what changed on the account that you did not expect: roles, keys and MFA devices.";
    /// Fix execution.
    pub const STEP_FIX_EXECUTION: &str =
        "Find out what ran the command, remove it, and check it has not come back.";
    /// Fix persistence.
    pub const STEP_FIX_PERSISTENCE: &str =
        "Remove anything set to run again: new accounts, keys, scheduled tasks or services.";
    /// Fix privilege escalation.
    pub const STEP_FIX_PRIVILEGE: &str =
        "Take back any access that was raised, and find out how it was raised.";
    /// Fix defenses.
    pub const STEP_FIX_DEFENSES: &str =
        "Turn back on what was switched off: logging, an agent or a security setting.";
    /// Fix discovery.
    pub const STEP_FIX_DISCOVERY: &str =
        "Find out what the scan could reach, and close what should not be reachable.";
    /// Fix lateral movement.
    pub const STEP_FIX_LATERAL: &str =
        "Check the other machines the attacker could reach from here.";
    /// Fix exfiltration.
    pub const STEP_FIX_DATA: &str =
        "Find out what data left and where it went, and rotate any secrets it held.";
    /// Fix C2.
    pub const STEP_FIX_C2: &str =
        "Find every machine that talked to the same address, and clean each one.";
    /// Fix impact.
    pub const STEP_FIX_IMPACT: &str =
        "Restore what was deleted or encrypted from backups you trust.";
    /// Fix general.
    pub const STEP_FIX_GENERAL: &str = "Fix what let this happen, so the next attempt fails.";
    /// Close case.
    pub const STEP_CLOSE: &str = "Close the case with a verdict once it is fixed.";

    /// Button labels.
    pub const ACTION_ASSIGN_TO_ME: &str = "Assign to Me";
    /// Open traces button.
    pub const ACTION_OPEN_TRACES: &str = "Open Their Traces";
    /// Open events button.
    pub const ACTION_OPEN_EVENTS: &str = "Open Events";
    /// Open scrub rules button.
    pub const ACTION_OPEN_SCRUB_RULES: &str = "Open Scrub Rules";
    /// Add exception button.
    pub const ACTION_ADD_EXCEPTION: &str = "Add Exception";
    /// Run playbook button.
    pub const ACTION_RUN_PLAYBOOK: &str = "Run Playbook";
    /// Declare incident button.
    pub const ACTION_DECLARE_INCIDENT: &str = "Declare Incident";
    /// Mark contained button.
    pub const ACTION_MARK_CONTAINED: &str = "Mark as Contained";
    /// Close case button.
    pub const ACTION_CLOSE_CASE: &str = "Close Case";
}

// ============================================================================
// 3. ResponsePlanTypes (`ResponsePlanTypes.ts`)
// ============================================================================

/// Case stage (`SecurityCaseStage`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SecurityCaseStage {
    /// New.
    New = 0,
    /// Acknowledged.
    Acknowledged = 1,
    /// Contained.
    Contained = 2,
    /// Closed.
    Closed = 3,
}

#[cfg(test)]
impl SecurityCaseStage {
    /// Parses a stage name as returned by `CaseValues::status_stage`.
    pub fn from_name(name: &str) -> Self {
        match name {
            "Acknowledged" => Self::Acknowledged,
            "Contained" => Self::Contained,
            "Closed" => Self::Closed,
            _ => Self::New,
        }
    }
}

/// Phase of a Response Plan (`ResponsePhase`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ResponsePhase {
    /// Confirm it is real.
    Confirm,
    /// Contain it.
    Contain,
    /// Fix what let it happen.
    Fix,
    /// Close the case.
    Close,
}

/// Phases in plan order (`RESPONSE_PHASES`).
pub const RESPONSE_PHASES: [ResponsePhase; 4] = [
    ResponsePhase::Confirm,
    ResponsePhase::Contain,
    ResponsePhase::Fix,
    ResponsePhase::Close,
];

/// What a step's button does (`ResponseActionKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResponseActionKind {
    /// Assign to me.
    AssignToMe,
    /// Run a playbook.
    RunPlaybook,
    /// Add a detection rule exception.
    AddRuleException,
    /// Declare an incident.
    DeclareIncident,
    /// Mark the case Contained.
    MarkContained,
    /// Close the case.
    CloseCase,
    /// Open traces/events/scrub rules.
    OpenRoute,
}

/// Step button descriptor (`ResponseAction`).
#[derive(Debug, Clone)]
pub struct ResponseAction {
    /// Action kind.
    pub kind: ResponseActionKind,
    /// English button key.
    pub title: String,
    /// Playbook UUID.
    pub playbook_id: Option<String>,
    /// Detection rule UUID.
    pub detection_rule_id: Option<String>,
    /// Entity acted on.
    pub entity: Option<SecurityEntity>,
    /// Link opened by `OpenRoute`.
    pub link: Option<ResponseLink>,
}

/// How a step is completed (`ResponseStepCompletion`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResponseStepCompletion {
    /// Completed by case state.
    ByCase,
    /// Completed by task tick or check.
    ByTask,
}

/// Template text carried by a step (`ResponseText`).
#[derive(Debug, Clone)]
pub struct ResponseText {
    /// English template (single or plural).
    pub template: SentenceTemplate,
    /// Placeholder values.
    pub values: BTreeMap<String, String>,
    /// Numeric values.
    pub numbers: BTreeMap<String, f64>,
    /// Plural count.
    pub count: Option<i64>,
    /// Named lists.
    pub lists: BTreeMap<String, Vec<String>>,
}

impl ResponseText {
    /// Single-string template with values.
    pub fn plain(template: &'static str) -> Self {
        Self {
            template: SentenceTemplate::Single(template.to_string()),
            values: BTreeMap::new(),
            numbers: BTreeMap::new(),
            count: None,
            lists: BTreeMap::new(),
        }
    }

    /// Single-string template with key-value pairs.
    pub fn with_values(
        template: &'static str,
        values: impl IntoIterator<Item = (&'static str, String)>,
    ) -> Self {
        Self {
            template: SentenceTemplate::Single(template.to_string()),
            values: values
                .into_iter()
                .map(|(k, v)| (k.to_string(), v))
                .collect(),
            numbers: BTreeMap::new(),
            count: None,
            lists: BTreeMap::new(),
        }
    }

    /// Renders this step text in English (`translate` with English locale).
    pub fn render_english(&self) -> String {
        let mut out = match &self.template {
            SentenceTemplate::Single(t) => t.clone(),
            SentenceTemplate::Plural { one, other } => {
                if self.count == Some(1) {
                    one.clone()
                } else {
                    other.clone()
                }
            }
        };
        if let Some(count) = self.count {
            out = out.replace("{{count}}", &format_english_number(count as f64));
        }
        for (k, v) in &self.values {
            out = out.replace(&format!("{{{{{k}}}}}"), v);
        }
        for (k, n) in &self.numbers {
            out = out.replace(&format!("{{{{{k}}}}}"), &format_english_number(*n));
        }
        for (k, list) in &self.lists {
            out = out.replace(&format!("{{{{{k}}}}}"), &list.join(", "));
        }
        out
    }
}

/// Unvouched forwarding info on a block step (`ResponseUnvouchedForwarding`).
#[derive(Debug, Clone)]
pub struct ResponseUnvouchedForwarding {
    /// Proxy address or `""`.
    pub proxy: String,
    /// Unvouched reason.
    pub reason: UnvouchedProxyReason,
}

/// Latest persisted step check for one step (`ResponseStepCheck`).
#[derive(Debug, Clone)]
pub struct ResponseStepCheck {
    /// Step key.
    pub step_key: String,
    /// Check state.
    pub state: SecurityCaseStepCheckState,
    /// Structured evidence.
    pub evidence: SecurityCaseStepCheckEvidence,
    /// Last checked timestamp.
    pub checked_at: Option<DateTime<Utc>>,
    /// Timestamp when check entered `state`.
    pub state_since: Option<DateTime<Utc>>,
}

/// One step in a built Response Plan (`ResponseStep`).
#[derive(Debug, Clone)]
pub struct ResponseStep {
    /// Stable step key (<= 100 chars).
    pub key: String,
    /// Plan phase.
    pub phase: ResponsePhase,
    /// Step text template.
    pub text: ResponseText,
    /// AI-authored step text, if any.
    pub ai_text: Option<String>,
    /// Rule-authored step text, if any.
    pub rule_text: Option<String>,
    /// Optional detail line.
    pub detail: Option<ResponseText>,
    /// Whether the detail is a warning.
    pub is_detail_warning: bool,
    /// Quoted rule false positives.
    pub quotes: Vec<String>,
    /// Done outside OneUptime.
    pub is_outside_oneuptime: bool,
    /// Copyable value.
    pub copy_value: Option<String>,
    /// Unvouched forwarding notice.
    pub unvouched_forwarding: Option<ResponseUnvouchedForwarding>,
    /// Optional action button.
    pub action: Option<ResponseAction>,
    /// Completion kind.
    pub completion: ResponseStepCompletion,
    /// Whether completed.
    pub is_done: bool,
    /// Linked task UUID.
    pub task_id: Option<String>,
    /// Person who ticked the task.
    pub done_by_name: Option<String>,
    /// Timestamp task was ticked.
    pub done_at: Option<DateTime<Utc>>,
    /// Latest step check.
    pub check: Option<ResponseStepCheck>,
    /// True when `check.state` is `Verified` or `NotNeeded`.
    pub is_checked_by_oneuptime: bool,
}

impl ResponseStep {
    /// Human-readable English step title (`getResponseStepTitle`).
    pub fn english_title(&self) -> String {
        let raw = self
            .ai_text
            .as_deref()
            .filter(|s| !s.is_empty())
            .or_else(|| self.rule_text.as_deref().filter(|s| !s.is_empty()))
            .map(str::to_string)
            .unwrap_or_else(|| self.text.render_english());
        raw.split_whitespace().collect::<Vec<_>>().join(" ")
    }
}

/// Status of the latest playbook run for a playbook (`ResponsePlaybookRunState`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResponsePlaybookRunState {
    /// Waiting for approval.
    Waiting,
    /// Queued or running.
    Running,
    /// Failed.
    Failed,
}

/// Enabled playbook summary (`ResponsePlaybook`).
#[derive(Debug, Clone)]
pub struct ResponsePlaybook {
    /// Playbook UUID.
    pub id: String,
    /// Playbook name.
    pub name: String,
    /// Distinct step action names.
    pub actions: Vec<String>,
}

/// Case task bound to a response step (`ResponseTask`).
#[derive(Debug, Clone)]
pub struct ResponseTask {
    /// Task UUID.
    pub id: String,
    /// Step key (`responseStepKey`).
    pub response_step_key: String,
    /// Whether marked done.
    pub is_done: bool,
    /// Timestamp marked done.
    pub done_at: Option<DateTime<Utc>>,
    /// User name/email who marked it done.
    pub done_by_name: Option<String>,
}

/// Built Response Plan (`ResponsePlan`).
#[derive(Debug, Clone)]
pub struct ResponsePlan {
    /// Ordered steps across Confirm -> Contain -> Fix -> Close.
    pub steps: Vec<ResponseStep>,
    /// Done step count.
    pub done: usize,
    /// Total step count.
    pub total: usize,
    /// Steps done by OneUptime's own check.
    pub checked: usize,
    /// Whether every containment step is done and case can be marked Contained.
    pub is_ready_to_mark_contained: bool,
    /// Whether every containment step is verified/not-needed by OneUptime's own check.
    pub is_containment_verified: bool,
    /// Step keys currently in `Regressed` state.
    pub regressed_step_keys: Vec<String>,
}

/// AI triage info passed into the plan builder.
#[derive(Debug, Clone, Default)]
pub struct ResponsePlanAiInput {
    /// Suggested playbook UUID.
    pub suggested_playbook_id: Option<String>,
    /// Triage report markdown.
    pub report: Option<String>,
}

/// Inputs to [`build_response_plan`] (`ResponsePlanInput`).
#[derive(Debug, Clone)]
pub struct ResponsePlanInput {
    /// Case entities.
    pub entities: Vec<SecurityEntity>,
    /// MITRE ATT&CK tactic IDs.
    pub mitre_tactics: Vec<String>,
    /// MITRE ATT&CK technique IDs.
    pub mitre_techniques: Vec<String>,
    /// Whether assigned to a person or actively worked by AI.
    pub is_assigned: bool,
    /// Whether linked to an incident.
    pub has_incident: bool,
    /// Current case stage.
    pub stage: SecurityCaseStage,
    /// Whether the project has a Contained status.
    pub has_contained_status: bool,
    /// Case matches (or `None` if unreadable).
    pub matches: Option<SecurityCaseMatchesJson>,
    /// Enabled playbooks.
    pub playbooks: Vec<ResponsePlaybook>,
    /// Playbook IDs that succeeded on this case.
    pub ran_playbook_ids: Vec<String>,
    /// Latest non-succeeded run states by playbook ID.
    pub playbook_run_states: HashMap<String, ResponsePlaybookRunState>,
    /// Case tasks keyed by responseStepKey.
    pub tasks: Vec<ResponseTask>,
    /// AI triage info.
    pub ai: Option<ResponsePlanAiInput>,
    /// Latest persisted step checks.
    pub checks: Vec<ResponseStepCheck>,
}

// ============================================================================
// 4. RequestOutcomeSummary (`RequestOutcomeSummary.ts`)
// ============================================================================

/// Summary classification of request outcomes (`RequestOutcomeSummaryKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RequestOutcomeSummaryKind {
    /// Every followed request was rejected.
    AllTurnedAway,
    /// At least one got past the app's checks.
    SomeGotThrough,
    /// No request was followed into its trace.
    NotFollowed,
}

/// Summary of followed request outcomes (`RequestOutcomeSummary`).
#[derive(Debug, Clone)]
pub struct RequestOutcomeSummary {
    /// Classification.
    pub kind: RequestOutcomeSummaryKind,
    /// Total followed requests.
    pub followed: i64,
    /// Requests past the app's checks.
    pub through: i64,
}

pub(super) const OUTCOMES_MOST_SERIOUS_FIRST: &[SecurityEventRequestOutcome] = &[
    SecurityEventRequestOutcome::ReachedDatabase,
    SecurityEventRequestOutcome::Errored,
    SecurityEventRequestOutcome::ReachedApp,
    SecurityEventRequestOutcome::Rejected,
];

/// Summarizes detection outcome counts (`getRequestOutcomeSummary`).
pub fn get_request_outcome_summary(outcomes: &BTreeMap<String, u64>) -> RequestOutcomeSummary {
    let mut followed: i64 = 0;
    let mut through: i64 = 0;
    for &outcome in OUTCOMES_MOST_SERIOUS_FIRST {
        let count = outcomes.get(outcome.as_str()).copied().unwrap_or(0) as i64;
        if count <= 0 {
            continue;
        }
        followed += count;
        if outcome != SecurityEventRequestOutcome::Rejected {
            through += count;
        }
    }
    let kind = if followed == 0 {
        RequestOutcomeSummaryKind::NotFollowed
    } else if through > 0 {
        RequestOutcomeSummaryKind::SomeGotThrough
    } else {
        RequestOutcomeSummaryKind::AllTurnedAway
    };
    RequestOutcomeSummary {
        kind,
        followed,
        through,
    }
}
