//! What an automatic response policy matches, does and for how long, as it runs, and what it did
//! about an address (Node's `Types/SecurityAutomaticResponse/SecurityAutomaticResponsePolicy.ts`,
//! `SecurityAutomaticResponseMatch.ts` and `SecurityAutomaticResponseOutcome.ts`). Pure, so the
//! same rule screens a detection as it is recorded and decides once its facts are all read.
//!
//! A policy acts on the address a detection is about - the value its source grouped it on - and
//! only a public one. Then what the policy matches: its ATT&CK techniques (a technique matching
//! its sub-techniques) or its detection rules, either one; threat intel listing the address;
//! every request the detection matched so far turned away. A setup test's detection never.

use crate::security_data_hooks::network_address_block::is_single_address;
use crate::security_data_hooks::security_automatic_response_policy::{
    read_match, KIND_CUSTOM, MODE_ON, MODE_TRIAL_RUN,
};
use crate::security_data_hooks::security_block_rules::read_value;
use ou_security::log_parsers::client_address_trust::{
    get_security_address_scope, SecurityAddressScope,
};
use serde_json::Value;
use std::collections::BTreeMap;

const HOUR_IN_MS: i64 = 60 * 60 * 1000;
const DAY_IN_MS: i64 = 24 * HOUR_IN_MS;

/// The most automatic blocks a project's policies make in an hour unless it sets its own
/// (`SECURITY_AUTOMATIC_RESPONSE_MAX_BLOCKS_PER_HOUR`).
pub const MAX_BLOCKS_PER_HOUR: i64 = 50;
/// The least a project may set its own hourly limit to.
pub const MAX_BLOCKS_PER_HOUR_MIN: i64 = 1;
/// The most a project may set its own hourly limit to.
pub const MAX_BLOCKS_PER_HOUR_MAX: i64 = 500;
/// The window the hourly limit counts over (`SECURITY_AUTOMATIC_RESPONSE_LIMIT_WINDOW_IN_MS`).
pub const LIMIT_WINDOW_IN_MS: i64 = HOUR_IN_MS;
/// How far back a signed-in user's use of an address spares it
/// (`SECURITY_SIGNED_IN_ADDRESS_LOOKBACK_IN_MS`): 30 days.
pub const SIGNED_IN_ADDRESS_LOOKBACK_IN_MS: i64 = 30 * DAY_IN_MS;

/// `SecurityDetectionSource.ThreatIntel`.
pub const SOURCE_THREAT_INTEL: &str = "Threat Intel";
/// `SecurityDetectionSource.DetectionRule`, what a detection with no source is read as.
pub const SOURCE_DETECTION_RULE: &str = "Detection Rule";

/// A block's action (`SecurityBlockAction`), as a policy's block is one.
pub const ACTION_BLOCK: &str = "Block";
/// A challenge, which a policy may make instead of a block.
pub const ACTION_CHALLENGE: &str = "Challenge";

/// A block's length (`SecurityBlockDuration`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum BlockDuration {
    /// An hour.
    OneHour,
    /// A day.
    OneDay,
    /// A week.
    SevenDays,
    /// A month.
    ThirtyDays,
    /// Until someone lifts it.
    UntilLifted,
}

impl BlockDuration {
    /// As it is kept.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::OneHour => "OneHour",
            Self::OneDay => "OneDay",
            Self::SevenDays => "SevenDays",
            Self::ThirtyDays => "ThirtyDays",
            Self::UntilLifted => "UntilLifted",
        }
    }

    /// A length as it is kept, or `None` (`isSecurityBlockDuration`).
    pub fn from_name(name: &str) -> Option<Self> {
        [
            Self::OneHour,
            Self::OneDay,
            Self::SevenDays,
            Self::ThirtyDays,
            Self::UntilLifted,
        ]
        .into_iter()
        .find(|duration| duration.as_str() == name)
    }

    /// How long it lasts in milliseconds; `None` until someone lifts it
    /// (`SECURITY_BLOCK_DURATION_IN_MS`).
    pub const fn in_ms(self) -> Option<i64> {
        match self {
            Self::OneHour => Some(HOUR_IN_MS),
            Self::OneDay => Some(DAY_IN_MS),
            Self::SevenDays => Some(7 * DAY_IN_MS),
            Self::ThirtyDays => Some(30 * DAY_IN_MS),
            Self::UntilLifted => None,
        }
    }

    /// How long a block of a length lasts, a day for a length off the ladder (`durationInMs`).
    pub fn in_ms_or_a_day(duration: Option<&str>) -> i64 {
        duration
            .and_then(Self::from_name)
            .and_then(Self::in_ms)
            .unwrap_or(DAY_IN_MS)
    }
}

