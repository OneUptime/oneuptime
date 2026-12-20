//! When CrowdSec bans one of the project's own addresses (`CrowdSecOwnAddressBans.ts` &
//! `CrowdSecOwnAddress.ts`, #11519):
//!
//! - As CrowdSec alerts arrive through [`super::pushed`], each active decision on an IP or range
//!   (excluding simulated decisions, OneUptime's own bans, test alerts, and expired decisions) is
//!   checked against everything the project protects except `LocalRange`.
//! - Findings that ban one of the project's own addresses are stamped BEFORE they are stored into
//!   ClickHouse (`mark_findings`).
//! - After the alerts are stored, each own-address ban opens (or joins) a High-severity case
//!   regardless of the connection's Open Cases From setting, and emails the project's security
//!   owners when a new case opens (`record_own_address_bans`).
//! - `POST /api/security-event-connection/:connectionId/crowdsec/lift-ban` ends every active
//!   non-OneUptime decision on that own address through the connection's Local API and records the
//!   action on the case's timeline (`lift_crowdsec_ban`).

use super::connection::Connection;
use super::SecurityConnections;
use crate::security_automatic_response::decide::worker_protected_addresses;
use crate::security_automatic_response::owners;
use crate::security_case_ingest::{
    record_detections, SecurityDetectionSignal, SOURCE_CONNECTED_PRODUCT,
};
use crate::security_data_hooks::network_address_block::{self, NetworkAddressBlock};
use crate::security_data_hooks::security_case_feed::{
    create_security_case_feed_item, SecurityCaseFeedItem, EVENT_RESPONSE_ACTION,
};
use crate::security_protected_addresses::{
    describe_protection, AddressProtection, ProtectedAddressSource,
};
use crate::security_signals::entities::{SecurityEntity, ENTITY_IP_ADDRESS};
use crate::security_signals::matched_events::{build_matched_event, MatchedEvents};
use crate::PlatformError;
use chrono::{DateTime, Utc};
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_model_hooks::DashboardUrl;
use ou_security::connector_normalizers::crowdsec::{
    CrowdSecAlertType, CROWDSEC_ALERT_TYPE_ATTRIBUTE, CROWDSEC_DECISION_BAN,
    CROWDSEC_DECISION_CAPTCHA,
};
use ou_security::normalized_event::NormalizedEvent;
use ou_security_connectors::catalog::BLOCK_INDICATORS_KEY;
use ou_security_connectors::crowdsec::{CrowdSecLapiClient, CrowdSecScope};
use ou_security_connectors::Provider;
use ou_wire::ExceptionCode;
use serde_json::{Map, Value};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use uuid::Uuid;

/// Rule name of an own-address ban detection (`CROWDSEC_OWN_ADDRESS_RULE_NAME`).
pub const CROWDSEC_OWN_ADDRESS_RULE_NAME: &str = "CrowdSec banned your own address";
/// Finding attribute holding the comma-joined own addresses (`CROWDSEC_OWN_ADDRESS_ATTRIBUTE`).
pub const CROWDSEC_OWN_ADDRESS_ATTRIBUTE: &str = "oneuptime.crowdsec.own_address";
/// Finding attribute holding the protection source (`CROWDSEC_OWN_ADDRESS_SOURCE_ATTRIBUTE`).
pub const CROWDSEC_OWN_ADDRESS_SOURCE_ATTRIBUTE: &str = "oneuptime.crowdsec.own_address.source";
/// Finding attribute holding the protection reason (`CROWDSEC_OWN_ADDRESS_REASON_ATTRIBUTE`).
pub const CROWDSEC_OWN_ADDRESS_REASON_ATTRIBUTE: &str = "oneuptime.crowdsec.own_address.reason";
/// Allowlist name recommended to prevent future bans (`CROWDSEC_OWN_ADDRESSES_ALLOWLIST`).
pub const CROWDSEC_OWN_ADDRESSES_ALLOWLIST: &str = "oneuptime-own-addresses";
/// Maximum decisions read from one alert (`DECISIONS_PER_ALERT`).
const DECISIONS_PER_ALERT: usize = 50;
/// `Orange500` timeline color for lifting a ban.
const ORANGE_500: &str = "#f97316";

