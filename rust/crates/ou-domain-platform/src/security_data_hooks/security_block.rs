//! `SecurityBlock`'s hooks, as Node's `SecurityBlockService` runs them: a block is written as
//! the blocklist keeps it - its value as kept, its action, where it is enforced, its end and
//! reason - or refused in Node's words: a value an active block covers already, a value that
//! is protected, or one nothing the project connected could hold. A block is lifted or its end
//! moved, never changed otherwise nor deleted; each change is a line on its case's timeline,
//! and asks for the project's blocklist to be reconciled at once.

use super::common::{
    date_of, date_text, holds_any_of, id_of, is_person, now, object, person_of, select, text_of,
    truthy_text_of, SecurityDataHookDeps,
};
use super::security_block_rules::{
    action_problem, already_blocked_message, asn_unchecked_message, check_failed_message,
    checked_value, expiry_problem, find_covering, is_address_type, is_for_destination, is_in_force,
    not_active_message, reach_of, read_indicator, unheld_message, Action, Candidate, IndicatorType,
    IndicatorValue, Reach, Source, ACTION_NEVER_CHANGES_MESSAGE, CHOOSE_ACTION_MESSAGE,
    CHOOSE_REACH_MESSAGE, DEFAULT_DURATION_IN_MS, LIFT_ONLY_MESSAGE, NEEDS_A_PROJECT_MESSAGE,
    NOT_DELETABLE_MESSAGE, REACH_NEVER_CHANGES_MESSAGE, REASON_MAX_LENGTH, REASON_TOO_LONG_MESSAGE,
    STATE_ACTIVE, STATE_LIFTED, UNTIL_LIFTED_TAKES_ADMIN_MESSAGE, VALUE_NEVER_CHANGES_MESSAGE,
};
use super::security_block_timeline::{
    block_added_markdown, block_extended_markdown, block_lifted_markdown, write, BlockAdded,
    TimelineLine, COLOR_ADDED, COLOR_ENDED,
};
use super::security_blocklist_jobs::queue_reconcile;
use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use ou_db_pg::{
    relation_id, CarryForward, CreateBy, DbError, DeleteBy, HookContext, InteractionProps,
    ModelHooks, OnCreate, OnDelete, OnUpdate, PgRow, PgService, UpdateBy,
};
use ou_model_hooks::js;
use serde_json::{json, Value};
use std::sync::Arc;
use uuid::Uuid;

/// The roles that may go past what everyone may: block a range wider than the largest one, a
/// whole network by its ASN, and keep a block until someone lifts it
/// (`SECURITY_BLOCK_ADMIN_PERMISSIONS`).
pub const SECURITY_BLOCK_ADMIN_PERMISSIONS: [&str; 3] =
    ["ProjectOwner", "ProjectAdmin", "SecurityAdmin"];

/// The most blocks of a project a read takes (`LIMIT_PER_PROJECT`).
const LIMIT_PER_PROJECT: u32 = 10_000;

/// What a block's checks read of it (`BLOCK_SELECT`).
const BLOCK_SELECT: [&str; 11] = [
    "_id",
    "projectId",
    "value",
    "indicatorType",
    "action",
    "challengeFallsBackToBlock",
    "reach",
    "state",
    "expiresAt",
    "createdAt",
    "securityCaseId",
];

/// A block's case, under either name a write gives it.
const CASE_KEYS: [&str; 2] = ["securityCaseId", "securityCase"];

/// Internal `CreateBy.misc_data_props` flag set only by server-side Challenge This Network
/// (`SecurityBlockService.acknowledgedNetworks`, `#10354`). Stripped from HTTP requests by
/// `ou-base-api`'s `__` prefix guard so direct API creates of ASNs are always refused.
pub const ACKNOWLEDGES_UNCHECKED_NETWORK_KEY: &str =
    "__ou_security_block_acknowledges_unchecked_network";

