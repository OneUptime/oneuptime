//! Security Case Response Plan builder and inputs (`ResponsePlanTypes.ts`, `ResponsePlanKeys.ts`,
//! `ResponsePlanInputs.ts`, `ResponsePlanLinks.ts`, `ResponsePlanWords.ts`,
//! `ResponsePlanBuilder.ts`, `RequestOutcomeSummary.ts`, `CaseClaimedClientAddress.ts`,
//! `SecurityCaseTriageDecision.ts`).

use crate::security_case_context::matches::{
    DetectionRuleResponseStepJson, SecurityCaseMatchedDetectionJson, SecurityCaseMatchesJson,
    UnvouchedProxyReason,
};
use crate::security_case_step_checks::helpers::{
    event_attributes, event_field, get_event_request_path, get_opening_matched_detection_json,
    ROUTE_MAX_LENGTH,
};
use crate::security_case_step_checks::types::{
    format_english_number, ResponseLink, SecurityCaseStepCheckEvidence, SecurityCaseStepCheckState,
    SentenceTemplate, RESPONSE_LINK_MAX_TRACES,
};
use crate::security_connections::crowdsec_own_address::{
    crowdsec_allowlist_add_command, crowdsec_allowlist_create_command, crowdsec_lift_command,
    CROWDSEC_OWN_ADDRESS_RULE_NAME,
};
use crate::security_signals::entities::{
    can_act_on_security_entity, infer_security_entity_type, security_entity_type_for_field,
    SecurityEntity, ENTITY_DOMAIN, ENTITY_FILE_HASH, ENTITY_HOST, ENTITY_IP_ADDRESS, ENTITY_USER,
};
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use ou_security::log_parsers::client_address_trust::{
    canonical_address, get_security_address_scope, read_claimed_client_address,
    SecurityAddressScope,
};
use ou_security::log_parsers::scrubbed::{
    get_scrub_placeholder_kind, read_hidden_address, read_hidden_event_user, HiddenAddress,
    HiddenEventUser, ScrubbedAddressRole, ScrubbedUserRole,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};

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

const OUTCOMES_MOST_SERIOUS_FIRST: &[&str] =
    &["ReachedDatabase", "Errored", "ReachedApp", "Rejected"];

