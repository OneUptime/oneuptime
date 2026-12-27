//! Blocking an address, and lifting the block, as a playbook step
//! (Node's `Server/Utils/SecurityPlaybook/SecurityPlaybookAddressBlocks.ts`, #10342).
//!
//! - `Block Address` writes each proposed target through `SecurityBlock`'s real hooks
//!   (checking covering blocks, protected/own addresses, setting expiry and timeline lines),
//!   reconciles the project's blocklist immediately, reads where each block holds, and fails
//!   toward a person when nothing enforces a block (`NOT_ENFORCED_ANYWHERE_ERROR`).
//! - `Lift Address Block` lifts the active block of the exact target value, leaving any
//!   covering CIDR range alone so a playbook never opens a whole network.

use super::action::PlaybookAction;
use super::actions::Outcome;
use super::engine::EVENT_RESPONSE_ACTION;
use super::result::{StepStatus, Target, TargetState};
use super::targets::{describe_nothing_to_act_on, describe_target};
use chrono::{DateTime, Utc};
use ou_db_pg::{CreateBy, DbError, InteractionProps};
use ou_domain_platform::security_automatic_response::decide::worker_protected_addresses;
use ou_domain_platform::security_automatic_response::recorder::{
    record_block_step, BlockStepRecord,
};
use ou_domain_platform::security_block_destinations::find_for_project;
use ou_domain_platform::security_data_hooks::common::{
    date_of, date_text, object, select, table, text_of,
};
use ou_domain_platform::security_data_hooks::security_block::{
    find_covering_block_row, POLICY_NAME_KEY,
};
use ou_domain_platform::security_data_hooks::security_block_rules::{
    check_failed_message, checked_value, enforcement_summary, is_in_force, read_value, Action,
    BlockDuration, EnforcementShape, EnforcementSummary, Reach, Source, REASON_MAX_LENGTH,
    STATE_ACTIVE, STATE_LIFTED,
};
use ou_domain_platform::security_detection::default_ssrf_policy;
use ou_domain_platform::security_playbook_blocklist::reconcile_project_blocklist_with_transport;
use ou_domain_platform::security_playbook_containment::ConnectorTransport;
use ou_domain_platform::security_protected_addresses::describe_protection;
use ou_domain_platform::security_signals::entities::ENTITY_IP_ADDRESS;
use ou_http_kit::ssrf::SsrfPolicy;
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_model_hooks::js;
use ou_workers::ExecutorDeps;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;

/// What a step whose block nothing enforces fails with (`NOT_ENFORCED_ANYWHERE_ERROR`).
pub const NOT_ENFORCED_ANYWHERE_ERROR: &str =
    "Not enforced anywhere: connect Cloudflare, AWS WAF or a firewall.";

/// Settings of a `Block Address` step (`BlockAddressConfig`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BlockAddressConfig {
    /// `Block` or `Challenge`.
    pub block_action: Action,
    /// Duration until expiry (or `UntilLifted`).
    pub duration: BlockDuration,
}

/// Reads a `Block Address` step's settings (`readBlockAddressConfig`).
pub fn read_block_address_config(config: &Map<String, Value>) -> BlockAddressConfig {
    let block_action = match config.get("blockAction").and_then(Value::as_str) {
        Some("Challenge") => Action::Challenge,
        _ => Action::Block,
    };
    let duration = config
        .get("duration")
        .and_then(Value::as_str)
        .and_then(BlockDuration::from_name)
        .unwrap_or(BlockDuration::DEFAULT);
    BlockAddressConfig {
        block_action,
        duration,
    }
}

/// `"a"`, `"a and b"`, `"a, b and c"` (`joinNames`).
pub fn join_names(names: &[String]) -> String {
    let kept: Vec<&str> = names
        .iter()
        .map(String::as_str)
        .filter(|name| !name.trim().is_empty())
        .collect();
    match kept.as_slice() {
        [] => String::new(),
        [only] => (*only).to_string(),
        [head @ .., last] => format!("{} and {last}", head.join(", ")),
    }
}

/// A moment as the blocklist writes it: `"2026-11-21 10:42 UTC"` (`formatBlockTime`).
pub fn format_block_time(time: DateTime<Utc>) -> String {
    time.format("%Y-%m-%d %H:%M UTC").to_string()
}