/// One decision stored in a CrowdSec alert event's attributes (`CrowdSecEventDecision`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CrowdSecEventDecision {
    /// `ban`, `captcha`, etc.
    pub decision_type: String,
    /// `Ip`, `Range`, etc.
    pub scope: String,
    /// Raw decision value.
    pub value: String,
    /// `crowdsec`, `cscli`, `CAPI`, etc.
    pub origin: String,
    /// Scenario name.
    pub scenario: String,
    /// Remaining duration string (`4h`, `-1m`).
    pub duration: String,
}

/// One decision CrowdSec holds on one of the project's own addresses (`CrowdSecOwnAddressBan`).
#[derive(Debug, Clone)]
pub struct CrowdSecOwnAddressBan {
    /// Index into the batch's `fresh` slice.
    pub event_index: usize,
    /// The event's `eventUid`.
    pub event_uid: String,
    /// The event's timestamp.
    pub event_time: DateTime<Utc>,
    /// The event's message (captured after [`mark_findings`] stamps it).
    pub sample_message: String,
    /// The decision that banned this address.
    pub decision: CrowdSecEventDecision,
    /// Canonical address or range (`NetworkAddressBlock::text`).
    pub value: String,
    /// `Ip` or `Range`.
    pub scope: CrowdSecScope,
    /// What protects it, with record names withheld.
    pub protection: AddressProtection,
    /// English sentence explaining what protects it.
    pub reason: String,
}

/// CLI command to lift CrowdSec's decisions on `value` (`getCrowdSecLiftCommand`).
pub fn crowdsec_lift_command(value: &str) -> Option<String> {
    let block = network_address_block::parse(value)?;
    if network_address_block::is_single_address(&block) {
        Some(format!("sudo cscli decisions delete --ip {}", block.text))
    } else {
        Some(format!(
            "sudo cscli decisions delete --range {}",
            block.text
        ))
    }
}

/// CLI command to create the allowlist once (`getCrowdSecAllowlistCreateCommand`).
pub fn crowdsec_allowlist_create_command() -> String {
    format!(
        "sudo cscli allowlists create {CROWDSEC_OWN_ADDRESSES_ALLOWLIST} -d \"Your own addresses, from OneUptime\""
    )
}

/// CLI command to add `value` to the allowlist (`getCrowdSecAllowlistAddCommand`).
pub fn crowdsec_allowlist_add_command(value: &str) -> Option<String> {
    let block = network_address_block::parse(value)?;
    Some(format!(
        "sudo cscli allowlists add {CROWDSEC_OWN_ADDRESSES_ALLOWLIST} {} -d \"Your own address, from OneUptime\"",
        block.text
    ))
}

fn attribute(event: &NormalizedEvent, key: &str) -> String {
    event
        .attributes
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default()
        .to_owned()
}

/// Reads `crowdsec.decisions.N.*` attributes from a CrowdSec event (`readCrowdSecEventDecisions`).
pub fn read_crowdsec_event_decisions(event: &NormalizedEvent) -> Vec<CrowdSecEventDecision> {
    let mut decisions = Vec::new();
    for index in 0..DECISIONS_PER_ALERT {
        let prefix = format!("crowdsec.decisions.{index}");
        let value = attribute(event, &format!("{prefix}.value"));
        let decision_type = attribute(event, &format!("{prefix}.type"));
        if value.is_empty() && decision_type.is_empty() {
            break;
        }
        decisions.push(CrowdSecEventDecision {
            decision_type,
            scope: attribute(event, &format!("{prefix}.scope")),
            value,
            origin: attribute(event, &format!("{prefix}.origin")),
            scenario: attribute(event, &format!("{prefix}.scenario")),
            duration: attribute(event, &format!("{prefix}.duration")),
        });
    }
    decisions
}

/// Active IP/range decisions in `event` (`readCrowdSecDecisionsInForce`).
pub fn read_crowdsec_decisions_in_force(
    event: &NormalizedEvent,
) -> Vec<(CrowdSecEventDecision, NetworkAddressBlock, CrowdSecScope)> {
    let alert_type = attribute(event, CROWDSEC_ALERT_TYPE_ATTRIBUTE);
    if alert_type.is_empty()
        || alert_type == CrowdSecAlertType::OneUptime.as_str()
        || alert_type == CrowdSecAlertType::Test.as_str()
        || attribute(event, "crowdsec.simulated") == "true"
    {
        return Vec::new();
    }
    let mut held = Vec::new();
    for decision in read_crowdsec_event_decisions(event) {
        let scope = match decision.scope.to_lowercase().as_str() {
            "ip" => CrowdSecScope::Ip,
            "range" => CrowdSecScope::Range,
            _ => continue,
        };
        if decision.duration.starts_with('-') {
            continue;
        }
        if let Some(block) = network_address_block::parse(&decision.value) {
            held.push((decision, block, scope));
        }
    }
    held
}