/// The automatic response policy's name, passed in `misc_data_props` on root creates so the
/// timeline line names the policy ("The Scanners policy challenged ...").
pub const POLICY_NAME_KEY: &str = "securityAutomaticResponsePolicyName";

/// What protects a value from being blocked, as OneUptime reads it
/// (`SecurityProtectionCheck`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProtectionCheck {
    /// Nothing protects it.
    Clear,
    /// Something does: why it may not be blocked, as the caller may be told it.
    Protected {
        /// The refusal, in Node's words (`describeSecurityAddressProtection`).
        message: String,
    },
    /// What would protect it could not all be read.
    Unread,
}

/// A place a project's blocklist is enforced at (`SecurityBlockDestination`).
pub trait BlockDestination: std::fmt::Debug + Send + Sync {
    /// Whether it enforces on every machine - an endpoint product - rather than at the edge.
    fn enforces_on_every_machine(&self) -> bool;

    /// Whether it can hold a block of `value`, of this kind, with this action
    /// (`supports(...).isSupported`).
    fn supports(&self, indicator_type: IndicatorType, action: Action, value: &str) -> bool;
}

/// The places a project's blocklist is enforced at, and the kinds of place that could not be
/// listed (`SecurityBlockDestinationsFound`).
#[derive(Debug, Default)]
pub struct DestinationsFound {
    /// The places.
    pub destinations: Vec<Box<dyn BlockDestination>>,
    /// The kinds of place that could not be listed.
    pub failed_providers: Vec<String>,
}

/// What a block meets beyond the blocklist itself: what protects a value
/// (`SecurityProtectedAddresses`, `SecurityProtectedIndicators`), and where the project's
/// blocklist is enforced (`SecurityBlockDestinations`). Neither ever fails: what cannot be read
/// says so.
#[async_trait]
pub trait BlockTargets: std::fmt::Debug + Send + Sync {
    /// What protects `value` in the project, told as `props` may be told it.
    async fn find_protection(
        &self,
        ctx: HookContext<'_>,
        project_id: &str,
        value: &IndicatorValue,
        props: &InteractionProps,
    ) -> ProtectionCheck;

    /// Where the project's blocklist is enforced.
    async fn find_destinations(&self, ctx: HookContext<'_>, project_id: &str) -> DestinationsFound;
}

/// The kinds of place OneUptime enforces a blocklist at, as Node's production sources list
/// them (`getSecurityBlockDestinationSources`).
#[cfg(any(test, feature = "testkit"))]
const DESTINATION_PROVIDERS: [&str; 8] = [
    "Cloudflare",
    "AwsWaf",
    "AzureWaf",
    "CloudArmor",
    "Feed",
    "MicrosoftDefender",
    "CrowdStrike",
    "CrowdSec",
];

/// What a block meets while what protects a value and where blocklists are enforced are read
/// by Node alone: nothing can be read, as when Node cannot reach them. A value is refused, as
/// Node refuses one whose protection it could not read; each kind of place is one that could
/// not be listed, so nothing is refused for want of a place to hold it.
#[cfg(any(test, feature = "testkit"))]
#[derive(Debug, Clone, Copy, Default)]
pub struct UnreadBlockTargets;

#[cfg(any(test, feature = "testkit"))]
#[async_trait]
impl BlockTargets for UnreadBlockTargets {
    async fn find_protection(
        &self,
        _ctx: HookContext<'_>,
        _project_id: &str,
        _value: &IndicatorValue,
        _props: &InteractionProps,
    ) -> ProtectionCheck {
        ProtectionCheck::Unread
    }

    async fn find_destinations(
        &self,
        _ctx: HookContext<'_>,
        _project_id: &str,
    ) -> DestinationsFound {
        DestinationsFound {
            destinations: Vec::new(),
            failed_providers: DESTINATION_PROVIDERS.map(String::from).to_vec(),
        }
    }
}

/// `SecurityBlock`'s hooks (`SecurityBlockService`).
#[derive(Debug, Clone)]
pub struct SecurityBlockHooks {
    deps: SecurityDataHookDeps,
    targets: Arc<dyn BlockTargets>,
}

impl SecurityBlockHooks {
    /// The hooks, reaching `deps`, with what a block meets read from `targets`.
    pub fn new(deps: SecurityDataHookDeps, targets: Arc<dyn BlockTargets>) -> Self {
        Self { deps, targets }
    }