/// The lengths a policy's first block may be (`SECURITY_AUTOMATIC_RESPONSE_DURATIONS`).
pub const POLICY_DURATIONS: [BlockDuration; 3] = [
    BlockDuration::OneHour,
    BlockDuration::OneDay,
    BlockDuration::SevenDays,
];

/// What a policy did about one address (`SecurityAutomaticResponseOutcome`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// Challenged (in a trial run: would have been), for the ladder's length.
    Challenged,
    /// Blocked (in a trial run: would have been), for the ladder's length.
    Blocked,
    /// One of the project's own or protected addresses: never touched.
    SparedProtected,
    /// A signed-in user used it in the last 30 days.
    SparedSignedIn,
    /// OneUptime could not tell: left for a person.
    SparedCannotTell,
    /// Its requests came through a proxy the project trusts only because it is private.
    SparedUnvouchedProxy,
    /// The project's policies reached their hourly limit.
    StoppedAtLimit,
    /// The block could not be made, and why.
    Failed,
}

impl Outcome {
    /// As it is kept.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Challenged => "Challenged",
            Self::Blocked => "Blocked",
            Self::SparedProtected => "SparedProtected",
            Self::SparedSignedIn => "SparedSignedIn",
            Self::SparedCannotTell => "SparedCannotTell",
            Self::SparedUnvouchedProxy => "SparedUnvouchedProxy",
            Self::StoppedAtLimit => "StoppedAtLimit",
            Self::Failed => "Failed",
        }
    }
}

/// The outcomes that are a block made, or in a trial run one it would have made
/// (`SECURITY_AUTOMATIC_RESPONSE_ACTED_OUTCOMES`).
pub const ACTED_OUTCOMES: [&str; 2] = ["Challenged", "Blocked"];

/// The outcomes a guardrail decided (`SECURITY_AUTOMATIC_RESPONSE_SPARED_OUTCOMES`).
pub const SPARED_OUTCOMES: [&str; 5] = [
    "SparedProtected",
    "SparedSignedIn",
    "SparedCannotTell",
    "SparedUnvouchedProxy",
    "StoppedAtLimit",
];

/// Whether an outcome is a block made (`isSecurityAutomaticResponseActedOutcome`).
pub fn is_acted_outcome(outcome: Option<&str>) -> bool {
    outcome.is_some_and(|outcome| ACTED_OUTCOMES.contains(&outcome))
}

/// What a detection must be for a policy to act on it (`SecurityAutomaticResponseMatch`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PolicyMatch {
    /// ATT&CK techniques, a technique matching its sub-techniques.
    pub mitre_techniques: Vec<String>,
    /// Or detection rules.
    pub detection_rule_ids: Vec<String>,
    /// The project's threat intel lists the address.
    pub requires_threat_intel: bool,
    /// Every request of it so far was turned away.
    pub requires_every_request_turned_away: bool,
}