/// Verb describing what CrowdSec did (`getCrowdSecDecisionVerb`).
pub fn crowdsec_decision_verb(decision_type: &str) -> &'static str {
    match decision_type.to_lowercase().as_str() {
        t if t == CROWDSEC_DECISION_BAN => "banned",
        t if t == CROWDSEC_DECISION_CAPTCHA => "challenged",
        _ => "acted on",
    }
}

/// Case title for an own-address ban (`getCrowdSecOwnAddressTitle`).
pub fn crowdsec_own_address_title(decision_type: &str, value: &str) -> String {
    format!(
        "CrowdSec {} your own address {value}",
        crowdsec_decision_verb(decision_type)
    )
}

fn describe_decision(decision: &CrowdSecEventDecision) -> String {
    let mut parts = Vec::new();
    if !decision.scenario.is_empty() {
        parts.push(decision.scenario.clone());
    }
    if !decision.duration.is_empty() {
        parts.push(format!("for {}", decision.duration));
    }
    parts.join(", ")
}

/// Case and email Markdown body (`getCrowdSecOwnAddressMarkdown`).
pub fn crowdsec_own_address_markdown(
    ban: &CrowdSecOwnAddressBan,
    connection_name: &str,
    can_lift: bool,
) -> MarkdownText {
    let verb = crowdsec_decision_verb(ban.decision.type_str());
    let done = describe_decision(&ban.decision);
    let done_code = (!done.is_empty()).then(|| FeedMarkdown::code(&done));
    let mut lead = FeedMarkdown::builder()
        .lit("CrowdSec **")
        .text(verb)
        .lit(" ")
        .text(&ban.value)
        .lit("**, one of your own addresses, and sent its alert through the connection **")
        .text(connection_name)
        .lit("**");
    if let Some(code) = &done_code {
        lead = lead.lit(" (").markdown(code).lit(")");
    }
    let lead = lead.lit(".").build();

    let mut parts: Vec<MarkdownText> = vec![
        lead,
        FeedMarkdown::builder().text(&ban.reason).build(),
        FeedMarkdown::as_markdown(
            "OneUptime never blocks this address, but CrowdSec makes its own decisions: every bouncer that reads its Local API turns it away until the decision ends.",
        ),
        FeedMarkdown::as_markdown(if can_lift {
            "**Lift the ban now** with Lift CrowdSec's Ban on this case's Response Plan, or on the CrowdSec host:"
        } else {
            "**Lift the ban now** on the CrowdSec host:"
        }),
    ];

    if let Some(lift) = crowdsec_lift_command(&ban.value) {
        parts.push(FeedMarkdown::code(&lift));
    }

    parts.push(FeedMarkdown::as_markdown(
        "**Keep CrowdSec from banning it again**: allowlist it on the CrowdSec host (CrowdSec 1.6.8 and later), which also lifts its decisions on it at once. Make the allowlist once, then add the address:",
    ));

    if let Some(add) = crowdsec_allowlist_add_command(&ban.value) {
        let create = FeedMarkdown::code(&crowdsec_allowlist_create_command());
        let add_code = FeedMarkdown::code(&add);
        parts.push(FeedMarkdown::join(
            &[
                MarkdownArg::Markdown(&create),
                MarkdownArg::Markdown(&add_code),
            ],
            "\n\n",
        ));
    }

    if ban.protection.source == ProtectedAddressSource::TrustedProxy {
        parts.push(FeedMarkdown::as_markdown(
            "A proxy's address is banned when CrowdSec reads its requests as the proxy's own: have the web server behind it log each request's client address (its X-Forwarded-For), so CrowdSec judges the client.",
        ));
    }

    let args: Vec<MarkdownArg<'_>> = parts.iter().map(MarkdownArg::Markdown).collect();
    FeedMarkdown::join(&args, "\n\n")
}