/// A block created by the step, along with its enforcement summary (`AddressBlockMade`).
#[derive(Debug, Clone)]
pub struct AddressBlockMade {
    /// Created block id.
    pub block_id: Uuid,
    /// Block value.
    pub value: String,
    /// `Block` or `Challenge`.
    pub action: Action,
    /// Expiry, or `None` for until lifted.
    pub expires_at: Option<DateTime<Utc>>,
    /// Creation timestamp.
    pub created_at: Option<DateTime<Utc>>,
    /// Enforcement summary.
    pub summary: EnforcementSummary,
    /// Destinations currently `Pending`.
    pub pending_at: Vec<String>,
}

/// What a block made by the step says of itself: detail string and whether anything enforces (or
/// is actively applying) it (`describeAddressBlockMade`).
pub fn describe_address_block_made(
    made: &AddressBlockMade,
    has_destinations: bool,
) -> (String, bool) {
    let verb = if made.action == Action::Challenge {
        "challenged"
    } else {
        "blocked"
    };
    let until = match made.expires_at {
        Some(at) => format!("until {}", format_block_time(at)),
        None => "until someone lifts it".to_string(),
    };

    let not_applied: Vec<String> = made
        .summary
        .not_enforced_at
        .iter()
        .filter(|entry| !made.pending_at.contains(&entry.name))
        .map(|entry| match entry.reason.as_deref() {
            Some(reason) if !reason.is_empty() => {
                let trimmed = reason.trim_end_matches(|c: char| c == '.' || c.is_whitespace());
                format!("not applied at {}: {trimmed}", entry.name)
            }
            _ => format!("not applied at {}", entry.name),
        })
        .collect();

    if !has_destinations {
        return (
            format!("{verb} {until}, but nothing enforces your blocklist"),
            false,
        );
    }

    if !made.summary.enforced_at.is_empty() {
        let mut parts = vec![format!(
            "{verb} {until}, enforced at {}",
            join_names(&made.summary.enforced_at)
        )];
        parts.extend(not_applied);
        return (parts.join("; "), true);
    }

    if !made.pending_at.is_empty() {
        let mut parts = vec![format!(
            "{verb} {until}, being applied at {}",
            join_names(&made.pending_at)
        )];
        parts.extend(not_applied);
        return (parts.join("; "), true);
    }

    let detail = if !not_applied.is_empty() {
        format!("{verb} {until}, but {}", not_applied.join("; "))
    } else {
        format!("{verb} {until}, but no destination holds it yet")
    };
    (detail, false)
}

/// Outcome for one target inside `Block Address` or `Lift Address Block`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TargetOutcome {
    /// Resulting target state.
    pub state: TargetState,
    /// Human-readable detail.
    pub detail: String,
    /// Protected entry value, if protected.
    pub protected_by: Option<String>,
}

/// Parameters for executing a `Block Address` step (`SecurityPlaybookAddressBlocks.block`).
#[derive(Debug, Clone)]
pub struct BlockStepRequest<'a> {
    /// Project id.
    pub project_id: Uuid,
    /// Playbook run id.
    pub run_id: Uuid,
    /// Case id.
    pub security_case_id: Uuid,
    /// Reason (typically the case's title).
    pub reason: Option<&'a str>,
    /// Step configuration.
    pub config: BlockAddressConfig,
    /// Targets to consider (only `Proposed` targets are acted on).
    pub targets: Vec<Target>,
    /// Person who started a one-step block from a case.
    pub person_id: Option<Uuid>,
    /// Automatic response policy `(policy_id, policy_name)`, if started by a policy.
    pub automatic_response: Option<(Uuid, String)>,
    /// Explicit block source (e.g., `OneUptimeAi`).
    pub source: Option<Source>,
    /// Optional outbound SSRF policy override for blocklist reconciliation (tests).
    pub ssrf_policy: Option<&'a SsrfPolicy>,
    /// Optional HTTP transport override for blocklist reconciliation (tests).
    pub transport: Option<Arc<dyn ConnectorTransport>>,
}

struct CreatedBlock {
    id: Uuid,
    value: String,
    action: Action,
    expires_at: Option<DateTime<Utc>>,
    created_at: Option<DateTime<Utc>>,
}

enum BlockOneOutcome {
    Blocked(CreatedBlock),
    AlreadyBlocked {
        by: String,
    },
    Protected {
        protected_value: String,
        message: String,
    },
    Refused(String),
}