impl PolicyMatch {
    /// What a policy matches, read as stored: anything it cannot read matches nothing more
    /// (`readSecurityAutomaticResponseMatch`).
    pub fn read(value: Option<&Value>) -> Self {
        let read = read_match(value);
        let texts = |key: &str| -> Vec<String> {
            read[key]
                .as_array()
                .map(|items| {
                    items
                        .iter()
                        .filter_map(|item| item.as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default()
        };
        Self {
            mitre_techniques: texts("mitreTechniques"),
            detection_rule_ids: texts("detectionRuleIds"),
            requires_threat_intel: read["requiresThreatIntel"] == true,
            requires_every_request_turned_away: read["requiresEveryRequestTurnedAway"] == true,
        }
    }

    fn of(techniques: &[&str], requires_threat_intel: bool, turned_away: bool) -> Self {
        Self {
            mitre_techniques: techniques.iter().map(|id| (*id).to_string()).collect(),
            detection_rule_ids: Vec::new(),
            requires_threat_intel,
            requires_every_request_turned_away: turned_away,
        }
    }
}

/// A policy as the matcher and the guardrails read it
/// (`SecurityAutomaticResponsePolicyDefinition`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PolicyDefinition {
    /// Its kind: a ready policy's, or `Custom`.
    pub kind: String,
    /// Its name.
    pub name: String,
    /// `Block` or `Challenge`.
    pub block_action: &'static str,
    /// The first block's length: the repeat-offender ladder lengthens the next ones.
    pub duration: BlockDuration,
    /// What it matches.
    pub matches: PolicyMatch,
}

/// A ready policy's definition, by its kind (`getReadySecurityAutomaticResponsePolicy`): a
/// project switches them on as they are.
pub fn ready_policy(kind: &str) -> Option<PolicyDefinition> {
    let ready = |name: &str, action: &'static str, duration, matches| PolicyDefinition {
        kind: kind.to_string(),
        name: name.to_string(),
        block_action: action,
        duration,
        matches,
    };
    match kind {
        "Scanners" => Some(ready(
            "Scanners",
            ACTION_CHALLENGE,
            BlockDuration::OneHour,
            PolicyMatch::of(&["T1595", "T1190"], false, true),
        )),
        "PasswordGuessing" => Some(ready(
            "Password Guessing",
            ACTION_BLOCK,
            BlockDuration::OneHour,
            PolicyMatch::of(&["T1110"], false, false),
        )),
        "KnownBadAddresses" => Some(ready(
            "Known-Bad Addresses",
            ACTION_BLOCK,
            BlockDuration::OneDay,
            PolicyMatch::of(&[], true, false),
        )),
        _ => None,
    }
}

/// What a policy matches, does and for how long, as it runs: a ready policy's own - so a ready
/// policy improved here is improved for every project - and a project's own from its columns,
/// with what cannot be read as the blank policy's (`readSecurityAutomaticResponsePolicyDefinition`).
pub fn read_definition(
    kind: Option<&str>,
    name: Option<&str>,
    block_action: Option<&str>,
    duration: Option<&str>,
    match_conditions: Option<&Value>,
) -> PolicyDefinition {
    if let Some(ready) = kind.and_then(ready_policy) {
        return ready;
    }
    PolicyDefinition {
        kind: KIND_CUSTOM.to_string(),
        name: name.unwrap_or_default().trim().to_string(),
        block_action: if block_action == Some(ACTION_CHALLENGE) {
            ACTION_CHALLENGE
        } else {
            ACTION_BLOCK
        },
        duration: duration
            .and_then(BlockDuration::from_name)
            .filter(|duration| POLICY_DURATIONS.contains(duration))
            .unwrap_or(BlockDuration::OneHour),
        matches: PolicyMatch::read(match_conditions),
    }
}

/// Whether a policy acts: in its trial run, or on.
pub fn is_active_mode(mode: Option<&str>) -> bool {
    matches!(mode, Some(MODE_TRIAL_RUN | MODE_ON))
}

/// A number as a form or the API may send it: a number, or decimal digits as text
/// (`readWholeNumber`).
fn read_whole_number(value: Option<&Value>) -> Option<f64> {
    match value? {
        Value::Number(number) => number.as_f64(),
        Value::String(text) => {
            let text = text.trim();
            let digits = text.strip_prefix('-').unwrap_or(text);
            let (whole, fraction) = digits.split_once('.').unwrap_or((digits, "0"));
            let is_decimal = !whole.is_empty()
                && whole.bytes().all(|byte| byte.is_ascii_digit())
                && !fraction.is_empty()
                && fraction.bytes().all(|byte| byte.is_ascii_digit());
            is_decimal.then(|| text.parse::<f64>().ok()).flatten()
        }
        _ => None,
    }
}

/// The hourly limit a project's policies are held to, as stored: its own when it is one a
/// project may set - a whole number from 1 to 500 - else 50 (`readSecurityAutomaticResponseHourlyLimit`).
pub fn read_hourly_limit(value: Option<&Value>) -> i64 {
    match read_whole_number(value) {
        Some(limit)
            if limit.fract() == 0.0
                && (MAX_BLOCKS_PER_HOUR_MIN as f64..=MAX_BLOCKS_PER_HOUR_MAX as f64)
                    .contains(&limit) =>
        {
            limit as i64
        }
        _ => MAX_BLOCKS_PER_HOUR,
    }
}

/// Why a policy does not act on a detection (`SecurityAutomaticResponseMismatch`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mismatch {
    /// A setup test's detection.
    SetupTest,
    /// About no single address.
    NoAddress,
    /// About an address that is not public.
    NotPublic,
    /// The requests only claimed the address: nothing verified it was theirs.
    OnlyClaimed,
    /// Neither of the policy's techniques nor of its rules.
    NotItsDetection,
    /// Threat intel does not list the address.
    NotListed,
    /// A request got further than being turned away.
    RequestsGotThrough,
    /// OneUptime cannot tell every request was turned away.
    OutcomesUnknown,
}