impl CrowdSecEventDecision {
    fn type_str(&self) -> &str {
        &self.decision_type
    }
}

/// Finds active CrowdSec decisions in `events` that touch any of the project's own addresses
/// (`CrowdSecOwnAddressBans.find`). Never fails: logs and returns empty when protections cannot
/// be read.
pub async fn find_own_address_bans(
    runs: &SecurityConnections,
    project_id: Uuid,
    events: &[NormalizedEvent],
) -> Vec<CrowdSecOwnAddressBan> {
    let mut held: Vec<(
        usize,
        CrowdSecEventDecision,
        NetworkAddressBlock,
        CrowdSecScope,
    )> = Vec::new();
    for (event_index, event) in events.iter().enumerate() {
        for (decision, block, scope) in read_crowdsec_decisions_in_force(event) {
            held.push((event_index, decision, block, scope));
        }
    }
    if held.is_empty() {
        return Vec::new();
    }
    let protected = worker_protected_addresses(&runs.deps);
    let check = protected.feed_protection(project_id).await;
    if !check.is_readable {
        tracing::warn!(
            %project_id,
            "CrowdSecOwnAddressBans: what the project protects could not be read, so CrowdSec's decisions were not checked against it."
        );
        return Vec::new();
    }

    let mut bans = Vec::new();
    for (event_index, decision, block, scope) in held {
        let Some(found) =
            check.protection_of_block_excluding(&block, &[ProtectedAddressSource::LocalRange])
        else {
            continue;
        };
        let protection = found.without_record_names();
        let reason = describe_protection(&block.text, &protection);
        let event = &events[event_index];
        bans.push(CrowdSecOwnAddressBan {
            event_index,
            event_uid: event.event_uid.clone(),
            event_time: event.time,
            sample_message: event.message.clone(),
            decision,
            value: block.text,
            scope,
            protection,
            reason,
        });
    }
    bans
}

/// Stamps own-address ban attributes and message prefix on each affected finding BEFORE it is
/// stored in ClickHouse (`CrowdSecOwnAddressBans.markFindings`). Also refreshes `sample_message`
/// on each ban to the stamped message.
pub fn mark_findings(events: &mut [NormalizedEvent], bans: &mut [CrowdSecOwnAddressBan]) {
    let mut by_event: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for (ban_index, ban) in bans.iter().enumerate() {
        by_event.entry(ban.event_index).or_default().push(ban_index);
    }
    for (event_index, ban_indices) in by_event {
        let Some(event) = events.get_mut(event_index) else {
            continue;
        };
        let Some(&first_index) = ban_indices.first() else {
            continue;
        };
        let mut values: Vec<String> = Vec::new();
        for &idx in &ban_indices {
            let value = &bans[idx].value;
            if !values.contains(value) {
                values.push(value.clone());
            }
        }
        let first_source = bans[first_index].protection.source.as_str().to_owned();
        let first_reason = bans[first_index].reason.clone();
        let title = crowdsec_own_address_title(
            &bans[first_index].decision.decision_type,
            &bans[first_index].value,
        );
        event.attributes.insert(
            CROWDSEC_OWN_ADDRESS_ATTRIBUTE.to_owned(),
            Value::String(values.join(",")),
        );
        event.attributes.insert(
            CROWDSEC_OWN_ADDRESS_SOURCE_ATTRIBUTE.to_owned(),
            Value::String(first_source),
        );
        event.attributes.insert(
            CROWDSEC_OWN_ADDRESS_REASON_ATTRIBUTE.to_owned(),
            Value::String(first_reason.clone()),
        );
        let suffix = if event.message.is_empty() {
            String::new()
        } else {
            format!(" ({})", event.message)
        };
        event.message = format!("{title}. {first_reason}{suffix}").trim().to_owned();
        for &idx in &ban_indices {
            bans[idx].sample_message = event.message.clone();
        }
    }
}