    /// One line of a block on its case's timeline, and its case's steps checked at once.
    async fn write_line(&self, ctx: HookContext<'_>, line: &TimelineLine<'_>) {
        write(ctx.service, self.deps.postgres.as_ref(), line).await;
    }

    /// A whole pass of the project's blocklist, queued.
    async fn queue_reconcile(&self, project_id: &str) {
        let cache = self.deps.cache.as_deref();
        queue_reconcile(self.deps.postgres.as_ref(), cache, project_id).await;
    }
}

/// A refusal in Node's words (`BadDataException`).
fn bad(message: impl Into<String>) -> DbError {
    DbError::BadData(message.into())
}

/// Whether the caller may go past what everyone may: a person or an API key with Security
/// Admin, Project Admin or Project Owner, or a master admin; never OneUptime's own writes,
/// whatever they act for (`mayGoPastLimits`).
pub fn may_go_past_limits(props: &InteractionProps, project_id: &str) -> bool {
    if props.is_root {
        return false;
    }
    props.is_master_admin || holds_any_of(props, project_id, &SECURITY_BLOCK_ADMIN_PERMISSIONS)
}

/// The active block of `project_id` that covers `read` where it is to be enforced, if any: one of
/// the same value, else - for an address - the narrowest active range that holds it
/// (`findCoveringBlock`). Read as OneUptime: a block is in force whoever asks.
pub async fn find_covering_block_row(
    service: &PgService,
    project_id: &str,
    read: &IndicatorValue,
    reach: Reach,
    now: DateTime<Utc>,
) -> Result<Option<PgRow>, DbError> {
    let table = ou_db_pg::metadata::find_table("SecurityBlock")
        .ok_or_else(|| DbError::Database("Unknown table: SecurityBlock".to_string()))?;
    let root = InteractionProps::root();
    let select = select(&BLOCK_SELECT);
    // At most one at each reach.
    let same = object([
        ("projectId", json!(project_id)),
        ("state", json!(STATE_ACTIVE)),
        ("value", json!(read.value)),
    ]);
    let mut blocks = service
        .find_by(table, same, Some(&select), None, 0, 2, &root, false)
        .await?
        .rows;
    if read.block.is_some() {
        let ranges = object([
            ("projectId", json!(project_id)),
            ("state", json!(STATE_ACTIVE)),
            ("indicatorType", json!(IndicatorType::IpRange.as_str())),
        ]);
        let found = service
            .find_by(
                table,
                ranges,
                Some(&select),
                None,
                0,
                LIMIT_PER_PROJECT,
                &root,
                false,
            )
            .await?;
        blocks.extend(found.rows);
    }
    let in_force: Vec<PgRow> = blocks
        .into_iter()
        .filter(|block| is_in_force(text_of(block, "state"), expiry_of(block), now))
        .filter(|block| truthy_text_of(block, "value").is_some())
        .collect();
    let candidates: Vec<Candidate> = in_force
        .iter()
        .map(|block| Candidate {
            value: truthy_text_of(block, "value")
                .unwrap_or_default()
                .to_string(),
            reach: text_of(block, "reach").map(String::from),
        })
        .collect();
    Ok(find_covering(read, &candidates, reach).and_then(|index| in_force.get(index).cloned()))
}

/// A block readied for its write.
#[derive(Debug)]
struct Readied {
    project_id: String,
    read: IndicatorValue,
    action: Action,
    reach: Reach,
}

/// Readies a block for its write - its value as kept, its action, where it is enforced, its
/// end and its reason - or says why it is not to be written (`normalize`).
fn normalize(
    record: &mut PgRow,
    props: &InteractionProps,
    now: DateTime<Utc>,
) -> Result<Readied, String> {
    let project_id = id_of(record, "projectId").ok_or(NEEDS_A_PROJECT_MESSAGE)?;
    // Past the largest range only for a person or a key with Security Admin: OneUptime's own
    // writes keep to it, whatever they act for.
    let may = may_go_past_limits(props, &project_id);
    let read = checked_value(record.get("value").and_then(Value::as_str), may)?;
    record.insert("value".to_string(), json!(read.value));
    let action = match record.get("action") {
        None | Some(Value::Null) => Action::Block,
        Some(action) => action
            .as_str()
            .and_then(Action::from_name)
            .ok_or(CHOOSE_ACTION_MESSAGE)?,
    };
    record.insert("action".to_string(), json!(action.as_str()));
    let asked = match record.get("reach") {
        None | Some(Value::Null) => None,
        Some(reach) => Some(
            reach
                .as_str()
                .filter(|reach| Reach::is_reach(reach))
                .ok_or(CHOOSE_REACH_MESSAGE)?,
        ),
    };
    // An address where it was asked for, at the edge unless said; anything else everywhere.
    let reach = reach_of(Some(read.indicator_type.as_str()), asked);
    record.insert("reach".to_string(), json!(reach.as_str()));
    if let Some(problem) = action_problem(read.indicator_type, action, reach) {
        return Err(problem.to_string());
    }
    // Every block expires unless someone who may asks for one that does not.
    match record.get("expiresAt") {
        None => {
            let default = now + Duration::milliseconds(DEFAULT_DURATION_IN_MS);
            record.insert("expiresAt".to_string(), json!(date_text(default)));
        }
        Some(Value::Null) => {
            if !props.is_root && !may {
                return Err(UNTIL_LIFTED_TAKES_ADMIN_MESSAGE.to_string());
            }
        }
        Some(expires_at) => {
            let at = date_of(expires_at);
            if let Some(problem) = expiry_problem(at, now) {
                return Err(problem.to_string());
            }
            record.insert("expiresAt".to_string(), json!(at.map(date_text)));
        }
    }
    if let Some(reason) = record.get("reason").and_then(Value::as_str) {
        let reason = js::trim(reason).to_string();
        if js::length(&reason) > REASON_MAX_LENGTH {
            return Err(REASON_TOO_LONG_MESSAGE.to_string());
        }
        if reason.is_empty() {
            record.remove("reason");
        } else {
            record.insert("reason".to_string(), Value::String(reason));
        }
    }
    Ok(Readied {
        project_id,
        read,
        action,
        reach,
    })
}

/// Who makes the block: OneUptime's own writes say it themselves - a playbook, a policy,
/// OneUptime AI - an API key and a person are read from their props (`getSource`).
fn source_of(record: &PgRow, props: &InteractionProps) -> Source {
    if props.is_root {
        return text_of(record, "source")
            .and_then(Source::from_name)
            .unwrap_or(Source::Api);
    }
    if is_person(props) {
        Source::Person
    } else {
        Source::Api
    }
}

/// When a block read from the database ends: `None` for no end, `Some(None)` for one that
/// cannot be read.
fn expiry_of(row: &PgRow) -> Option<Option<DateTime<Utc>>> {
    row.get("expiresAt")
        .filter(|at| !js::is_falsy(Some(at)))
        .map(date_of)
}

impl SecurityBlockHooks {
    /// The value of the active block that covers a value where it is to be enforced, if any
    /// (`findCoveringBlock`).
    async fn find_covering_block(
        &self,
        ctx: HookContext<'_>,
        readied: &Readied,
        now: DateTime<Utc>,
    ) -> Result<Option<String>, DbError> {
        Ok(find_covering_block_row(
            ctx.service,
            &readied.project_id,
            &readied.read,
            readied.reach,
            now,
        )
        .await?
        .and_then(|block| truthy_text_of(&block, "value").map(str::to_string)))
    }