/// Summarizes detection outcome counts (`getRequestOutcomeSummary`).
pub fn get_request_outcome_summary(outcomes: &BTreeMap<String, u64>) -> RequestOutcomeSummary {
    let mut followed: i64 = 0;
    let mut through: i64 = 0;
    for &outcome in OUTCOMES_MOST_SERIOUS_FIRST {
        let count = outcomes.get(outcome).copied().unwrap_or(0) as i64;
        if count <= 0 {
            continue;
        }
        followed += count;
        if outcome != "Rejected" {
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

// ============================================================================
// 5. Companion helpers (Links, AI state, Claimed/Hidden, Triage lines)
// ============================================================================

/// Whether `aiResponseState` is active (`isSecurityCaseAiResponseActive`).
pub fn is_security_case_ai_response_active(state: Option<&str>) -> bool {
    matches!(state, Some("Working" | "WaitingForPeople"))
}

/// Whether the case is taken by a person or actively worked by AI (`isSecurityCaseTaken`).
pub fn is_security_case_taken(
    assigned_to_user_id: Option<uuid::Uuid>,
    ai_took_case_at: Option<DateTime<Utc>>,
    ai_response_state: Option<&str>,
) -> bool {
    assigned_to_user_id.is_some()
        || (ai_took_case_at.is_some() && is_security_case_ai_response_active(ai_response_state))
}

/// Maximum contain entities (`RESPONSE_MAX_CONTAIN_ENTITIES`).
pub const RESPONSE_MAX_CONTAIN_ENTITIES: usize = 4;
/// Maximum tactic fix steps (`RESPONSE_MAX_FIX_STEPS`).
pub const RESPONSE_MAX_FIX_STEPS: usize = 2;
/// Maximum AI-suggested steps (`RESPONSE_MAX_AI_STEPS`).
pub const RESPONSE_MAX_AI_STEPS: usize = 5;
/// Maximum length of an AI-suggested step (`RESPONSE_AI_STEP_MAX_LENGTH`).
pub const RESPONSE_AI_STEP_MAX_LENGTH: usize = 300;
/// Maximum rule-authored response steps (`RESPONSE_MAX_RULE_STEPS`).
pub const RESPONSE_MAX_RULE_STEPS: usize = 10;

/// User containment playbook actions (`USER_CONTAINMENT_ACTIONS`).
pub const USER_CONTAINMENT_ACTIONS: &[&str] = &[
    "SuspendOktaUser",
    "EndOktaSessions",
    "DisableEntraIdUser",
    "SignOutEntraIdUser",
    "SuspendGoogleWorkspaceUser",
    "SignOutGoogleWorkspaceUser",
];

/// Host containment playbook actions (`HOST_CONTAINMENT_ACTIONS`).
pub const HOST_CONTAINMENT_ACTIONS: &[&str] = &["ContainCrowdStrikeHost", "IsolateDefenderDevice"];

/// C2 ATT&CK IDs (`C2_ATTACK_IDS`).
pub const C2_ATTACK_IDS: &[&str] = &["TA0011", "T1095", "T1105"];

/// Extracts the entity a matched detection groups on (`getDetectionEntity`).
pub fn get_detection_entity_json(
    detection: &SecurityCaseMatchedDetectionJson,
) -> Option<SecurityEntity> {
    let value = detection.group_value.trim();
    if value.is_empty() || value.contains(" / ") {
        return None;
    }
    let group_by = detection
        .rule
        .as_ref()
        .map(|r| r.group_by_field.as_str())
        .filter(|s| !s.is_empty());
    let entity_type = security_entity_type_for_field(group_by)
        .unwrap_or_else(|| infer_security_entity_type(value));
    Some(SecurityEntity::new(entity_type, value))
}

/// Picks the entity for a detection rule exception (`getDetectionExceptionEntity`).
pub fn get_detection_exception_entity(
    group_value: &str,
    entities: &[SecurityEntity],
) -> Option<SecurityEntity> {
    let skippable: Vec<&SecurityEntity> = entities
        .iter()
        .filter(|e| {
            matches!(
                e.entity_type.as_str(),
                ENTITY_USER | ENTITY_HOST | ENTITY_IP_ADDRESS
            ) && !e.value.trim().is_empty()
        })
        .collect();
    let gv = group_value.trim().to_lowercase();
    if !gv.is_empty() {
        if let Some(found) = skippable
            .iter()
            .find(|e| e.value.trim().to_lowercase() == gv)
        {
            return Some((*found).clone());
        }
    }
    skippable.first().map(|e| (*e).clone())
}

/// Addresses only claimed by events and never verified as `principalIp`
/// (`getCaseClaimedOnlyAddresses`).
pub fn get_case_claimed_only_addresses(
    matches: Option<&SecurityCaseMatchesJson>,
) -> HashSet<String> {
    let mut claimed: HashSet<String> = HashSet::new();
    let mut named: HashSet<String> = HashSet::new();
    if let Some(m) = matches {
        for detection in &m.detections {
            for event in &detection.events {
                let principal_ip = event_field(event, "principalIp");
                if let Some(p) = canonical_address(&principal_ip) {
                    named.insert(p);
                }
                if let Some(attrs) = event_attributes(event) {
                    if let Some(claim) = read_claimed_client_address(&principal_ip, attrs) {
                        if let Some(addr) = canonical_address(&claim.address) {
                            claimed.insert(addr);
                        }
                    }
                }
            }
        }
    }
    for addr in named {
        claimed.remove(&addr);
    }
    claimed
}

/// Claimed client address when no event names a verified `principalIp`
/// (`getCaseClaimedClientAddress`).
pub fn get_case_claimed_client_address(
    matches: Option<&SecurityCaseMatchesJson>,
) -> Option<String> {
    let matches = matches?;
    let mut found: Option<String> = None;
    for detection in &matches.detections {
        for event in &detection.events {
            let principal_ip = event_field(event, "principalIp");
            if !principal_ip.is_empty() {
                return None;
            }
            if let Some(attrs) = event_attributes(event) {
                if let Some(claim) = read_claimed_client_address(&principal_ip, attrs) {
                    if found
                        .as_ref()
                        .is_none_or(|f| f.is_empty() && !claim.address.is_empty())
                    {
                        found = Some(claim.address);
                    }
                }
            }
        }
    }
    found
}

/// Hidden client address when every event of the case had its principal address hidden by a scrub
/// rule (`getCaseHiddenClientAddress`).
pub fn get_case_hidden_client_address(
    matches: Option<&SecurityCaseMatchesJson>,
) -> Option<HiddenAddress> {
    let matches = matches?;
    let mut found: Option<HiddenAddress> = None;
    for detection in &matches.detections {
        for event in &detection.events {
            let principal_ip = event_field(event, "principalIp");
            let attrs = event_attributes(event)?;
            let hidden = read_hidden_address(&principal_ip, attrs, ScrubbedAddressRole::Principal)?;
            if found
                .as_ref()
                .is_none_or(|f| f.rule_name.is_empty() && !hidden.rule_name.is_empty())
            {
                found = Some(hidden);
            }
        }
    }
    found
}

/// Hidden user when every event of the case had its principal user hidden by a scrub rule
/// (`getCaseHiddenUser`).
pub fn get_case_hidden_user(matches: Option<&SecurityCaseMatchesJson>) -> Option<HiddenEventUser> {
    let matches = matches?;
    let mut found: Option<HiddenEventUser> = None;
    for detection in &matches.detections {
        for event in &detection.events {
            let user = event_field(event, "principalUser");
            if !user.is_empty() && get_scrub_placeholder_kind(&user).is_none() {
                return None;
            }
            let attrs = event_attributes(event)?;
            let hidden = read_hidden_event_user(attrs, ScrubbedUserRole::Principal)?;
            if found
                .as_ref()
                .is_none_or(|f| f.signal.is_none() && hidden.signal.is_some())
            {
                found = Some(hidden);
            }
        }
    }
    found
}

fn get_request_traces_link(
    detection: &SecurityCaseMatchedDetectionJson,
    only_through: bool,
) -> Option<ResponseLink> {
    let mut trace_ids: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for event in &detection.events {
        if only_through {
            let outcome = event_field(event, "requestOutcome");
            if outcome.is_empty() || outcome == "Rejected" {
                continue;
            }
        }
        let tid = event_field(event, "traceId");
        if !tid.is_empty() && seen.insert(tid.clone()) {
            trace_ids.push(tid);
            if trace_ids.len() >= RESPONSE_LINK_MAX_TRACES {
                break;
            }
        }
    }
    if trace_ids.is_empty() {
        return None;
    }
    let start = detection
        .window_start
        .as_deref()
        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
        .map(|d| d.with_timezone(&Utc));
    let end = detection
        .window_end
        .as_deref()
        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
        .map(|d| d.with_timezone(&Utc));
    let (start_time, end_time) = match (start, end) {
        (Some(s), Some(e)) => (
            Some(s.to_rfc3339_opts(SecondsFormat::Millis, true)),
            Some(e.to_rfc3339_opts(SecondsFormat::Millis, true)),
        ),
        _ => (None, None),
    };
    Some(ResponseLink::OpenTraces {
        trace_ids,
        start_time,
        end_time,
    })
}

fn get_detection_events_link(detection: &SecurityCaseMatchedDetectionJson) -> Option<ResponseLink> {
    let value = detection.group_value.trim();
    if value.is_empty() {
        return None;
    }
    let first = detection
        .window_start
        .as_deref()
        .or(detection.first_seen_at.as_deref())?;
    let last = detection
        .window_end
        .as_deref()
        .or(detection.last_seen_at.as_deref())?;
    let start = DateTime::parse_from_rfc3339(first)
        .ok()?
        .with_timezone(&Utc)
        - Duration::minutes(5);
    let end = DateTime::parse_from_rfc3339(last).ok()?.with_timezone(&Utc) + Duration::minutes(5);
    Some(ResponseLink::OpenEvents {
        observable: value.to_string(),
        start_time: start.to_rfc3339_opts(SecondsFormat::Millis, true),
        end_time: end.to_rfc3339_opts(SecondsFormat::Millis, true),
    })
}

/// Whether `line` is one of the triage decision lines (`isSecurityCaseTriageDecisionLine`).
pub fn is_security_case_triage_decision_line(line: &str) -> bool {
    let trimmed = line.trim_start_matches(|c: char| c.is_whitespace() || c == '*');
    let lower = trimmed.to_lowercase();
    for label in ["verdict", "priority", "playbook"] {
        if let Some(rest) = lower.strip_prefix(label) {
            let after = rest.trim_start_matches(|c: char| c.is_whitespace() || c == '*');
            if after.starts_with(':') || after.starts_with('=') {
                return true;
            }
        }
    }
    false
}

fn is_list_marker_line(line: &str) -> bool {
    let trimmed = line.trim_start();
    if let Some(rest) = trimmed
        .strip_prefix('-')
        .or_else(|| trimmed.strip_prefix('*'))
        .or_else(|| trimmed.strip_prefix('+'))
    {
        return rest.starts_with(char::is_whitespace);
    }
    let digits_len = trimmed
        .bytes()
        .take(2)
        .take_while(|b| b.is_ascii_digit())
        .count();
    if digits_len > 0 {
        let after = &trimmed[digits_len..];
        if let Some(rest) = after.strip_prefix('.').or_else(|| after.strip_prefix(')')) {
            return rest.starts_with(char::is_whitespace);
        }
    }
    false
}

fn strip_list_marker(line: &str) -> &str {
    let trimmed = line.trim_start();
    if let Some(rest) = trimmed
        .strip_prefix('-')
        .or_else(|| trimmed.strip_prefix('*'))
        .or_else(|| trimmed.strip_prefix('+'))
    {
        if rest.starts_with(char::is_whitespace) {
            return rest.trim_start();
        }
    }
    let digits_len = trimmed
        .bytes()
        .take(2)
        .take_while(|b| b.is_ascii_digit())
        .count();
    if digits_len > 0 {
        let after = &trimmed[digits_len..];
        if let Some(rest) = after.strip_prefix('.').or_else(|| after.strip_prefix(')')) {
            if rest.starts_with(char::is_whitespace) {
                return rest.trim_start();
            }
        }
    }
    line
}

fn strip_citations(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'[' {
            if let Some(rel_close) = text[i + 1..].find(']') {
                let inner = &text[i + 1..i + 1 + rel_close];
                let is_citation = !inner.is_empty()
                    && inner.split(',').all(|part| {
                        let p = part.trim();
                        p.starts_with('C')
                            && p.len() >= 2
                            && p.len() <= 4
                            && p[1..].bytes().all(|b| b.is_ascii_digit())
                    });
                if is_citation {
                    i += rel_close + 2;
                    continue;
                }
            }
        }
        if let Some(ch) = text[i..].chars().next() {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }
    out
}

fn strip_markdown_links(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(open_br) = rest.find('[') {
        out.push_str(&rest[..open_br]);
        let after_br = &rest[open_br + 1..];
        if let Some(close_br) = after_br.find(']') {
            let label = &after_br[..close_br];
            let after_close = &after_br[close_br + 1..];
            if let Some(after_paren) = after_close.strip_prefix('(') {
                if let Some(close_paren) = after_paren.find(')') {
                    out.push_str(label);
                    rest = &after_paren[close_paren + 1..];
                    continue;
                }
            }
        }
        out.push('[');
        rest = after_br;
    }
    out.push_str(rest);
    out
}

/// Strips markdown list markers, citations, links, and emphasis (`toPlainStepText`).
pub fn to_plain_step_text(line: &str) -> String {
    let without_marker = strip_list_marker(line);
    let without_citations = strip_citations(without_marker);
    let without_links = strip_markdown_links(&without_citations);
    let without_emphasis = without_links
        .replace("**", "")
        .replace("__", "")
        .replace('`', "");
    let collapsed = without_emphasis
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    // Remove space before punctuation left behind by stripped citations.
    let mut cleaned = String::with_capacity(collapsed.len());
    let chars: Vec<char> = collapsed.chars().collect();
    for (idx, &ch) in chars.iter().enumerate() {
        if ch == ' '
            && chars
                .get(idx + 1)
                .is_some_and(|next| matches!(next, '.' | ',' | ';' | ':' | '!' | '?'))
        {
            continue;
        }
        cleaned.push(ch);
    }
    let trimmed = cleaned.trim();
    if trimmed.chars().count() > RESPONSE_AI_STEP_MAX_LENGTH {
        let cut: String = trimmed
            .chars()
            .take(RESPONSE_AI_STEP_MAX_LENGTH - 1)
            .collect();
        format!("{cut}…")
    } else {
        trimmed.to_string()
    }
}

fn match_next_steps_heading(line: &str) -> Option<String> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return None;
    }
    let stripped_hashes = trimmed.trim_start_matches('#').trim_start();
    let is_hash_heading = stripped_hashes.len() < trimmed.len();
    let lower = stripped_hashes.to_lowercase();
    let labels = ["suggested next steps", "next steps"];
    for label in labels {
        if is_hash_heading {
            if let Some(rest) = lower.strip_prefix(label) {
                let after = stripped_hashes[label.len()..].trim();
                if rest.is_empty()
                    || rest.starts_with(':')
                    || rest.starts_with('—')
                    || rest.starts_with('-')
                {
                    let body = after
                        .trim_start_matches([':', '—', '–', '-'])
                        .trim()
                        .to_string();
                    return Some(body);
                }
            }
        }
        if let Some(after_open) = stripped_hashes.strip_prefix("**") {
            let after_open_lower = after_open.to_lowercase();
            if after_open_lower.starts_with(label) {
                let tail = &after_open[label.len()..];
                let after_close = tail.trim_start_matches([':', '—', '–', '-', ' ']);
                if let Some(rest) = after_close.strip_prefix("**") {
                    let body = rest
                        .trim_start_matches([':', '—', '–', '-', ' '])
                        .trim()
                        .to_string();
                    return Some(body);
                }
            }
        }
    }
    None
}

fn is_other_report_section_heading(line: &str) -> bool {
    let trimmed = line.trim();
    if trimmed.starts_with("---") || trimmed.starts_with("###") || trimmed.starts_with("##") {
        return true;
    }
    if let Some(after) = trimmed.strip_prefix("**") {
        let lower = after.to_lowercase();
        for heading in [
            "summary",
            "impact",
            "most likely root cause",
            "root cause",
            "evidence checked",
            "evidence",
            "ruled out",
        ] {
            if lower.starts_with(heading) {
                return true;
            }
        }
    }
    false
}

/// Extracts the "Suggested next steps" section from an investigation/triage report.
pub fn extract_report_next_steps(report: &str) -> Option<String> {
    let normalised = report.replace("\r\n", "\n");
    let mut collecting = false;
    let mut in_fence = false;
    let mut collected: Vec<String> = Vec::new();
    for line in normalised.split('\n') {
        let trimmed = line.trim();
        if trimmed.starts_with("```") {
            in_fence = !in_fence;
            if collecting && in_fence {
                break;
            }
            continue;
        }
        if in_fence {
            continue;
        }
        if !collecting {
            if let Some(inline_body) = match_next_steps_heading(line) {
                collecting = true;
                if !inline_body.is_empty() {
                    collected.push(inline_body);
                }
            }
        } else if is_other_report_section_heading(line) {
            break;
        } else {
            collected.push(line.to_string());
        }
    }
    let joined = collected.join("\n").trim().to_string();
    (!joined.is_empty()).then_some(joined)
}

/// Extracts AI-suggested steps from a triage report (`readAiSuggestedSteps`).
pub fn read_ai_suggested_steps(report: Option<&str>) -> Vec<String> {
    let Some(report) = report.filter(|r| !r.trim().is_empty()) else {
        return Vec::new();
    };
    let Some(next_steps) = extract_report_next_steps(report) else {
        return Vec::new();
    };
    let lines: Vec<&str> = next_steps.split('\n').collect();
    let is_list = lines.iter().any(|l| is_list_marker_line(l));
    let mut items: Vec<String> = Vec::new();
    if is_list {
        for line in lines {
            if is_list_marker_line(line) {
                items.push(line.to_string());
            } else if !line.trim().is_empty() {
                if let Some(last) = items.last_mut() {
                    last.push(' ');
                    last.push_str(line.trim());
                }
            }
        }
    } else {
        items.push(next_steps);
    }

    let mut steps: Vec<String> = Vec::new();
    for item in items {
        let text = to_plain_step_text(&item);
        if is_security_case_triage_decision_line(&text) {
            continue;
        }
        if !text.is_empty() && !steps.iter().any(|s| s.eq_ignore_ascii_case(&text)) {
            steps.push(text);
        }
        if steps.len() >= RESPONSE_MAX_AI_STEPS {
            break;
        }
    }
    steps
}

// ============================================================================
// 6. Plan builder (`ResponsePlanBuilder.ts`)
// ============================================================================

/// Rule-authored steps across the case's detections, opening first (`getRuleResponseSteps`).
pub fn get_rule_response_steps(
    matches: Option<&SecurityCaseMatchesJson>,
) -> Vec<DetectionRuleResponseStepJson> {
    let Some(matches) = matches else {
        return Vec::new();
    };
    let opening = get_opening_matched_detection_json(matches);
    let mut ordered: Vec<&SecurityCaseMatchedDetectionJson> = Vec::new();
    if let Some(op) = opening {
        ordered.push(op);
    }
    for d in &matches.detections {
        if opening.is_none_or(|op| op.id != d.id) {
            ordered.push(d);
        }
    }
    let mut steps = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for detection in ordered {
        if let Some(rule) = &detection.rule {
            for step in &rule.response_steps {
                if seen.contains(&step.id) || steps.len() >= RESPONSE_MAX_RULE_STEPS {
                    continue;
                }
                seen.insert(step.id.clone());
                steps.push(step.clone());
            }
        }
    }
    steps
}

/// CrowdSec own-address ban step descriptor (`CrowdSecOwnAddressBanStep`).
#[derive(Debug, Clone)]
pub struct CrowdSecOwnAddressBanStep {
    /// Address or range.
    pub value: String,
    /// Connection UUID.
    pub connection_id: String,
}

/// CrowdSec own-address bans in the case (`getCrowdSecOwnAddressBans`).
pub fn get_crowdsec_own_address_bans(
    matches: Option<&SecurityCaseMatchesJson>,
) -> Vec<CrowdSecOwnAddressBanStep> {
    let Some(matches) = matches else {
        return Vec::new();
    };
    let opening = get_opening_matched_detection_json(matches);
    let mut ordered: Vec<&SecurityCaseMatchedDetectionJson> = Vec::new();
    if let Some(op) = opening {
        ordered.push(op);
    }
    for d in &matches.detections {
        if opening.is_none_or(|op| op.id != d.id) {
            ordered.push(d);
        }
    }
    let mut bans = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for detection in ordered {
        let value = detection.group_value.trim();
        if detection.source != "ConnectedProduct"
            || detection.rule_name != CROWDSEC_OWN_ADDRESS_RULE_NAME
            || value.is_empty()
            || !seen.insert(value.to_lowercase())
        {
            continue;
        }
        bans.push(CrowdSecOwnAddressBanStep {
            value: value.to_string(),
            connection_id: detection.security_event_connection_id.trim().to_string(),
        });
    }
    bans
}

/// Containable entities for the plan (`getContainEntities`).
pub fn get_contain_entities(
    opening: Option<&SecurityCaseMatchedDetectionJson>,
    entities: &[SecurityEntity],
) -> Vec<SecurityEntity> {
    let first = opening.and_then(get_detection_entity_json);
    let mut picked = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for entity in first.iter().chain(entities.iter()) {
        let value = entity.value.trim();
        let key = value.to_lowercase();
        let is_containable = matches!(
            entity.entity_type.as_str(),
            ENTITY_IP_ADDRESS | ENTITY_USER | ENTITY_HOST | ENTITY_DOMAIN | ENTITY_FILE_HASH
        );
        let candidate = SecurityEntity::new(&entity.entity_type, value);
        if value.is_empty()
            || seen.contains(&key)
            || !is_containable
            || !can_act_on_security_entity(&candidate)
            || (entity.entity_type == ENTITY_IP_ADDRESS
                && get_security_address_scope(value) == Some(SecurityAddressScope::Local))
        {
            continue;
        }
        seen.insert(key);
        picked.push(candidate);
        if picked.len() >= RESPONSE_MAX_CONTAIN_ENTITIES {
            break;
        }
    }
    picked
}

/// First playbook doing one of `actions`, preferring `preferred_id` (`findPlaybookDoing`).
pub fn find_playbook_doing<'a>(
    playbooks: &'a [ResponsePlaybook],
    actions: &[&str],
    preferred_id: Option<&str>,
) -> Option<&'a ResponsePlaybook> {
    let doing: Vec<&ResponsePlaybook> = playbooks
        .iter()
        .filter(|p| p.actions.iter().any(|a| actions.contains(&a.as_str())))
        .collect();
    if let Some(pref) = preferred_id {
        if let Some(found) = doing.iter().find(|p| p.id == pref) {
            return Some(*found);
        }
    }
    doing.first().copied()
}