/// Builds the detection signal for one own-address ban (`CrowdSecOwnAddressBans.toSignal`).
pub fn to_signal(
    project_id: Uuid,
    connection: &Connection,
    ban: &CrowdSecOwnAddressBan,
    can_lift: bool,
    stored_row: Option<&Map<String, Value>>,
) -> SecurityDetectionSignal {
    let connection_name = if connection.name.is_empty() {
        "CrowdSec"
    } else {
        connection.name.as_str()
    };
    let entities = network_address_block::parse(&ban.value)
        .filter(network_address_block::is_single_address)
        .map(|_| vec![SecurityEntity::new(ENTITY_IP_ADDRESS, &ban.value)])
        .unwrap_or_default();
    let matched_events = stored_row
        .and_then(build_matched_event)
        .map(|kept| MatchedEvents {
            events: vec![kept],
            outcomes: BTreeMap::new(),
        });
    SecurityDetectionSignal {
        project_id,
        source: SOURCE_CONNECTED_PRODUCT.to_owned(),
        fingerprint: format!(
            "connection:{}:{}:own-address:{}",
            connection.id, ban.event_uid, ban.value
        ),
        title: crowdsec_own_address_title(&ban.decision.decision_type, &ban.value),
        description: Some(
            crowdsec_own_address_markdown(ban, connection_name, can_lift).into_string(),
        ),
        severity: "High".to_owned(),
        event_count: 1,
        group_value: Some(ban.value.clone()),
        entities,
        mitre_tactics: Vec::new(),
        mitre_techniques: Vec::new(),
        rule_name: Some(CROWDSEC_OWN_ADDRESS_RULE_NAME.to_owned()),
        security_event_connection_id: Some(connection.id),
        sample_message: (!ban.sample_message.is_empty()).then(|| ban.sample_message.clone()),
        event_uid: Some(ban.event_uid.clone()),
        matched_events,
        seen_at: ban.event_time,
        ..SecurityDetectionSignal::default()
    }
}

/// Opens (or joins) a High-severity case for each own-address ban and emails security owners when
/// a new case opens (`CrowdSecOwnAddressBans.record`). Returns how many cases opened. Never fails.
pub async fn record_own_address_bans(
    runs: &SecurityConnections,
    project_id: Uuid,
    connection: &Connection,
    bans: &[CrowdSecOwnAddressBan],
    rows: &[Value],
) -> u64 {
    if bans.is_empty() {
        return 0;
    }
    let can_lift = connection.config_is_on(BLOCK_INDICATORS_KEY);
    let mut rows_by_uid: HashMap<&str, &Map<String, Value>> = HashMap::new();
    for row in rows {
        if let Some(obj) = row.as_object() {
            if let Some(uid) = obj.get("eventUid").and_then(Value::as_str) {
                rows_by_uid.entry(uid).or_insert(obj);
            }
        }
    }

    let mut opened = 0u64;
    for ban in bans {
        let signal = to_signal(
            project_id,
            connection,
            ban,
            can_lift,
            rows_by_uid.get(ban.event_uid.as_str()).copied(),
        );
        let fingerprint = signal.fingerprint.clone();
        let result = record_detections(&runs.deps, vec![signal]).await;
        if result.cases_opened > 0 {
            opened += result.cases_opened;
            tell_owners(runs, project_id, connection, ban, &fingerprint, can_lift).await;
        }
    }
    opened
}

async fn tell_owners(
    runs: &SecurityConnections,
    project_id: Uuid,
    connection: &Connection,
    ban: &CrowdSecOwnAddressBan,
    fingerprint: &str,
    can_lift: bool,
) {
    let case_id: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT "securityCaseId" FROM "SecurityDetection"
           WHERE "projectId" = $1 AND "fingerprint" = $2 AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC LIMIT 1"#,
    )
    .bind(project_id)
    .bind(fingerprint)
    .fetch_optional(&runs.deps.pool)
    .await
    .ok()
    .flatten();

    let connection_name = if connection.name.is_empty() {
        "CrowdSec"
    } else {
        connection.name.as_str()
    };
    let body = crowdsec_own_address_markdown(ban, connection_name, can_lift);
    let message = match case_id {
        Some(case_id) => {
            let url = DashboardUrl::from_env(&runs.deps.env)
                .add_route(&format!("/{project_id}/security-events/cases/{case_id}"));
            let link = FeedMarkdown::link(MarkdownArg::Text("Open the case"), &url);
            FeedMarkdown::join(
                &[MarkdownArg::Markdown(&link), MarkdownArg::Markdown(&body)],
                "\n\n",
            )
            .into_string()
        }
        None => body.into_string(),
    };
    let subject = crowdsec_own_address_title(&ban.decision.decision_type, &ban.value);
    owners::tell(&runs.deps, project_id, &subject, &message).await;
}