async fn block_one(
    deps: &ExecutorDeps,
    req: &BlockStepRequest<'_>,
    value: &str,
    reason: Option<&str>,
    source: Source,
    props: &InteractionProps,
) -> BlockOneOutcome {
    let now = Utc::now();
    let project_str = req.project_id.to_string();
    // Root writes never go past the largest range.
    let read = match checked_value(Some(value), false) {
        Ok(read) => read,
        Err(message) => return BlockOneOutcome::Refused(message),
    };

    match find_covering_block_row(&deps.service, &project_str, &read, Reach::Edge, now).await {
        Ok(Some(row)) => {
            let by = text_of(&row, "value").unwrap_or(&read.value).to_string();
            return BlockOneOutcome::AlreadyBlocked { by };
        }
        Ok(None) => {}
        Err(error) => return BlockOneOutcome::Refused(error.to_string()),
    }

    let protected = worker_protected_addresses(deps);
    let check = match read.block.as_ref() {
        Some(block) => protected.find_protection(req.project_id, block).await,
        None => {
            protected
                .find_indicator_protection(req.project_id, &read)
                .await
        }
    };
    if let Some(protection) = check.protection {
        let seen = protection.as_seen_by(&deps.service, props).await;
        let message = describe_protection(&read.value, &seen);
        return BlockOneOutcome::Protected {
            protected_value: seen.protected_value,
            message,
        };
    }
    if !check.unread_sources.is_empty() {
        return BlockOneOutcome::Refused(check_failed_message(&read.value));
    }

    let expires_at = req.config.duration.expiry_from(now);
    let mut data = object([
        ("projectId", json!(project_str)),
        ("value", json!(read.value)),
        ("action", json!(req.config.block_action.as_str())),
        ("reach", json!(Reach::Edge.as_str())),
        ("expiresAt", json!(expires_at.map(date_text))),
        ("securityCaseId", json!(req.security_case_id.to_string())),
        ("source", json!(source.as_str())),
        ("securityPlaybookRunId", json!(req.run_id.to_string())),
    ]);
    if let Some(reason) = reason {
        data.insert("reason".to_string(), json!(reason));
    }
    let mut misc_data_props = Map::new();
    if let Some((policy_id, policy_name)) = &req.automatic_response {
        data.insert(
            "securityAutomaticResponsePolicyId".to_string(),
            json!(policy_id.to_string()),
        );
        data.insert("challengeFallsBackToBlock".to_string(), json!(true));
        if !policy_name.trim().is_empty() {
            misc_data_props.insert(POLICY_NAME_KEY.to_string(), json!(policy_name.trim()));
        }
    }

    let block_table = match table("SecurityBlock") {
        Ok(t) => t,
        Err(error) => return BlockOneOutcome::Refused(error.to_string()),
    };
    let mut create_by = CreateBy::new(data, props.clone());
    create_by.misc_data_props = misc_data_props;

    match Box::pin(deps.service.create_with(block_table, create_by)).await {
        Ok(created) => {
            let Some(id) = created
                .record
                .get("_id")
                .and_then(Value::as_str)
                .and_then(|s| Uuid::parse_str(s).ok())
            else {
                return BlockOneOutcome::Refused("Created block had no id.".to_string());
            };
            let created_at = created.record.get("createdAt").and_then(date_of);
            let stored_expires = created
                .record
                .get("expiresAt")
                .filter(|v| !v.is_null())
                .and_then(date_of)
                .or(expires_at);
            BlockOneOutcome::Blocked(CreatedBlock {
                id,
                value: read.value,
                action: req.config.block_action,
                expires_at: stored_expires,
                created_at,
            })
        }
        Err(err) => {
            // Re-check for concurrent duplicate block.
            if let Ok(Some(row)) =
                find_covering_block_row(&deps.service, &project_str, &read, Reach::Edge, Utc::now())
                    .await
            {
                let by = text_of(&row, "value").unwrap_or(&read.value).to_string();
                return BlockOneOutcome::AlreadyBlocked { by };
            }
            BlockOneOutcome::Refused(err.to_string())
        }
    }
}