/// Most frequently requested route across `events` (`getRequestedRoute`).
pub fn get_requested_route(events: &[serde_json::Value]) -> String {
    let mut order: Vec<String> = Vec::new();
    let mut counts: HashMap<String, usize> = HashMap::new();
    for event in events {
        let path = get_event_request_path(event);
        if !path.is_empty() {
            if !counts.contains_key(&path) {
                order.push(path.clone());
            }
            *counts.entry(path).or_insert(0) += 1;
        }
    }
    let mut best = String::new();
    let mut best_count = 0usize;
    for path in order {
        let count = counts.get(&path).copied().unwrap_or(0);
        if count > best_count {
            best = path;
            best_count = count;
        }
    }
    if best.chars().count() > ROUTE_MAX_LENGTH {
        let cut: String = best.chars().take(ROUTE_MAX_LENGTH - 1).collect();
        format!("{cut}…")
    } else {
        best
    }
}

fn holds_attack_id(case_ids: &[String], wanted_ids: &[&str]) -> bool {
    case_ids.iter().any(|case_id| {
        let id = case_id.trim().to_uppercase();
        wanted_ids
            .iter()
            .any(|wanted| id == *wanted || id.starts_with(&format!("{wanted}.")))
    })
}

fn first_actionable_user(entities: &[SecurityEntity]) -> String {
    entities
        .iter()
        .find(|e| e.entity_type == ENTITY_USER && can_act_on_security_entity(e))
        .map(|e| e.value.clone())
        .unwrap_or_default()
}