fn bad_data(message: impl Into<String>) -> PlatformError {
    PlatformError::Thrown {
        code: ExceptionCode::BadDataException,
        message: message.into(),
    }
}

/// Lifts CrowdSec's ban of one of the project's own addresses through the connection's Local API
/// (`CrowdSecOwnAddressBans.lift`). Returns how many decisions were ended.
///
/// # Errors
///
/// Returns `BadDataException` when the value is invalid, the connection is missing/wrong provider/
/// blocking is off/no LAPI is configured, protections cannot be read, or the address is not one
/// of the project's own; returns `ApiException` when LAPI refuses or cannot be reached.
pub async fn lift_crowdsec_ban(
    runs: &SecurityConnections,
    project_id: Uuid,
    connection_id: Uuid,
    value: &str,
    security_case_id: Option<Uuid>,
    user_id: Option<Uuid>,
) -> Result<usize, PlatformError> {
    let Some(block) = network_address_block::parse(value) else {
        return Err(bad_data(
            "Name the address or range whose CrowdSec ban to lift, such as 203.0.113.10.",
        ));
    };
    let by_hand = crowdsec_lift_command(&block.text).unwrap_or_default();
    let connection = Connection::read(&runs.deps.service, connection_id)
        .await
        .map_err(PlatformError::Internal)?
        .filter(|conn| conn.project_id == project_id && conn.provider == Some(Provider::CrowdSec))
        .ok_or_else(|| {
            bad_data("This project has no CrowdSec connection of that ID. Lift the ban from the case of the connection that sent its alert.")
        })?;

    if !connection.config_is_on(BLOCK_INDICATORS_KEY) {
        return Err(bad_data(format!(
            "OneUptime changes CrowdSec through a connection only while its Block addresses with CrowdSec is on. Turn it on, or run {by_hand} on the CrowdSec host."
        )));
    }

    let settings = connection.settings().map_err(bad_data)?;
    let client = CrowdSecLapiClient::from_settings(&settings, Arc::clone(&runs.transport))
        .map_err(|error| bad_data(error.message()))?
        .ok_or_else(|| {
            bad_data(format!(
                "This CrowdSec connection has no Local API to lift the ban through. Run {by_hand} on the CrowdSec host."
            ))
        })?;

    let protected = worker_protected_addresses(&runs.deps);
    let check = protected.feed_protection(project_id).await;
    if !check.is_readable {
        return Err(bad_data(
            "OneUptime could not check that this address is one of your own, so it did not lift the ban. Try again in a minute.",
        ));
    }
    if check
        .protection_of_block_excluding(&block, &[ProtectedAddressSource::LocalRange])
        .is_none()
    {
        return Err(bad_data(format!(
            "OneUptime lifts CrowdSec's bans of your own addresses only, and {} is not one of them. Run {by_hand} on the CrowdSec host.",
            block.text
        )));
    }

    let scope = if network_address_block::is_single_address(&block) {
        CrowdSecScope::Ip
    } else {
        CrowdSecScope::Range
    };
    let found = client
        .find_decisions_on(scope, &block.text)
        .await
        .map_err(|error| PlatformError::Thrown {
            code: ExceptionCode::ApiException,
            message: error.message().to_owned(),
        })?;

    for decision in &found {
        client
            .delete_decision(&decision.id)
            .await
            .map_err(|error| PlatformError::Thrown {
                code: ExceptionCode::ApiException,
                message: error.message().to_owned(),
            })?;
    }

    if let Some(case_id) = security_case_id {
        say_lifted(
            runs,
            project_id,
            case_id,
            &connection,
            &block.text,
            found.len(),
            user_id,
        )
        .await;
    }

    Ok(found.len())
}