async fn read_where_enforced(
    deps: &ExecutorDeps,
    project_id: Uuid,
    blocks: &[&CreatedBlock],
    has_edge_destinations: bool,
    ssrf_policy: Option<&SsrfPolicy>,
    transport: Option<Arc<dyn ConnectorTransport>>,
) -> HashMap<Uuid, AddressBlockMade> {
    let mut read = HashMap::new();
    if blocks.is_empty() || !has_edge_destinations {
        return read;
    }

    let default_policy;
    let policy = match ssrf_policy {
        Some(policy) => policy,
        None => {
            default_policy = default_ssrf_policy(deps);
            &default_policy
        }
    };
    if let Err(error) =
        reconcile_project_blocklist_with_transport(deps, project_id, policy, transport).await
    {
        tracing::error!(
            %project_id,
            %error,
            "SecurityPlaybookAddressBlocks: could not reconcile project blocklist after a block; the queued reconcile applies it"
        );
    }

    let block_id_strs: Vec<String> = blocks.iter().map(|b| b.id.to_string()).collect();
    let rows = match table("SecurityBlockEnforcement") {
        Ok(enf_table) => {
            let query = object([
                ("projectId", json!(project_id.to_string())),
                (
                    "securityBlockId",
                    json!({ "_type": "Includes", "value": block_id_strs }),
                ),
            ]);
            match deps
                .service
                .find_by(
                    enf_table,
                    query,
                    Some(&select(&[
                        "_id",
                        "securityBlockId",
                        "destinationName",
                        "state",
                        "lastConfirmedAt",
                        "error",
                    ])),
                    None,
                    0,
                    u32::try_from(blocks.len().saturating_mul(20).max(20)).unwrap_or(1000),
                    &InteractionProps::root(),
                    false,
                )
                .await
            {
                Ok(found) => found.rows,
                Err(error) => {
                    tracing::error!(
                        %project_id,
                        %error,
                        "SecurityPlaybookAddressBlocks: could not read where new blocks are enforced"
                    );
                    Vec::new()
                }
            }
        }
        Err(_) => Vec::new(),
    };

    let now = Utc::now();
    for block in blocks {
        let block_id_str = block.id.to_string();
        let of_block: Vec<&ou_db_pg::PgRow> = rows
            .iter()
            .filter(|row| {
                row.get("securityBlockId")
                    .and_then(ou_db_pg::relation_id::read)
                    .as_deref()
                    == Some(block_id_str.as_str())
            })
            .collect();

        let shapes: Vec<EnforcementShape> = of_block
            .iter()
            .map(|row| EnforcementShape {
                state: text_of(row, "state").map(String::from),
                destination_name: text_of(row, "destinationName").map(String::from),
                last_confirmed_at: row.get("lastConfirmedAt").and_then(date_of),
                error: text_of(row, "error").map(String::from),
            })
            .collect();

        let pending_at: Vec<String> = of_block
            .iter()
            .filter(|row| text_of(row, "state") == Some("Pending"))
            .filter_map(|row| text_of(row, "destinationName"))
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map(String::from)
            .collect();

        read.insert(
            block.id,
            AddressBlockMade {
                block_id: block.id,
                value: block.value.clone(),
                action: block.action,
                expires_at: block.expires_at,
                created_at: block.created_at,
                summary: enforcement_summary(&shapes, now),
                pending_at,
            },
        );
    }

    read
}