/// A detection as a policy reads it (`SecurityAutomaticResponseDetectionFacts`).
#[derive(Debug, Clone, Default)]
pub struct DetectionFacts<'a> {
    /// `SecurityDetectionSource`.
    pub source: &'a str,
    /// The rule that made it.
    pub detection_rule_id: Option<&'a str>,
    /// Its ATT&CK techniques.
    pub mitre_techniques: &'a [String],
    /// The value its source grouped it on.
    pub group_value: Option<&'a str>,
    /// How many of the requests it matched took each outcome; `None`: none were read.
    pub outcomes: Option<&'a BTreeMap<String, u64>>,
    /// Whether threat intel lists the address; `None` while it is still to be read.
    pub is_threat_intel_listed: Option<bool>,
    /// The verified client addresses of the events it kept, as blocks are written.
    pub principal_addresses: Option<&'a [String]>,
    /// A setup test's detection.
    pub is_setup_test: bool,
}

/// The public address a detection is about, as blocks are written, or why it has none
/// (`getSecurityAutomaticResponseAddress`).
pub fn detection_address(group_value: Option<&str>) -> Result<String, Mismatch> {
    let read = read_value(group_value.unwrap_or_default().trim()).ok_or(Mismatch::NoAddress)?;
    if !read.block.as_ref().is_some_and(is_single_address) {
        return Err(Mismatch::NoAddress);
    }
    if get_security_address_scope(&read.value) != Some(SecurityAddressScope::Public) {
        return Err(Mismatch::NotPublic);
    }
    Ok(read.value)
}

/// Whether a detection carries one of a policy's techniques: T1110 matches T1110 and T1110.003
/// (`doesSecurityTechniqueMatch`).
pub fn does_technique_match(policy: &[String], detection: &[String]) -> bool {
    detection.iter().any(|technique| {
        let id = technique.trim().to_uppercase();
        policy.iter().any(|wanted| {
            let wanted = wanted.trim().to_uppercase();
            !wanted.is_empty() && (id == wanted || id.starts_with(&format!("{wanted}.")))
        })
    })
}

/// Whether every request a detection matched so far was turned away: `Some(true)` when each has
/// an outcome and every one is Rejected, `Some(false)` when one got further, `None` when
/// OneUptime cannot tell (`wasEveryRequestTurnedAway`).
pub fn was_every_request_turned_away(outcomes: Option<&BTreeMap<String, u64>>) -> Option<bool> {
    let outcomes = outcomes?;
    let (mut rejected, mut unknown) = (0u64, 0u64);
    for (outcome, requests) in outcomes {
        if *requests == 0 {
            continue;
        }
        match outcome.as_str() {
            "Rejected" => rejected += requests,
            "Reached App" | "Errored" | "Reached Database" => return Some(false),
            _ => unknown += requests,
        }
    }
    (unknown == 0 && rejected > 0).then_some(true)
}