async fn say_lifted(
    runs: &SecurityConnections,
    project_id: Uuid,
    security_case_id: Uuid,
    connection: &Connection,
    value: &str,
    ended: usize,
    user_id: Option<Uuid>,
) {
    let exists: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id" FROM "SecurityCase"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL LIMIT 1"#,
    )
    .bind(security_case_id)
    .bind(project_id)
    .fetch_optional(&runs.deps.pool)
    .await
    .ok()
    .flatten();
    if exists.is_none() {
        return;
    }

    let connection_name = if connection.name.is_empty() {
        "CrowdSec"
    } else {
        connection.name.as_str()
    };
    let value_code = FeedMarkdown::code(value);
    let ended_str = ended.to_string();
    let noun = if ended == 1 { "decision" } else { "decisions" };
    let markdown = if ended > 0 {
        FeedMarkdown::builder()
            .lit("Lifted CrowdSec's ban of ")
            .markdown(&value_code)
            .lit(" through the connection **")
            .text(connection_name)
            .lit("**: ")
            .text(&ended_str)
            .lit(" ")
            .text(noun)
            .lit(" ended.")
            .build()
    } else {
        FeedMarkdown::builder()
            .lit("CrowdSec held no decision on ")
            .markdown(&value_code)
            .lit(" any more, through the connection **")
            .text(connection_name)
            .lit("**: nothing to lift.")
            .build()
    }
    .into_string();

    let project_str = project_id.to_string();
    let case_str = security_case_id.to_string();
    let user_str = user_id.map(|id| id.to_string());
    create_security_case_feed_item(
        &runs.deps.service,
        &SecurityCaseFeedItem {
            project_id: &project_str,
            security_case_id: &case_str,
            feed_info_in_markdown: &markdown,
            event_type: EVENT_RESPONSE_ACTION,
            more_information_in_markdown: None,
            display_color: Some(ORANGE_500),
            user_id: user_str.as_deref(),
            posted_at: None,
        },
    )
    .await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_security::normalized_event::NormalizedEvent;
    use serde_json::json;

    #[test]
    fn commands_format_single_ip_and_cidr_ranges() {
        assert_eq!(
            crowdsec_lift_command("203.0.113.10").as_deref(),
            Some("sudo cscli decisions delete --ip 203.0.113.10")
        );
        assert_eq!(
            crowdsec_lift_command("198.51.100.7/24").as_deref(),
            Some("sudo cscli decisions delete --range 198.51.100.0/24")
        );
        assert_eq!(
            crowdsec_allowlist_add_command("203.0.113.10").as_deref(),
            Some("sudo cscli allowlists add oneuptime-own-addresses 203.0.113.10 -d \"Your own address, from OneUptime\"")
        );
    }

    #[test]
    fn skips_simulated_test_oneuptime_and_expired_decisions() {
        let mut event = NormalizedEvent {
            event_uid: "e-1".to_owned(),
            ..NormalizedEvent::default()
        };
        event
            .attributes
            .insert(CROWDSEC_ALERT_TYPE_ATTRIBUTE.to_owned(), json!("detection"));
        event
            .attributes
            .insert("crowdsec.decisions.0.type".to_owned(), json!("ban"));
        event
            .attributes
            .insert("crowdsec.decisions.0.scope".to_owned(), json!("Ip"));
        event.attributes.insert(
            "crowdsec.decisions.0.value".to_owned(),
            json!("203.0.113.10"),
        );
        event
            .attributes
            .insert("crowdsec.decisions.0.duration".to_owned(), json!("4h"));
        event
            .attributes
            .insert("crowdsec.decisions.1.type".to_owned(), json!("ban"));
        event
            .attributes
            .insert("crowdsec.decisions.1.scope".to_owned(), json!("Ip"));
        event.attributes.insert(
            "crowdsec.decisions.1.value".to_owned(),
            json!("203.0.113.11"),
        );
        event
            .attributes
            .insert("crowdsec.decisions.1.duration".to_owned(), json!("-1m"));

        let active = read_crowdsec_decisions_in_force(&event);
        assert_eq!(active.len(), 1);
        assert_eq!(active[0].1.text, "203.0.113.10");

        event
            .attributes
            .insert("crowdsec.simulated".to_owned(), json!("true"));
        assert!(read_crowdsec_decisions_in_force(&event).is_empty());

        event.attributes.remove("crowdsec.simulated");
        event
            .attributes
            .insert(CROWDSEC_ALERT_TYPE_ATTRIBUTE.to_owned(), json!("oneuptime"));
        assert!(read_crowdsec_decisions_in_force(&event).is_empty());
    }
}