/// Blocks each proposed target on the project's blocklist and reconciles immediately
/// (`SecurityPlaybookAddressBlocks.block`).
pub async fn block(deps: &ExecutorDeps, req: BlockStepRequest<'_>) -> Outcome {
    let to_act_on: Vec<Target> = req
        .targets
        .iter()
        .filter(|target| target.state == TargetState::Proposed)
        .cloned()
        .collect();

    if to_act_on.is_empty() {
        let mut outcome =
            Outcome::skipped(describe_nothing_to_act_on(ENTITY_IP_ADDRESS, &req.targets));
        outcome.targets = Some(req.targets);
        return outcome;
    }

    let found_dests = find_for_project(&deps.service, req.project_id).await;
    let edge_destinations_count = found_dests
        .destinations
        .iter()
        .filter(|destination| !destination.enforces_on_every_machine)
        .count();
    let has_destinations = edge_destinations_count > 0 || !found_dests.failed_providers.is_empty();

    let reason = req
        .reason
        .map(js::trim)
        .filter(|r| !r.is_empty())
        .map(|r| js::slice(r, REASON_MAX_LENGTH).to_string());

    let mut props = InteractionProps::root();
    if let Some(person_id) = req.person_id {
        props.user_id = Some(person_id.to_string());
    }

    let source = req.source.unwrap_or_else(|| {
        if req.person_id.is_some() {
            Source::Person
        } else if req.automatic_response.is_some() {
            Source::AutomaticResponse
        } else {
            Source::Playbook
        }
    });

    let mut outcomes: HashMap<String, TargetOutcome> = HashMap::new();
    let mut made: HashMap<String, CreatedBlock> = HashMap::new();
    let mut made_order: Vec<String> = Vec::new();

    for target in &to_act_on {
        match block_one(deps, &req, &target.value, reason.as_deref(), source, &props).await {
            BlockOneOutcome::Blocked(created) => {
                made_order.push(target.value.clone());
                made.insert(target.value.clone(), created);
            }
            BlockOneOutcome::AlreadyBlocked { by } => {
                let read = read_value(&target.value);
                let detail = if !by.is_empty() && read.as_ref().is_some_and(|r| r.value != by) {
                    format!("already blocked (covered by {by})")
                } else {
                    "already blocked".to_string()
                };
                outcomes.insert(
                    target.value.clone(),
                    TargetOutcome {
                        state: TargetState::AlreadyDone,
                        detail,
                        protected_by: None,
                    },
                );
            }
            BlockOneOutcome::Protected {
                protected_value,
                message,
            } => {
                outcomes.insert(
                    target.value.clone(),
                    TargetOutcome {
                        state: TargetState::Protected,
                        detail: message,
                        protected_by: Some(protected_value),
                    },
                );
            }
            BlockOneOutcome::Refused(message) => {
                outcomes.insert(
                    target.value.clone(),
                    TargetOutcome {
                        state: TargetState::Failed,
                        detail: message,
                        protected_by: None,
                    },
                );
            }
        }
    }

    let made_refs: Vec<&CreatedBlock> = made_order.iter().filter_map(|val| made.get(val)).collect();
    let enforcement = read_where_enforced(
        deps,
        req.project_id,
        &made_refs,
        edge_destinations_count > 0,
        req.ssrf_policy,
        req.transport.clone(),
    )
    .await;

    let mut not_enforced: Vec<String> = Vec::new();
    for value in &made_order {
        let Some(block) = made.get(value) else {
            continue;
        };
        let block_made = enforcement
            .get(&block.id)
            .cloned()
            .unwrap_or_else(|| AddressBlockMade {
                block_id: block.id,
                value: block.value.clone(),
                action: block.action,
                expires_at: block.expires_at,
                created_at: block.created_at,
                summary: EnforcementSummary::default(),
                pending_at: Vec::new(),
            });
        let (detail, is_enforced_somewhere) =
            describe_address_block_made(&block_made, has_destinations);
        if !is_enforced_somewhere {
            not_enforced.push(value.clone());
        }
        outcomes.insert(
            value.clone(),
            TargetOutcome {
                state: TargetState::Done,
                detail,
                protected_by: None,
            },
        );
    }

    let targets: Vec<Target> = req
        .targets
        .into_iter()
        .map(|mut target| {
            if target.state == TargetState::Proposed {
                if let Some(outcome) = outcomes.get(&target.value) {
                    target.state = outcome.state;
                    target.detail = Some(outcome.detail.clone());
                    if let Some(by) = &outcome.protected_by {
                        target.protected_by = Some(by.clone());
                    }
                }
            }
            target
        })
        .collect();

    let mut step_outcome = summarize(
        PlaybookAction::BlockAddress.title(),
        targets,
        &not_enforced,
        has_destinations,
    );

    if let Some((policy_id, _)) = &req.automatic_response {
        let now = Utc::now();
        let mut wrote_own_line = false;
        for target in &to_act_on {
            let block = made.get(&target.value);
            let outcome = outcomes.get(&target.value);
            let failure = if block.is_some()
                || outcome.is_none()
                || outcome.is_some_and(|o| o.state == TargetState::AlreadyDone)
            {
                None
            } else {
                outcome.map(|o| o.detail.as_str())
            };
            let wrote = record_block_step(
                deps,
                &BlockStepRecord {
                    project_id: req.project_id,
                    run_id: req.run_id,
                    policy_id: *policy_id,
                    security_case_id: req.security_case_id,
                    value: &target.value,
                    block_id: block.map(|b| b.id),
                    block_created_at: block.and_then(|b| b.created_at),
                    failure,
                },
                now,
            )
            .await;
            wrote_own_line |= wrote;
        }
        if step_outcome.status == StepStatus::Succeeded && wrote_own_line {
            step_outcome.has_written_own_line = true;
        }
    }

    step_outcome
}

/// Lifts the active block on each proposed target (`SecurityPlaybookAddressBlocks.lift`).
pub async fn lift(
    deps: &ExecutorDeps,
    project_id: Uuid,
    targets: Vec<Target>,
    reason: Option<&str>,
) -> Outcome {
    let to_act_on: Vec<Target> = targets
        .iter()
        .filter(|target| target.state == TargetState::Proposed)
        .cloned()
        .collect();

    if to_act_on.is_empty() {
        let mut outcome = Outcome::skipped(describe_nothing_to_act_on(ENTITY_IP_ADDRESS, &targets));
        outcome.targets = Some(targets);
        return outcome;
    }

    let root = InteractionProps::root();
    let mut outcomes: HashMap<String, TargetOutcome> = HashMap::new();
    for target in &to_act_on {
        let outcome = lift_one(deps, project_id, &target.value, &root, reason, None).await;
        outcomes.insert(target.value.clone(), outcome);
    }

    let updated: Vec<Target> = targets
        .into_iter()
        .map(|mut target| {
            if target.state == TargetState::Proposed {
                if let Some(outcome) = outcomes.get(&target.value) {
                    target.state = outcome.state;
                    target.detail = Some(outcome.detail.clone());
                }
            }
            target
        })
        .collect();

    summarize(PlaybookAction::LiftAddressBlock.title(), updated, &[], true)
}