/// Whether a policy acts on a detection, and on which address
/// (`matchSecurityAutomaticResponseDetection`).
pub fn match_detection(
    policy: &PolicyMatch,
    facts: &DetectionFacts<'_>,
) -> Result<String, Mismatch> {
    if facts.is_setup_test {
        return Err(Mismatch::SetupTest);
    }
    let address = detection_address(facts.group_value)?;
    if facts.source != SOURCE_THREAT_INTEL {
        if let Some(principals) = facts.principal_addresses.filter(|list| !list.is_empty()) {
            if !principals.contains(&address) {
                return Err(Mismatch::OnlyClaimed);
            }
        }
    }
    let names_detections =
        !policy.mitre_techniques.is_empty() || !policy.detection_rule_ids.is_empty();
    if names_detections {
        let is_its_detection =
            does_technique_match(&policy.mitre_techniques, facts.mitre_techniques)
                || facts
                    .detection_rule_id
                    .is_some_and(|rule| policy.detection_rule_ids.iter().any(|id| id == rule));
        if !is_its_detection {
            return Err(Mismatch::NotItsDetection);
        }
    }
    // A detection with nothing to say which it is matches only a policy that waits for threat
    // intel.
    if !names_detections && !policy.requires_threat_intel {
        return Err(Mismatch::NotItsDetection);
    }
    if policy.requires_threat_intel && facts.is_threat_intel_listed == Some(false) {
        return Err(Mismatch::NotListed);
    }
    if policy.requires_every_request_turned_away {
        match was_every_request_turned_away(facts.outcomes) {
            Some(false) => return Err(Mismatch::RequestsGotThrough),
            None => return Err(Mismatch::OutcomesUnknown),
            Some(true) => {}
        }
    }
    Ok(address)
}