struct StepToAdd {
    key: String,
    phase: ResponsePhase,
    text: ResponseText,
    ai_text: Option<String>,
    rule_text: Option<String>,
    detail: Option<ResponseText>,
    is_detail_warning: bool,
    quotes: Vec<String>,
    is_outside_oneuptime: bool,
    copy_value: Option<String>,
    action: Option<ResponseAction>,
    unvouched_forwarding: Option<ResponseUnvouchedForwarding>,
    is_done_by_case: bool,
    is_only_done_by_case: bool,
}

impl StepToAdd {
    fn new(key: String, phase: ResponsePhase, text: ResponseText) -> Self {
        Self {
            key,
            phase,
            text,
            ai_text: None,
            rule_text: None,
            detail: None,
            is_detail_warning: false,
            quotes: Vec::new(),
            is_outside_oneuptime: false,
            copy_value: None,
            action: None,
            unvouched_forwarding: None,
            is_done_by_case: false,
            is_only_done_by_case: false,
        }
    }
}

/// Containment steps (excluding Mark Contained and Declare Incident; `getContainmentSteps`).
pub fn get_containment_steps(steps: &[ResponseStep]) -> Vec<&ResponseStep> {
    let mark_key = get_response_step_key(RESPONSE_STEP_KINDS.mark_contained, None);
    let incident_key = get_response_step_key(RESPONSE_STEP_KINDS.incident, None);
    steps
        .iter()
        .filter(|s| s.phase == ResponsePhase::Contain && s.key != mark_key && s.key != incident_key)
        .collect()
}