/// Lifts the active block of exact `value` (and optional `security_playbook_run_id`), leaving
/// any covering CIDR range alone (`SecurityPlaybookAddressBlocks.liftOne`).
pub async fn lift_one(
    deps: &ExecutorDeps,
    project_id: Uuid,
    value: &str,
    props: &InteractionProps,
    reason: Option<&str>,
    security_playbook_run_id: Option<Uuid>,
) -> TargetOutcome {
    let Some(read) = read_value(value) else {
        return TargetOutcome {
            state: TargetState::NotFound,
            detail: "not an address the blocklist holds".to_string(),
            protected_by: None,
        };
    };

    let project_str = project_id.to_string();
    let block_table = match table("SecurityBlock") {
        Ok(t) => t,
        Err(error) => {
            return TargetOutcome {
                state: TargetState::Failed,
                detail: error.to_string(),
                protected_by: None,
            }
        }
    };

    let mut query = object([
        ("projectId", json!(project_str)),
        ("state", json!(STATE_ACTIVE)),
        ("value", json!(read.value)),
    ]);
    if let Some(run_id) = security_playbook_run_id {
        query.insert(
            "securityPlaybookRunId".to_string(),
            json!(run_id.to_string()),
        );
    }

    // At most one active row per reach (Edge and Everywhere).
    let found = match deps
        .service
        .find_by(
            block_table,
            query,
            Some(&select(&["_id", "value", "state", "expiresAt"])),
            None,
            0,
            2,
            &InteractionProps::root(),
            false,
        )
        .await
    {
        Ok(found) => found.rows,
        Err(error) => {
            return TargetOutcome {
                state: TargetState::Failed,
                detail: error.to_string(),
                protected_by: None,
            }
        }
    };

    let now = Utc::now();
    let active_ids: Vec<Option<Uuid>> = found
        .into_iter()
        .filter(|row| {
            let expires = row.get("expiresAt").filter(|v| !v.is_null()).map(date_of);
            is_in_force(text_of(row, "state"), expires, now)
        })
        .map(|row| {
            row.get("_id")
                .and_then(Value::as_str)
                .and_then(|id| Uuid::parse_str(id).ok())
        })
        .collect();

    if active_ids.is_empty() {
        match find_covering_block_row(&deps.service, &project_str, &read, Reach::Edge, now).await {
            Ok(Some(covering)) => {
                if let Some(by) = text_of(&covering, "value").filter(|by| *by != read.value) {
                    return TargetOutcome {
                        state: TargetState::Failed,
                        detail: format!(
                            "blocked by the range {by}, which this step leaves alone: lift it on the Blocklist"
                        ),
                        protected_by: None,
                    };
                }
            }
            Ok(None) => {}
            Err(error) => {
                return TargetOutcome {
                    state: TargetState::Failed,
                    detail: error.to_string(),
                    protected_by: None,
                }
            }
        }
        return TargetOutcome {
            state: TargetState::AlreadyDone,
            detail: "not blocked".to_string(),
            protected_by: None,
        };
    }

    let block_ids: Vec<Uuid> = active_ids.into_iter().flatten().collect();
    if block_ids.is_empty() {
        return TargetOutcome {
            state: TargetState::NotFound,
            detail: "not on the blocklist".to_string(),
            protected_by: None,
        };
    }

    let mut update = object([("state", json!(STATE_LIFTED))]);
    if let Some(reason) = reason.map(js::trim).filter(|r| !r.is_empty()) {
        update.insert(
            "liftReason".to_string(),
            json!(js::slice(reason, REASON_MAX_LENGTH)),
        );
    }

    let mut lifted_any = false;
    for block_id in block_ids {
        match deps
            .service
            .update_one_by_id(block_table, block_id, update.clone(), None, props)
            .await
        {
            Ok(_) => lifted_any = true,
            Err(DbError::BadData(msg))
                if msg.contains("has expired, so it cannot be changed.")
                    || msg.contains("was lifted, so it cannot be changed.") => {}
            Err(error) => {
                return TargetOutcome {
                    state: TargetState::Failed,
                    detail: error.to_string(),
                    protected_by: None,
                };
            }
        }
    }

    if lifted_any {
        TargetOutcome {
            state: TargetState::Done,
            detail: "lifted".to_string(),
            protected_by: None,
        }
    } else {
        TargetOutcome {
            state: TargetState::AlreadyDone,
            detail: "not blocked".to_string(),
            protected_by: None,
        }
    }
}