/// Whether threat intel lists a detection's address without reading a feed: a threat intel
/// detection is about the indicator it matched; `None` when only the project's feeds can say
/// (`isListedByThreatIntelDetection`).
pub fn is_listed_by_threat_intel_detection(source: &str) -> Option<bool> {
    (source == SOURCE_THREAT_INTEL).then_some(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn facts<'a>(group: &'a str, techniques: &'a [String]) -> DetectionFacts<'a> {
        DetectionFacts {
            source: SOURCE_DETECTION_RULE,
            mitre_techniques: techniques,
            group_value: Some(group),
            ..DetectionFacts::default()
        }
    }

    #[test]
    fn a_policy_acts_only_on_a_public_address_its_detection_is_about() {
        let guessing = ready_policy("PasswordGuessing")
            .unwrap_or_else(|| read_definition(None, None, None, None, None));
        let techniques = vec!["T1110.003".to_string()];
        assert_eq!(
            match_detection(&guessing.matches, &facts("35.205.11.131", &techniques)),
            Ok("35.205.11.131".to_string())
        );
        assert_eq!(
            match_detection(&guessing.matches, &facts("10.0.0.5", &techniques)),
            Err(Mismatch::NotPublic)
        );
        assert_eq!(
            match_detection(&guessing.matches, &facts("35.205.11.0/24", &techniques)),
            Err(Mismatch::NoAddress)
        );
        assert_eq!(
            match_detection(&guessing.matches, &facts("jane@example.com", &techniques)),
            Err(Mismatch::NoAddress)
        );
        let other = vec!["T1059".to_string()];
        assert_eq!(
            match_detection(&guessing.matches, &facts("35.205.11.131", &other)),
            Err(Mismatch::NotItsDetection)
        );
        // An address the kept events never name as theirs was only claimed.
        let mut claimed = facts("35.205.11.131", &techniques);
        let principals = vec!["203.0.113.9".to_string()];
        claimed.principal_addresses = Some(&principals);
        assert_eq!(
            match_detection(&guessing.matches, &claimed),
            Err(Mismatch::OnlyClaimed)
        );
        let mut test = facts("35.205.11.131", &techniques);
        test.is_setup_test = true;
        assert_eq!(
            match_detection(&guessing.matches, &test),
            Err(Mismatch::SetupTest)
        );
    }

    #[test]
    fn scanners_act_only_while_every_request_was_turned_away() {
        let scanners = ready_policy("Scanners")
            .unwrap_or_else(|| read_definition(None, None, None, None, None));
        let techniques = vec!["T1595.002".to_string()];
        let mut seen = facts("35.205.11.131", &techniques);
        assert_eq!(
            match_detection(&scanners.matches, &seen),
            Err(Mismatch::OutcomesUnknown)
        );
        let rejected = BTreeMap::from([("Rejected".to_string(), 12)]);
        seen.outcomes = Some(&rejected);
        assert!(match_detection(&scanners.matches, &seen).is_ok());
        let through =
            BTreeMap::from([("Rejected".to_string(), 12), ("Reached App".to_string(), 1)]);
        seen.outcomes = Some(&through);
        assert_eq!(
            match_detection(&scanners.matches, &seen),
            Err(Mismatch::RequestsGotThrough)
        );
        let unknown = BTreeMap::from([("Rejected".to_string(), 3), (String::new(), 1)]);
        seen.outcomes = Some(&unknown);
        assert_eq!(
            match_detection(&scanners.matches, &seen),
            Err(Mismatch::OutcomesUnknown)
        );
    }

    #[test]
    fn known_bad_addresses_wait_for_threat_intel() {
        let known_bad = ready_policy("KnownBadAddresses")
            .unwrap_or_else(|| read_definition(None, None, None, None, None));
        let none: Vec<String> = Vec::new();
        let mut seen = facts("35.205.11.131", &none);
        // Still to be read: no policy is held back by it yet.
        assert!(match_detection(&known_bad.matches, &seen).is_ok());
        seen.is_threat_intel_listed = Some(false);
        assert_eq!(
            match_detection(&known_bad.matches, &seen),
            Err(Mismatch::NotListed)
        );
        seen.is_threat_intel_listed = Some(true);
        assert!(match_detection(&known_bad.matches, &seen).is_ok());
    }

    #[test]
    fn a_projects_own_policy_is_read_from_its_columns_and_a_ready_one_from_here() {
        let own = read_definition(
            Some("Custom"),
            Some("  Mine "),
            Some("Challenge"),
            Some("ThirtyDays"),
            Some(
                &json!({ "detectionRuleIds": ["rule-1", "rule-1"], "mitreTechniques": ["t1110", "bad"] }),
            ),
        );
        assert_eq!(own.name, "Mine");
        assert_eq!(own.block_action, ACTION_CHALLENGE);
        // A length a policy cannot run with is the blank policy's.
        assert_eq!(own.duration, BlockDuration::OneHour);
        assert_eq!(own.matches.mitre_techniques, ["T1110"]);
        assert_eq!(own.matches.detection_rule_ids, ["rule-1"]);
        let ready = read_definition(
            Some("KnownBadAddresses"),
            Some("Renamed"),
            Some("Challenge"),
            Some("OneHour"),
            None,
        );
        assert_eq!(ready.name, "Known-Bad Addresses");
        assert_eq!(ready.duration, BlockDuration::OneDay);
        assert_eq!(ready.block_action, ACTION_BLOCK);
    }

    #[test]
    fn the_hourly_limit_is_the_projects_own_from_1_to_500_else_50() {
        assert_eq!(read_hourly_limit(None), 50);
        assert_eq!(read_hourly_limit(Some(&json!(120))), 120);
        assert_eq!(read_hourly_limit(Some(&json!("7"))), 7);
        assert_eq!(read_hourly_limit(Some(&json!(0))), 50);
        assert_eq!(read_hourly_limit(Some(&json!(501))), 50);
        assert_eq!(read_hourly_limit(Some(&json!(2.5))), 50);
        assert_eq!(read_hourly_limit(Some(&json!("1e2"))), 50);
        assert_eq!(read_hourly_limit(Some(&json!("0x10"))), 50);
    }
}