/// What a step is about (address, user, host, domain, hash; `getStepValue`).
pub fn get_step_value(step: &ResponseStep) -> String {
    step.text
        .values
        .get("value")
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .or_else(|| {
            step.copy_value
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
        .unwrap_or("")
        .to_string()
}

/// Summarizes playbook runs (newest first) into succeeded IDs and latest active/failed states
/// (`readPlaybookRuns`).
pub fn read_playbook_runs(
    runs: &[(String, String)],
) -> (Vec<String>, HashMap<String, ResponsePlaybookRunState>) {
    let mut ran: Vec<String> = Vec::new();
    let mut ran_set: HashSet<String> = HashSet::new();
    let mut latest: HashMap<String, String> = HashMap::new();
    for (playbook_id, status) in runs {
        if playbook_id.is_empty() {
            continue;
        }
        if status == "Succeeded" && ran_set.insert(playbook_id.clone()) {
            ran.push(playbook_id.clone());
        }
        latest
            .entry(playbook_id.clone())
            .or_insert_with(|| status.clone());
    }
    let mut states = HashMap::new();
    for (playbook_id, status) in latest {
        if ran_set.contains(&playbook_id) {
            continue;
        }
        match status.as_str() {
            "WaitingForApproval" => {
                states.insert(playbook_id, ResponsePlaybookRunState::Waiting);
            }
            "Queued" | "Running" => {
                states.insert(playbook_id, ResponsePlaybookRunState::Running);
            }
            "Failed" => {
                states.insert(playbook_id, ResponsePlaybookRunState::Failed);
            }
            _ => {}
        }
    }
    (ran, states)
}

/// Builds a case's Response Plan (`buildResponsePlan`).
pub fn build_response_plan(input: &ResponsePlanInput) -> ResponsePlan {
    let mut steps: Vec<ResponseStep> = Vec::new();
    let mut tasks_by_key: HashMap<String, &ResponseTask> = HashMap::new();
    let mut checks_by_key: HashMap<String, &ResponseStepCheck> = HashMap::new();

    for task in &input.tasks {
        let key = task.response_step_key.trim().to_string();
        if !key.is_empty() && (!tasks_by_key.contains_key(&key) || task.is_done) {
            tasks_by_key.insert(key, task);
        }
    }
    for check in &input.checks {
        let key = check.step_key.trim().to_string();
        if !key.is_empty() {
            checks_by_key.insert(key, check);
        }
    }

    let is_closed = input.stage == SecurityCaseStage::Closed;
    let opening = input
        .matches
        .as_ref()
        .and_then(get_opening_matched_detection_json);
    let ran: HashSet<&str> = input.ran_playbook_ids.iter().map(String::as_str).collect();
    let playbooks_by_id: HashMap<&str, &ResponsePlaybook> =
        input.playbooks.iter().map(|p| (p.id.as_str(), p)).collect();

    let playbook_run = |playbook_id: &str| -> (bool, bool, Option<ResponseText>, bool) {
        if ran.contains(playbook_id) {
            return (true, false, None, false);
        }
        match input.playbook_run_states.get(playbook_id) {
            Some(ResponsePlaybookRunState::Waiting) => (
                false,
                false,
                Some(ResponseText::plain(plan_words::STEP_RUN_WAITING)),
                false,
            ),
            Some(ResponsePlaybookRunState::Running) => (
                false,
                false,
                Some(ResponseText::plain(plan_words::STEP_RUN_RUNNING)),
                false,
            ),
            Some(ResponsePlaybookRunState::Failed) => (
                false,
                true,
                Some(ResponseText::plain(plan_words::STEP_RUN_FAILED)),
                true,
            ),
            None => (false, true, None, false),
        }
    };

    let rule_steps = get_rule_response_steps(input.matches.as_ref());
    let mut add = |step: StepToAdd| {
        if steps.iter().any(|existing| existing.key == step.key) {
            return;
        }
        let task = if step.is_only_done_by_case {
            None
        } else {
            tasks_by_key.get(&step.key).copied()
        };
        let check = checks_by_key.get(&step.key).copied().cloned();
        let is_done_by_case = step.is_done_by_case;
        let is_task_done = task.is_some_and(|t| t.is_done);
        let is_checked_by_oneuptime = check.as_ref().is_some_and(|c| c.state.is_done());
        let completion = if is_done_by_case || step.is_only_done_by_case {
            ResponseStepCompletion::ByCase
        } else {
            ResponseStepCompletion::ByTask
        };
        let action = if is_closed
            || is_done_by_case
            || check
                .as_ref()
                .is_some_and(|c| c.state == SecurityCaseStepCheckState::Verified)
        {
            None
        } else {
            step.action
        };
        steps.push(ResponseStep {
            key: step.key,
            phase: step.phase,
            text: step.text,
            ai_text: step.ai_text,
            rule_text: step.rule_text,
            detail: step.detail,
            is_detail_warning: step.is_detail_warning,
            quotes: step.quotes,
            is_outside_oneuptime: step.is_outside_oneuptime,
            copy_value: step.copy_value,
            unvouched_forwarding: step.unvouched_forwarding,
            action,
            completion,
            is_done: is_done_by_case || is_task_done || is_checked_by_oneuptime,
            task_id: task.map(|t| t.id.clone()),
            done_by_name: task
                .filter(|t| t.is_done)
                .and_then(|t| t.done_by_name.clone()),
            done_at: task.filter(|t| t.is_done).and_then(|t| t.done_at),
            check,
            is_checked_by_oneuptime,
        });
    };

    let add_rule_steps =
        |add: &mut dyn FnMut(StepToAdd), phase_name: &str, plan_phase: ResponsePhase| -> usize {
            let mut added = 0;
            for rs in &rule_steps {
                if rs.phase != phase_name {
                    continue;
                }
                let mut s = StepToAdd::new(
                    get_detection_rule_response_step_key(&rs.id),
                    plan_phase,
                    ResponseText::plain(""),
                );
                s.rule_text = Some(rs.text.clone());
                add(s);
                added += 1;
            }
            added
        };

    // ----- Confirm -----
    {
        let mut s = StepToAdd::new(
            get_response_step_key(RESPONSE_STEP_KINDS.take, None),
            ResponsePhase::Confirm,
            ResponseText::plain(plan_words::STEP_TAKE),
        );
        s.action = Some(ResponseAction {
            kind: ResponseActionKind::AssignToMe,
            title: plan_words::ACTION_ASSIGN_TO_ME.to_string(),
            playbook_id: None,
            detection_rule_id: None,
            entity: None,
            link: None,
        });
        s.is_done_by_case = input.is_assigned || is_closed;
        s.is_only_done_by_case = true;
        add(s);
    }

    add_rule_steps(&mut add, "Confirm", ResponsePhase::Confirm);

    if let Some(op) = opening {
        let outcomes = get_request_outcome_summary(&op.outcomes);
        let has_traces = op
            .events
            .iter()
            .any(|ev| !event_field(ev, "traceId").is_empty());

        if outcomes.kind == RequestOutcomeSummaryKind::SomeGotThrough {
            let detail = ResponseText {
                template: SentenceTemplate::from(plan_words::REQUESTS_GOT_THROUGH),
                values: BTreeMap::new(),
                numbers: BTreeMap::from([("through".to_string(), outcomes.through as f64)]),
                count: Some(outcomes.followed),
                lists: BTreeMap::new(),
            };
            let mut s = StepToAdd::new(
                get_response_step_key(RESPONSE_STEP_KINDS.requests, None),
                ResponsePhase::Confirm,
                ResponseText::plain(plan_words::STEP_REQUESTS_THROUGH),
            );
            s.detail = Some(detail);
            s.is_detail_warning = true;
            s.action = get_request_traces_link(op, true).map(|link| ResponseAction {
                kind: ResponseActionKind::OpenRoute,
                title: plan_words::ACTION_OPEN_TRACES.to_string(),
                playbook_id: None,
                detection_rule_id: None,
                entity: None,
                link: Some(link),
            });
            add(s);
        } else if outcomes.kind == RequestOutcomeSummaryKind::AllTurnedAway
            && !op.group_value.trim().is_empty()
        {
            let mut s = StepToAdd::new(
                get_response_step_key(RESPONSE_STEP_KINDS.requests, None),
                ResponsePhase::Confirm,
                ResponseText::with_values(
                    plan_words::STEP_REQUESTS_TURNED_AWAY,
                    [("value", op.group_value.trim().to_string())],
                ),
            );
            s.detail = Some(ResponseText {
                template: SentenceTemplate::from(plan_words::REQUESTS_ALL_TURNED_AWAY),
                values: BTreeMap::new(),
                numbers: BTreeMap::new(),
                count: Some(outcomes.followed),
                lists: BTreeMap::new(),
            });
            s.action = get_detection_events_link(op).map(|link| ResponseAction {
                kind: ResponseActionKind::OpenRoute,
                title: plan_words::ACTION_OPEN_EVENTS.to_string(),
                playbook_id: None,
                detection_rule_id: None,
                entity: None,
                link: Some(link),
            });
            add(s);
        } else if has_traces {
            let mut s = StepToAdd::new(
                get_response_step_key(RESPONSE_STEP_KINDS.requests, None),
                ResponsePhase::Confirm,
                ResponseText::plain(plan_words::STEP_REQUESTS_UNKNOWN),
            );
            s.action = get_request_traces_link(op, false).map(|link| ResponseAction {
                kind: ResponseActionKind::OpenRoute,
                title: plan_words::ACTION_OPEN_TRACES.to_string(),
                playbook_id: None,
                detection_rule_id: None,
                entity: None,
                link: Some(link),
            });
            add(s);
        }

        if op.source == "DetectionRule" {
            if let Some(rule) = &op.rule {
                let entity = get_detection_exception_entity(
                    &op.group_value,
                    &get_contain_entities(Some(op), &input.entities),
                );
                let text = match &entity {
                    Some(e) => ResponseText::with_values(
                        plan_words::STEP_FALSE_POSITIVE_VALUE,
                        [("value", e.value.clone())],
                    ),
                    None => ResponseText::plain(plan_words::STEP_FALSE_POSITIVE),
                };
                let mut s = StepToAdd::new(
                    get_response_step_key(RESPONSE_STEP_KINDS.false_positive, Some(&rule.id)),
                    ResponsePhase::Confirm,
                    text,
                );
                s.quotes = rule.false_positives.clone();
                s.action = Some(ResponseAction {
                    kind: ResponseActionKind::AddRuleException,
                    title: plan_words::ACTION_ADD_EXCEPTION.to_string(),
                    playbook_id: None,
                    detection_rule_id: Some(rule.id.clone()),
                    entity,
                    link: None,
                });
                add(s);
            }
        }
    }

    // ----- Contain -----
    add_rule_steps(&mut add, "Contain", ResponsePhase::Contain);

    let own_address_bans = get_crowdsec_own_address_bans(input.matches.as_ref());
    let own_addresses: HashSet<String> = own_address_bans
        .iter()
        .map(|b| canonical_address(&b.value).unwrap_or_else(|| b.value.clone()))
        .collect();
    for ban in &own_address_bans {
        let mut s = StepToAdd::new(
            get_response_step_key(RESPONSE_STEP_KINDS.lift_crowdsec_ban, Some(&ban.value)),
            ResponsePhase::Contain,
            ResponseText::with_values(
                plan_words::STEP_LIFT_CROWDSEC_BAN_BY_HAND,
                [("value", ban.value.clone())],
            ),
        );
        s.copy_value = Some(crowdsec_lift_command(&ban.value).unwrap_or_else(|| ban.value.clone()));
        s.is_outside_oneuptime = true;
        add(s);
    }

    let ai_playbook = input
        .ai
        .as_ref()
        .and_then(|ai| ai.suggested_playbook_id.as_deref())
        .and_then(|id| playbooks_by_id.get(id).copied());
    let mut used_playbook_ids: HashSet<String> = HashSet::new();

    let claimed_only = get_case_claimed_only_addresses(input.matches.as_ref());
    let contain_entities: Vec<SecurityEntity> = get_contain_entities(opening, &input.entities)
        .into_iter()
        .filter(|e| {
            if e.entity_type != ENTITY_IP_ADDRESS {
                return true;
            }
            match canonical_address(&e.value) {
                Some(addr) => !claimed_only.contains(&addr) && !own_addresses.contains(&addr),
                None => true,
            }
        })
        .collect();

    let attack_ids: Vec<String> = input
        .mitre_tactics
        .iter()
        .chain(input.mitre_techniques.iter())
        .cloned()
        .collect();
    let is_c2 = holds_attack_id(&attack_ids, C2_ATTACK_IDS);

    let mut unvouched_by_addr: HashMap<String, ResponseUnvouchedForwarding> = HashMap::new();
    if let Some(unvouched_list) = input
        .matches
        .as_ref()
        .and_then(|m| m.unvouched_addresses.as_ref())
    {
        for u in unvouched_list {
            if let Some(addr) = canonical_address(&u.address) {
                unvouched_by_addr
                    .entry(addr)
                    .or_insert(ResponseUnvouchedForwarding {
                        proxy: u.proxy.clone(),
                        reason: u.reason,
                    });
            }
        }
    }

    let ai_pref_id = input
        .ai
        .as_ref()
        .and_then(|ai| ai.suggested_playbook_id.as_deref());

    for entity in &contain_entities {
        match entity.entity_type.as_str() {
            ENTITY_IP_ADDRESS => {
                let is_public =
                    get_security_address_scope(&entity.value) == Some(SecurityAddressScope::Public);
                let unvouched = canonical_address(&entity.value)
                    .and_then(|c| unvouched_by_addr.get(&c).cloned());
                let mut s = StepToAdd::new(
                    get_response_step_key(
                        if is_public {
                            RESPONSE_STEP_KINDS.block_ip
                        } else {
                            RESPONSE_STEP_KINDS.find_ip
                        },
                        Some(&entity.value),
                    ),
                    ResponsePhase::Contain,
                    ResponseText::with_values(
                        if is_public {
                            plan_words::STEP_BLOCK_PUBLIC_IP
                        } else {
                            plan_words::STEP_ISOLATE_PRIVATE_IP
                        },
                        [("value", entity.value.clone())],
                    ),
                );
                s.is_outside_oneuptime = true;
                s.copy_value = Some(entity.value.clone());
                if is_public {
                    s.unvouched_forwarding = unvouched;
                }
                add(s);

                if is_public && is_c2 {
                    let mut c2 = StepToAdd::new(
                        get_response_step_key(
                            RESPONSE_STEP_KINDS.block_ip_everywhere,
                            Some(&entity.value),
                        ),
                        ResponsePhase::Contain,
                        ResponseText::with_values(
                            plan_words::STEP_BLOCK_C2_BY_HAND,
                            [("value", entity.value.clone())],
                        ),
                    );
                    c2.is_outside_oneuptime = true;
                    c2.copy_value = Some(entity.value.clone());
                    add(c2);
                }
            }
            ENTITY_USER | ENTITY_HOST => {
                let is_user = entity.entity_type == ENTITY_USER;
                let playbook = find_playbook_doing(
                    &input.playbooks,
                    if is_user {
                        USER_CONTAINMENT_ACTIONS
                    } else {
                        HOST_CONTAINMENT_ACTIONS
                    },
                    ai_pref_id,
                );
                let key = get_response_step_key(
                    if is_user {
                        RESPONSE_STEP_KINDS.user
                    } else {
                        RESPONSE_STEP_KINDS.host
                    },
                    Some(&entity.value),
                );
                if let Some(pb) = playbook {
                    used_playbook_ids.insert(pb.id.clone());
                    let (is_done, can_run, detail, is_warn) = playbook_run(&pb.id);
                    let mut s = StepToAdd::new(
                        key,
                        ResponsePhase::Contain,
                        ResponseText::with_values(
                            if is_user {
                                plan_words::STEP_CONTAIN_USER_PLAYBOOK
                            } else {
                                plan_words::STEP_CONTAIN_HOST_PLAYBOOK
                            },
                            [
                                ("value", entity.value.clone()),
                                ("playbook", pb.name.clone()),
                            ],
                        ),
                    );
                    s.detail = detail;
                    s.is_detail_warning = is_warn;
                    if can_run {
                        s.action = Some(ResponseAction {
                            kind: ResponseActionKind::RunPlaybook,
                            title: plan_words::ACTION_RUN_PLAYBOOK.to_string(),
                            playbook_id: Some(pb.id.clone()),
                            detection_rule_id: None,
                            entity: None,
                            link: None,
                        });
                    }
                    s.is_done_by_case = is_done;
                    add(s);
                } else {
                    let mut s = StepToAdd::new(
                        key,
                        ResponsePhase::Contain,
                        ResponseText::with_values(
                            if is_user {
                                plan_words::STEP_CONTAIN_USER
                            } else {
                                plan_words::STEP_CONTAIN_HOST
                            },
                            [("value", entity.value.clone())],
                        ),
                    );
                    s.is_outside_oneuptime = true;
                    s.copy_value = Some(entity.value.clone());
                    add(s);
                }
            }
            ENTITY_DOMAIN => {
                let mut s = StepToAdd::new(
                    get_response_step_key(RESPONSE_STEP_KINDS.block_domain, Some(&entity.value)),
                    ResponsePhase::Contain,
                    ResponseText::with_values(
                        plan_words::STEP_BLOCK_DOMAIN,
                        [("value", entity.value.clone())],
                    ),
                );
                s.is_outside_oneuptime = true;
                s.copy_value = Some(entity.value.clone());
                add(s);
            }
            ENTITY_FILE_HASH => {
                let mut s = StepToAdd::new(
                    get_response_step_key(RESPONSE_STEP_KINDS.quarantine_file, Some(&entity.value)),
                    ResponsePhase::Contain,
                    ResponseText::with_values(
                        plan_words::STEP_QUARANTINE_FILE,
                        [("value", entity.value.clone())],
                    ),
                );
                s.is_outside_oneuptime = true;
                s.copy_value = Some(entity.value.clone());
                add(s);
            }
            _ => {}
        }
    }

    let has_ip_entity = contain_entities
        .iter()
        .any(|e| e.entity_type == ENTITY_IP_ADDRESS);
    let hidden_address = if has_ip_entity {
        None
    } else {
        get_case_hidden_client_address(input.matches.as_ref())
    };
    if let Some(hidden) = &hidden_address {
        let mut s = StepToAdd::new(
            get_response_step_key(RESPONSE_STEP_KINDS.hidden_address, None),
            ResponsePhase::Contain,
            ResponseText::plain(plan_words::STEP_FIND_HIDDEN_ADDRESS),
        );
        s.detail = Some(if !hidden.rule_name.is_empty() {
            ResponseText::with_values(
                plan_words::ADDRESS_HIDDEN_FROM_CASE_BY_RULE,
                [("rule", hidden.rule_name.clone())],
            )
        } else {
            ResponseText::plain(plan_words::ADDRESS_HIDDEN_FROM_CASE)
        });
        s.is_detail_warning = true;
        s.is_outside_oneuptime = true;
        if let Some(sig) = &hidden.signal {
            s.action = Some(ResponseAction {
                kind: ResponseActionKind::OpenRoute,
                title: plan_words::ACTION_OPEN_SCRUB_RULES.to_string(),
                playbook_id: None,
                detection_rule_id: None,
                entity: None,
                link: Some(ResponseLink::OpenScrubRules {
                    signal: sig.as_str().to_string(),
                }),
            });
        }
        add(s);
    }

    let claimed_address = if hidden_address.is_some() || has_ip_entity {
        None
    } else {
        get_case_claimed_client_address(input.matches.as_ref())
    };
    if let Some(claimed) = claimed_address {
        let mut s = StepToAdd::new(
            get_response_step_key(RESPONSE_STEP_KINDS.claimed_address, None),
            ResponsePhase::Contain,
            ResponseText::plain(plan_words::STEP_FIND_HIDDEN_ADDRESS),
        );
        s.detail = Some(if !claimed.is_empty() {
            ResponseText::with_values(
                plan_words::CLAIMED_ADDRESS_NOT_VERIFIED,
                [("address", claimed)],
            )
        } else {
            ResponseText::plain(plan_words::CLAIMED_NOT_VERIFIED)
        });
        s.is_detail_warning = true;
        s.is_outside_oneuptime = true;
        add(s);
    }

    let has_user_entity = contain_entities
        .iter()
        .any(|e| e.entity_type == ENTITY_USER);
    let hidden_user = if has_user_entity {
        None
    } else {
        get_case_hidden_user(input.matches.as_ref())
    };
    if let Some(hidden) = hidden_user {
        let mut s = StepToAdd::new(
            get_response_step_key(RESPONSE_STEP_KINDS.hidden_user, None),
            ResponsePhase::Contain,
            ResponseText::plain(plan_words::STEP_FIND_HIDDEN_USER),
        );
        s.detail = Some(ResponseText::plain(plan_words::USER_HIDDEN_FROM_CASE));
        s.is_detail_warning = true;
        s.is_outside_oneuptime = true;
        if let Some(sig) = hidden.signal {
            s.action = Some(ResponseAction {
                kind: ResponseActionKind::OpenRoute,
                title: plan_words::ACTION_OPEN_SCRUB_RULES.to_string(),
                playbook_id: None,
                detection_rule_id: None,
                entity: None,
                link: Some(ResponseLink::OpenScrubRules { signal: sig }),
            });
        }
        add(s);
    }

    if let Some(pb) = ai_playbook {
        if !used_playbook_ids.contains(&pb.id) {
            let contains = pb.actions.iter().any(|a| {
                USER_CONTAINMENT_ACTIONS.contains(&a.as_str())
                    || HOST_CONTAINMENT_ACTIONS.contains(&a.as_str())
            });
            let (is_done, can_run, detail, is_warn) = playbook_run(&pb.id);
            let mut s = StepToAdd::new(
                get_response_step_key(RESPONSE_STEP_KINDS.playbook, Some(&pb.id)),
                if contains {
                    ResponsePhase::Contain
                } else {
                    ResponsePhase::Confirm
                },
                ResponseText::with_values(
                    plan_words::STEP_AI_PLAYBOOK,
                    [("playbook", pb.name.clone())],
                ),
            );
            s.detail = detail;
            s.is_detail_warning = is_warn;
            if can_run {
                s.action = Some(ResponseAction {
                    kind: ResponseActionKind::RunPlaybook,
                    title: plan_words::ACTION_RUN_PLAYBOOK.to_string(),
                    playbook_id: Some(pb.id.clone()),
                    detection_rule_id: None,
                    entity: None,
                    link: None,
                });
            }
            s.is_done_by_case = is_done;
            add(s);
        }
    }

    {
        let mut s = StepToAdd::new(
            get_response_step_key(RESPONSE_STEP_KINDS.incident, None),
            ResponsePhase::Contain,
            ResponseText::plain(plan_words::STEP_DECLARE_INCIDENT),
        );
        s.action = Some(ResponseAction {
            kind: ResponseActionKind::DeclareIncident,
            title: plan_words::ACTION_DECLARE_INCIDENT.to_string(),
            playbook_id: None,
            detection_rule_id: None,
            entity: None,
            link: None,
        });
        s.is_done_by_case = input.has_incident;
        s.is_only_done_by_case = true;
        add(s);
    }

    if input.has_contained_status {
        let mut s = StepToAdd::new(
            get_response_step_key(RESPONSE_STEP_KINDS.mark_contained, None),
            ResponsePhase::Contain,
            ResponseText::plain(plan_words::STEP_MARK_CONTAINED),
        );
        s.action = Some(ResponseAction {
            kind: ResponseActionKind::MarkContained,
            title: plan_words::ACTION_MARK_CONTAINED.to_string(),
            playbook_id: None,
            detection_rule_id: None,
            entity: None,
            link: None,
        });
        s.is_done_by_case = input.stage >= SecurityCaseStage::Contained;
        s.is_only_done_by_case = true;
        add(s);
    }

    // ----- Fix -----
    for ban in &own_address_bans {
        let mut s = StepToAdd::new(
            get_response_step_key(RESPONSE_STEP_KINDS.allowlist_in_crowdsec, Some(&ban.value)),
            ResponsePhase::Fix,
            ResponseText::with_values(
                plan_words::STEP_ALLOWLIST_IN_CROWDSEC,
                [("value", ban.value.clone())],
            ),
        );
        s.detail = Some(ResponseText::with_values(
            plan_words::STEP_ALLOWLIST_IN_CROWDSEC_DETAIL,
            [("command", crowdsec_allowlist_create_command())],
        ));
        s.is_outside_oneuptime = true;
        s.copy_value =
            Some(crowdsec_allowlist_add_command(&ban.value).unwrap_or_else(|| ban.value.clone()));
        add(s);
    }

    let mut has_fix_step = !own_address_bans.is_empty();
    let rule_fixes = add_rule_steps(&mut add, "Fix", ResponsePhase::Fix);
    if rule_fixes > 0 {
        has_fix_step = true;
    }
    let requested_route = opening
        .map(|op| get_requested_route(&op.events))
        .unwrap_or_default();

    if rule_fixes == 0
        && (holds_attack_id(&attack_ids, &["T1190"])
            || (holds_attack_id(&attack_ids, &["TA0001"]) && !requested_route.is_empty()))
    {
        let text = if !requested_route.is_empty() {
            ResponseText::with_values(
                plan_words::STEP_FIX_PUBLIC_APP_ROUTE,
                [("route", requested_route)],
            )
        } else {
            ResponseText::plain(plan_words::STEP_FIX_PUBLIC_APP)
        };
        add(StepToAdd::new(
            get_response_step_key(RESPONSE_STEP_KINDS.fix_public_app, None),
            ResponsePhase::Fix,
            text,
        ));
        has_fix_step = true;
    }

    let fix_rules: &[(&str, &[&str], &'static str)] = &[
        (
            "fix:impact",
            &["TA0040", "T1485", "T1486", "T1490", "T1496"],
            plan_words::STEP_FIX_IMPACT,
        ),
        (
            "fix:data",
            &["TA0010", "TA0009", "T1530", "T1537", "T1567", "T1048"],
            plan_words::STEP_FIX_DATA,
        ),
        ("fix:c2", C2_ATTACK_IDS, plan_words::STEP_FIX_C2),
        (
            "fix:execution",
            &[
                "TA0002", "T1059", "T1053", "T1569", "T1204", "T1609", "T1610",
            ],
            plan_words::STEP_FIX_EXECUTION,
        ),
        (
            RESPONSE_STEP_KINDS.fix_account_changes,
            &["T1098", "T1136", "T1556"],
            plan_words::STEP_FIX_ACCOUNT_CHANGES,
        ),
        (
            "fix:persistence",
            &["TA0003", "T1543", "T1547"],
            plan_words::STEP_FIX_PERSISTENCE,
        ),
        (
            "fix:privilege",
            &["TA0004", "T1548", "T1611"],
            plan_words::STEP_FIX_PRIVILEGE,
        ),
        (
            RESPONSE_STEP_KINDS.fix_brute_force,
            &["T1110", "T1621"],
            plan_words::STEP_FIX_BRUTE_FORCE,
        ),
        (
            RESPONSE_STEP_KINDS.fix_credentials,
            &["TA0006", "T1078", "T1003", "T1552", "T1528"],
            plan_words::STEP_FIX_CREDENTIALS,
        ),
        (
            "fix:defenses",
            &["TA0112", "TA0005", "T1562", "T1685", "T1070"],
            plan_words::STEP_FIX_DEFENSES,
        ),
        ("fix:lateral", &["TA0008"], plan_words::STEP_FIX_LATERAL),
        (
            "fix:discovery",
            &["TA0007", "TA0043", "T1046", "T1018"],
            plan_words::STEP_FIX_DISCOVERY,
        ),
    ];

    let mut tactic_fixes = 0;
    for &(key, ids, template) in fix_rules {
        if rule_fixes > 0 || tactic_fixes >= RESPONSE_MAX_FIX_STEPS {
            break;
        }
        if holds_attack_id(&attack_ids, ids) {
            let text = if key == RESPONSE_STEP_KINDS.fix_credentials {
                let user = first_actionable_user(&input.entities);
                if !user.is_empty() {
                    ResponseText::with_values(
                        plan_words::STEP_FIX_CREDENTIALS_VALUE,
                        [("value", user)],
                    )
                } else {
                    ResponseText::plain(template)
                }
            } else {
                ResponseText::plain(template)
            };
            add(StepToAdd::new(
                get_response_step_key(key, None),
                ResponsePhase::Fix,
                text,
            ));
            tactic_fixes += 1;
        }
    }

    if !has_fix_step && tactic_fixes == 0 {
        add(StepToAdd::new(
            get_response_step_key("fix:general", None),
            ResponsePhase::Fix,
            ResponseText::plain(plan_words::STEP_FIX_GENERAL),
        ));
    }

    for suggestion in read_ai_suggested_steps(input.ai.as_ref().and_then(|a| a.report.as_deref())) {
        let mut s = StepToAdd::new(
            get_response_step_key(
                RESPONSE_STEP_KINDS.ai,
                Some(&hash_text(&suggestion.to_lowercase())),
            ),
            ResponsePhase::Fix,
            ResponseText::plain(""),
        );
        s.ai_text = Some(suggestion);
        add(s);
    }

    // ----- Close -----
    {
        let mut s = StepToAdd::new(
            get_response_step_key(RESPONSE_STEP_KINDS.close, None),
            ResponsePhase::Close,
            ResponseText::plain(plan_words::STEP_CLOSE),
        );
        s.action = Some(ResponseAction {
            kind: ResponseActionKind::CloseCase,
            title: plan_words::ACTION_CLOSE_CASE.to_string(),
            playbook_id: None,
            detection_rule_id: None,
            entity: None,
            link: None,
        });
        s.is_done_by_case = is_closed;
        s.is_only_done_by_case = true;
        add(s);
    }

    let ordered: Vec<ResponseStep> = RESPONSE_PHASES
        .iter()
        .flat_map(|&phase| steps.iter().filter(move |s| s.phase == phase).cloned())
        .collect();

    let contain_steps = get_containment_steps(&ordered);
    let is_contained = input.stage >= SecurityCaseStage::Contained;
    let done = ordered.iter().filter(|s| s.is_done).count();
    let total = ordered.len();
    let checked = ordered.iter().filter(|s| s.is_checked_by_oneuptime).count();
    let is_ready_to_mark_contained = input.has_contained_status
        && !is_contained
        && !contain_steps.is_empty()
        && contain_steps.iter().all(|s| s.is_done);
    let is_containment_verified =
        !contain_steps.is_empty() && contain_steps.iter().all(|s| s.is_checked_by_oneuptime);
    let regressed_step_keys = ordered
        .iter()
        .filter(|s| {
            s.check
                .as_ref()
                .is_some_and(|c| c.state == SecurityCaseStepCheckState::Regressed)
        })
        .map(|s| s.key.clone())
        .collect();

    ResponsePlan {
        steps: ordered,
        done,
        total,
        checked,
        is_ready_to_mark_contained,
        is_containment_verified,
        regressed_step_keys,
    }
}