fn summarize(
    title: &str,
    targets: Vec<Target>,
    not_enforced: &[String],
    has_destinations: bool,
) -> Outcome {
    let acted_on: Vec<&Target> = targets
        .iter()
        .filter(|target| matches!(target.state, TargetState::Done | TargetState::AlreadyDone))
        .collect();
    let failures: Vec<&Target> = targets
        .iter()
        .filter(|target| matches!(target.state, TargetState::Failed | TargetState::NotFound))
        .collect();

    let bullet_items: Vec<MarkdownText> = targets
        .iter()
        .map(|target| {
            let code = FeedMarkdown::code(&target.value);
            let described = describe_target(target);
            FeedMarkdown::template(
                &["", ": ", ""],
                &[MarkdownArg::Markdown(&code), MarkdownArg::Text(&described)],
            )
        })
        .collect();
    let bullet_args: Vec<MarkdownArg<'_>> =
        bullet_items.iter().map(MarkdownArg::Markdown).collect();
    let details = FeedMarkdown::bullet_list(&bullet_args, None);

    let summary = if !acted_on.is_empty() {
        let codes: Vec<MarkdownText> = acted_on
            .iter()
            .map(|target| FeedMarkdown::code(&target.value))
            .collect();
        let code_args: Vec<MarkdownArg<'_>> = codes.iter().map(MarkdownArg::Markdown).collect();
        let joined = FeedMarkdown::join(&code_args, ", ");
        if !failures.is_empty() {
            let count = failures.len().to_string();
            FeedMarkdown::template(
                &["", ": done for ", "; ", " could not be."],
                &[
                    MarkdownArg::Text(title),
                    MarkdownArg::Markdown(&joined),
                    MarkdownArg::Text(&count),
                ],
            )
        } else {
            FeedMarkdown::template(
                &["", ": done for ", "."],
                &[MarkdownArg::Text(title), MarkdownArg::Markdown(&joined)],
            )
        }
    } else {
        FeedMarkdown::template(
            &["", ": no address of the case could be acted on."],
            &[MarkdownArg::Text(title)],
        )
    };

    let mut errors: Vec<String> = failures
        .iter()
        .map(|target| format!("{}: {}", target.value, describe_target(target)))
        .collect();

    if !not_enforced.is_empty() {
        errors.push(if has_destinations {
            format!(
                "Not enforced anywhere: {} is blocked on your blocklist, and no destination holds it yet.",
                not_enforced.join(", ")
            )
        } else {
            NOT_ENFORCED_ANYWHERE_ERROR.to_string()
        });
    }

    if !errors.is_empty() || acted_on.is_empty() {
        let error_text = if !errors.is_empty() {
            errors.join(" ")
        } else {
            format!("{title}: no address of the case could be acted on.")
        };
        let mut outcome = Outcome::failed(error_text).about(EVENT_RESPONSE_ACTION);
        outcome.summary = summary;
        outcome.details = Some(details);
        outcome.targets = Some(targets);
        return outcome;
    }

    let mut outcome = Outcome::succeeded(summary).about(EVENT_RESPONSE_ACTION);
    outcome.details = Some(details);
    outcome.targets = Some(targets);
    outcome
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::playbook::result::TargetReason;
    use chrono::TimeZone;
    use ou_domain_platform::security_data_hooks::security_block_rules::NotEnforcedAt;

    #[test]
    fn join_names_formats_english_lists() {
        assert_eq!(join_names(&[]), "");
        assert_eq!(join_names(&["Cloudflare".to_string()]), "Cloudflare");
        assert_eq!(
            join_names(&["Cloudflare".to_string(), "AWS WAF".to_string()]),
            "Cloudflare and AWS WAF"
        );
        assert_eq!(
            join_names(&[
                "Cloudflare".to_string(),
                "AWS WAF".to_string(),
                "Firewall Feed".to_string(),
            ]),
            "Cloudflare, AWS WAF and Firewall Feed"
        );
    }

    #[test]
    fn describe_address_block_made_matches_nodes_wording() {
        let expires = Utc.with_ymd_and_hms(2026, 11, 21, 10, 42, 0).single();
        let base = |action: Action,
                    expires_at: Option<DateTime<Utc>>,
                    enforced_at: Vec<&str>,
                    not_enforced_at: Vec<(&str, Option<&str>)>,
                    pending_at: Vec<&str>| AddressBlockMade {
            block_id: Uuid::nil(),
            value: "35.205.11.131".to_string(),
            action,
            expires_at,
            created_at: None,
            summary: EnforcementSummary {
                is_enforced: !enforced_at.is_empty(),
                enforced_at: enforced_at.into_iter().map(String::from).collect(),
                not_enforced_at: not_enforced_at
                    .into_iter()
                    .map(|(n, r)| NotEnforcedAt {
                        name: n.to_string(),
                        reason: r.map(String::from),
                    })
                    .collect(),
            },
            pending_at: pending_at.into_iter().map(String::from).collect(),
        };

        assert_eq!(
            describe_address_block_made(
                &base(Action::Block, expires, vec![], vec![], vec![]),
                false
            ),
            (
                "blocked until 2026-11-21 10:42 UTC, but nothing enforces your blocklist"
                    .to_string(),
                false
            )
        );
        assert_eq!(
            describe_address_block_made(
                &base(
                    Action::Block,
                    expires,
                    vec!["Cloudflare", "AWS WAF"],
                    vec![],
                    vec![]
                ),
                true
            ),
            (
                "blocked until 2026-11-21 10:42 UTC, enforced at Cloudflare and AWS WAF"
                    .to_string(),
                true
            )
        );
        assert_eq!(
            describe_address_block_made(
                &base(
                    Action::Challenge,
                    None,
                    vec![],
                    vec![("Firewall Feed", Some("Firewall Feed cannot challenge."))],
                    vec!["Cloudflare"]
                ),
                true
            ),
            (
                "challenged until someone lifts it, being applied at Cloudflare; not applied at Firewall Feed: Firewall Feed cannot challenge".to_string(),
                true
            )
        );
        assert_eq!(
            describe_address_block_made(
                &base(
                    Action::Challenge,
                    expires,
                    vec![],
                    vec![("Firewall Feed", Some("Firewall Feed cannot challenge."))],
                    vec![]
                ),
                true
            ),
            (
                "challenged until 2026-11-21 10:42 UTC, but not applied at Firewall Feed: Firewall Feed cannot challenge".to_string(),
                false
            )
        );
        assert_eq!(
            describe_address_block_made(
                &base(
                    Action::Block,
                    None,
                    vec!["Cloudflare"],
                    vec![("CrowdStrike", None)],
                    vec!["Defender"]
                ),
                true
            ),
            (
                "blocked until someone lifts it, enforced at Cloudflare; not applied at CrowdStrike"
                    .to_string(),
                true
            )
        );
        assert_eq!(
            describe_address_block_made(&base(Action::Block, None, vec![], vec![], vec![]), true),
            (
                "blocked until someone lifts it, but no destination holds it yet".to_string(),
                false
            )
        );
    }

    #[test]
    fn summarize_covers_partial_failure_not_enforced_and_none_acted() {
        let mk = |value: &str, state: TargetState, detail: &str| Target {
            entity_type: ENTITY_IP_ADDRESS.to_string(),
            value: value.to_string(),
            reason: TargetReason::GroupedOn,
            state,
            detail: Some(detail.to_string()),
            protected_by: None,
            undone_by_user_id: None,
            undone_at: None,
            unvouched_proxy: None,
        };
        let partial = summarize(
            "Block Address",
            vec![
                mk("198.51.100.1", TargetState::Done, "blocked"),
                mk("198.51.100.2", TargetState::Failed, "refused"),
            ],
            &["198.51.100.1".to_string()],
            true,
        );
        assert_eq!(partial.status, StepStatus::Failed);
        assert!(partial.summary.as_str().contains("1 could not be"));
        assert!(partial
            .error
            .as_deref()
            .is_some_and(|e| e.contains("Not enforced anywhere")));

        let no_dest = summarize(
            "Block Address",
            vec![mk("198.51.100.1", TargetState::Done, "blocked")],
            &["198.51.100.1".to_string()],
            false,
        );
        assert_eq!(no_dest.status, StepStatus::Failed);
        assert_eq!(no_dest.error.as_deref(), Some(NOT_ENFORCED_ANYWHERE_ERROR));

        let none_acted = summarize(
            "Lift Address Block",
            vec![mk("198.51.100.3", TargetState::NotFound, "not found")],
            &[],
            true,
        );
        assert_eq!(none_acted.status, StepStatus::Failed);
        assert!(none_acted.summary.as_str().contains("no address"));
    }
}