    /// Why a domain, a URL, a file - or an address everywhere - would be refused because
    /// nothing the project connected could hold it, or `None`. An address at the edge is kept
    /// whatever is connected; while a kind of place cannot be listed, nobody can tell, and the
    /// block is made (`checkHolders`).
    async fn check_holders(&self, ctx: HookContext<'_>, readied: &Readied) -> Option<String> {
        let kind = readied.read.indicator_type;
        if is_address_type(Some(kind.as_str())) && readied.reach == Reach::Edge {
            return None;
        }
        let found = self
            .targets
            .find_destinations(ctx, &readied.project_id)
            .await;
        let is_held = !found.failed_providers.is_empty()
            || found.destinations.iter().any(|destination| {
                is_for_destination(
                    destination.enforces_on_every_machine(),
                    Some(kind.as_str()),
                    Some(readied.reach.as_str()),
                ) && destination.supports(kind, readied.action, &readied.read.value)
            });
        if is_held {
            return None;
        }
        unheld_message(kind, readied.action, readied.reach).map(String::from)
    }

    /// What the block would meet: an active block that covers it already, a network by its ASN
    /// whose addresses OneUptime cannot check, a value that is protected or whose protection
    /// could not be read, or nothing connected that could hold it; `None` when there is none of
    /// them (`checkTargets`).
    async fn check_targets(
        &self,
        ctx: HookContext<'_>,
        readied: &Readied,
        props: &InteractionProps,
        acknowledges_unchecked_network: bool,
        now: DateTime<Utc>,
    ) -> Result<Option<String>, DbError> {
        let value = &readied.read.value;
        if let Some(by) = self.find_covering_block(ctx, readied, now).await? {
            return Ok(Some(already_blocked_message(value, &by)));
        }
        // A network by its ASN: no list says which addresses it holds, so only a person who
        // said they know that blocks it, and never through a direct API create.
        if readied.read.indicator_type == IndicatorType::Asn && !acknowledges_unchecked_network {
            return Ok(Some(asn_unchecked_message(value)));
        }
        let protection = self
            .targets
            .find_protection(ctx, &readied.project_id, &readied.read, props)
            .await;
        Ok(match protection {
            ProtectionCheck::Protected { message } => Some(message),
            // What would protect it could not be read: fail toward a person.
            ProtectionCheck::Unread => Some(check_failed_message(value)),
            ProtectionCheck::Clear => self.check_holders(ctx, readied).await,
        })
    }
}

/// What one update did to its rows, for its timeline lines once it is written
/// (`UpdateCarry`).
#[derive(Debug)]
struct UpdateCarry {
    rows: Vec<PgRow>,
    is_lift: bool,
    /// The end the update moves its blocks to, when it moves it: `None` inside for none.
    expires_at: Option<Option<DateTime<Utc>>>,
    lift_reason: Option<String>,
    user_id: Option<String>,
}

#[async_trait]
impl ModelHooks for SecurityBlockHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let now = now();
        let readied = normalize(&mut create_by.data, &create_by.props, now).map_err(bad)?;
        let acknowledges_unchecked_network = !create_by.props.is_root
            && create_by
                .misc_data_props
                .get(ACKNOWLEDGES_UNCHECKED_NETWORK_KEY)
                == Some(&Value::Bool(true))
            && may_go_past_limits(&create_by.props, &readied.project_id);
        if let Some(refusal) = self
            .check_targets(
                ctx,
                &readied,
                &create_by.props,
                acknowledges_unchecked_network,
                now,
            )
            .await?
        {
            return Err(bad(refusal));
        }
        Ok(OnCreate::new(create_by))
    }

    /// What OneUptime records of the block itself, which no caller writes: the kind of value
    /// it holds and who or what made it; a new block is `Active`.
    async fn on_create_permitted(
        &self,
        _ctx: HookContext<'_>,
        on_create: &mut OnCreate,
    ) -> Result<(), DbError> {
        let source = source_of(&on_create.create_by.data, &on_create.create_by.props);
        let record = &mut on_create.create_by.data;
        let read = record
            .get("value")
            .and_then(Value::as_str)
            .and_then(read_indicator);
        if let Some(read) = read {
            record.insert(
                "indicatorType".to_string(),
                json!(read.indicator_type.as_str()),
            );
        }
        record.insert("source".to_string(), json!(source.as_str()));
        record.insert("state".to_string(), json!(STATE_ACTIVE));
        Ok(())
    }

    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        let data = &on_create.create_by.data;
        let project_id = id_of(&created, "projectId").or(id_of(data, "projectId"));
        if let Some(project_id) = project_id {
            // The case, whichever name the create gave it by.
            let case = relation_id::read_consistent(&created, &CASE_KEYS, "Case")?.map_or_else(
                || relation_id::read_consistent(data, &CASE_KEYS, "Case"),
                |case| Ok(Some(case)),
            )?;
            if let Some(case) = case {
                let found = self.targets.find_destinations(ctx, &project_id).await;
                let source = text_of(data, "source")
                    .and_then(Source::from_name)
                    .unwrap_or(Source::Person);
                let indicator_type = truthy_text_of(data, "indicatorType").unwrap_or("IpAddress");
                let reach = truthy_text_of(data, "reach").unwrap_or(Reach::Edge.as_str());
                // Whether anything is asked to hold this block: a destination of its reach.
                let has_destinations = !found.failed_providers.is_empty()
                    || found.destinations.iter().any(|destination| {
                        is_for_destination(
                            destination.enforces_on_every_machine(),
                            Some(indicator_type),
                            Some(reach),
                        )
                    });
                let policy_name = if on_create.create_by.props.is_root {
                    on_create
                        .create_by
                        .misc_data_props
                        .get(POLICY_NAME_KEY)
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|name| !name.is_empty())
                } else {
                    None
                };
                let markdown = block_added_markdown(&BlockAdded {
                    value: text_of(data, "value").unwrap_or_default(),
                    indicator_type,
                    action: text_of(data, "action")
                        .and_then(Action::from_name)
                        .unwrap_or(Action::Block),
                    reach: if reach == Reach::Everywhere.as_str() {
                        Reach::Everywhere
                    } else {
                        Reach::Edge
                    },
                    source,
                    created_at: created
                        .get("createdAt")
                        .and_then(date_of)
                        .unwrap_or_else(now),
                    expires_at: data.get("expiresAt").and_then(date_of),
                    reason: text_of(data, "reason"),
                    has_destinations,
                    policy_name,
                });
                let props = &on_create.create_by.props;
                let line = TimelineLine {
                    project_id: &project_id,
                    security_case_id: Some(&case),
                    markdown: &markdown,
                    color: COLOR_ADDED,
                    user_id: props
                        .user_id
                        .as_deref()
                        .filter(|_| source == Source::Person),
                    posted_at: None,
                };
                self.write_line(ctx, &line).await;
            }
            self.queue_reconcile(&project_id).await;
        }
        Ok(created)
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let now = now();
        let data = &mut update_by.data;
        if data.contains_key("value") || data.contains_key("indicatorType") {
            return Err(bad(VALUE_NEVER_CHANGES_MESSAGE));
        }
        if data.contains_key("action") {
            return Err(bad(ACTION_NEVER_CHANGES_MESSAGE));
        }
        if data.contains_key("reach") {
            return Err(bad(REACH_NEVER_CHANGES_MESSAGE));
        }
        let is_lift = data.contains_key("state");
        if is_lift && text_of(data, "state") != Some(STATE_LIFTED) {
            return Err(bad(LIFT_ONLY_MESSAGE));
        }
        let expires_at = match data.get("expiresAt") {
            None => None,
            Some(Value::Null) => Some(None),
            Some(given) => {
                let at = date_of(given);
                if let Some(problem) = expiry_problem(at, now) {
                    return Err(bad(problem));
                }
                data.insert("expiresAt".to_string(), json!(at.map(date_text)));
                Some(at)
            }
        };
        for column in ["reason", "liftReason"] {
            if let Some(text) = data.get(column).and_then(Value::as_str) {
                let text = js::trim(text).to_string();
                if js::length(&text) > REASON_MAX_LENGTH {
                    return Err(bad(REASON_TOO_LONG_MESSAGE));
                }
                let kept = Some(text).filter(|text| !text.is_empty());
                data.insert(column.to_string(), json!(kept));
            }
        }
        let lift_reason = text_of(data, "liftReason").map(String::from);
        let rows = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select(&BLOCK_SELECT))
            .await?;
        let props = &update_by.props;
        for row in &rows {
            // An ended block stays as it ended: lifting it again or moving its end changes
            // nothing true.
            if (is_lift || expires_at.is_some()) && text_of(row, "state") != Some(STATE_ACTIVE) {
                return Err(bad(not_active_message(
                    text_of(row, "value").unwrap_or_default(),
                    truthy_text_of(row, "state").unwrap_or(STATE_LIFTED),
                )));
            }
            // Kept until someone lifts it: only a Security Admin says so.
            let keeps_until_lifted = expires_at == Some(None)
                && !props.is_root
                && id_of(row, "projectId")
                    .is_some_and(|project| !may_go_past_limits(props, &project));
            if keeps_until_lifted {
                return Err(bad(UNTIL_LIFTED_TAKES_ADMIN_MESSAGE));
            }
        }
        let carry = UpdateCarry {
            rows,
            is_lift,
            expires_at,
            lift_reason,
            user_id: person_of(props).map(String::from),
        };
        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(carry),
        ))
    }

    /// A lift records when, and by whom: a person, or nobody for OneUptime's own lift and an
    /// API key's.
    async fn on_update_permitted(
        &self,
        _ctx: HookContext<'_>,
        update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        if text_of(&update_by.data, "state") != Some(STATE_LIFTED) {
            return Ok(());
        }
        let person = person_of(&update_by.props).map(String::from);
        let data = &mut update_by.data;
        data.insert("liftedAt".to_string(), json!(date_text(now())));
        // By its id column, so no other name of it is left to be stored instead.
        relation_id::stamp(data, &["liftedByUserId", "liftedByUser"], person.as_deref());
        Ok(())
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        _updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        if let Some(carry) = on_update.carry_forward.get::<UpdateCarry>() {
            if !carry.is_lift && carry.expires_at.is_none() {
                return Ok(());
            }
            let now = now();
            let mut projects: Vec<String> = Vec::new();
            let rows = carry
                .rows
                .iter()
                .filter_map(|row| Some((row, id_of(row, "projectId")?)));
            for (row, project_id) in rows {
                if !projects.contains(&project_id) {
                    projects.push(project_id.clone());
                }
                let value = text_of(row, "value").unwrap_or_default();
                let (markdown, color) = if carry.is_lift {
                    let by_person = carry.user_id.is_some();
                    let reason = carry.lift_reason.as_deref();
                    (block_lifted_markdown(value, by_person, reason), COLOR_ENDED)
                } else {
                    let until = carry.expires_at.flatten();
                    (block_extended_markdown(value, now, until), COLOR_ADDED)
                };
                let case = id_of(row, "securityCaseId");
                let line = TimelineLine {
                    project_id: &project_id,
                    security_case_id: case.as_deref(),
                    markdown: &markdown,
                    color,
                    user_id: carry.user_id.as_deref(),
                    posted_at: None,
                };
                self.write_line(ctx, &line).await;
            }
            for project_id in &projects {
                self.queue_reconcile(project_id).await;
            }
        }
        Ok(())
    }

    /// A block is never deleted: it is lifted, and its record is how a case and the next block
    /// of the address say it was blocked before. A project's deletion removes them with it.
    async fn on_before_delete(
        &self,
        _ctx: HookContext<'_>,
        delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        if !delete_by.props.is_root {
            return Err(bad(NOT_DELETABLE_MESSAGE));
        }
        Ok(OnDelete::new(delete_by))
    }
}
