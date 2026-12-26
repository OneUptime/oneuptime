//! `IncidentEpisode`, `AlertEpisode`, and episode state timeline hooks.

use super::*;
use std::collections::HashMap;

mod timelines;

pub(super) use timelines::{
    timeline_on_before_delete, timeline_on_delete_success, EpisodeTimelineHooks, StateRemoved,
    TimelineDeleteSpec, SCHEDULED_MAINTENANCE_DELETE_SPEC,
};
/// The two episode record kinds (`IncidentEpisode`, `AlertEpisode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum EpisodeRecord {
    Incident,
    Alert,
}

impl EpisodeRecord {
    pub(super) const fn names(self) -> &'static EpisodeNames {
        match self {
            Self::Incident => &INCIDENT_EPISODE,
            Self::Alert => &ALERT_EPISODE,
        }
    }

    /// The episode as its channels know it.
    fn workspace(self, project_id: &str, episode_id: &str) -> WorkspaceRecord {
        let kind = match self {
            Self::Incident => WorkspaceEventType::IncidentEpisode,
            Self::Alert => WorkspaceEventType::AlertEpisode,
        };
        WorkspaceRecord::new(project_id, kind, episode_id)
    }

    /// Its current state, as an update writes it.
    const fn state_written_by_update(self) -> &'static StateWrittenByUpdate {
        match self {
            Self::Incident => &INCIDENT_EPISODE_STATE,
            Self::Alert => &ALERT_EPISODE_STATE,
        }
    }
}

#[derive(Debug)]
pub(super) struct EpisodeNames {
    pub(super) table: &'static str,
    /// The kind of record it holds.
    member_type: WorkspaceEventType,
    noun: &'static str,
    service: &'static str,
    state_keys: [&'static str; 2],
    state_title: &'static str,
    state_table: &'static str,
    invalid_state_message: &'static str,
    no_created_state_message: &'static str,
    pub(super) timeline_table: &'static str,
    record_column: &'static str,
    timeline_state_keys: [&'static str; 2],
    kind: StateTimelineRecordKind,
    triggered_kind: TriggeredRecordKind,
    owner_user_table: &'static str,
    owner_team_table: &'static str,
    counter_column: &'static str,
    starts_at_column: &'static str,
    prefix_column: &'static str,
    ids_to_add_key: &'static str,
    member_table: &'static str,
    member_record_table: &'static str,
    member_record_column: &'static str,
    severity_keys: [&'static str; 2],
    severity_title: &'static str,
    count_column: &'static str,
    /// When its last alert or incident was added.
    last_added_column: &'static str,
    owners_notified_column: &'static str,
    limit_column: &'static str,
    number_column: &'static str,
    number_with_prefix_column: &'static str,
    member_singular: &'static str,
    member_plural: &'static str,
    member_singular_title: &'static str,
    single_membership_rule: &'static str,
    member_privacy_kind: PrivateRecordKind,
}

const MAX_RECORDS_NAMED_IN_REFUSAL: usize = 10;

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct EpisodeCreateCarry {
    member_ids: Vec<String>,
}

impl EpisodeNames {
    const fn owner_picks(&self) -> OwnerPicks<'static> {
        OwnerPicks {
            owner_user_table: self.owner_user_table,
            owner_team_table: self.owner_team_table,
            record_column: self.record_column,
        }
    }

    const fn delete_spec(&self) -> TimelineDeleteSpec {
        TimelineDeleteSpec {
            timeline_table: self.timeline_table,
            record_column: self.record_column,
            state_column: self.timeline_state_keys[0],
            parent_table: self.table,
            parent_state_column: self.state_keys[0],
            state_table: Some(self.state_table),
            kind: self.kind,
            updates_resolved_at: true,
        }
    }
}

pub(super) const INCIDENT_EPISODE: EpisodeNames = EpisodeNames {
    table: "IncidentEpisode",
    member_type: WorkspaceEventType::Incident,
    noun: "incident episode",
    service: "IncidentEpisodeService",
    state_keys: ["currentIncidentStateId", "currentIncidentState"],
    state_title: "Incident State",
    state_table: "IncidentState",
    invalid_state_message: INVALID_INCIDENT_STATE_MESSAGE,
    no_created_state_message: "Created incident state not found for this project. Please add created incident state from settings.",
    timeline_table: "IncidentEpisodeStateTimeline",
    record_column: "incidentEpisodeId",
    timeline_state_keys: ["incidentStateId", "incidentState"],
    kind: StateTimelineRecordKind::IncidentEpisode,
    triggered_kind: TriggeredRecordKind::IncidentEpisode,
    owner_user_table: "IncidentEpisodeOwnerUser",
    owner_team_table: "IncidentEpisodeOwnerTeam",
    counter_column: "incidentEpisodeCounter",
    starts_at_column: "incidentEpisodeNumbersStartAt",
    prefix_column: "incidentEpisodeNumberPrefix",
    ids_to_add_key: "incidentIdsToAdd",
    member_table: "IncidentEpisodeMember",
    member_record_table: "Incident",
    member_record_column: "incidentId",
    severity_keys: ["incidentSeverityId", "incidentSeverity"],
    severity_title: "Incident Severity",
    count_column: "incidentCount",
    last_added_column: "lastIncidentAddedAt",
    owners_notified_column: "isOwnerNotifiedOfIncidentAdded",
    limit_column: "limitIncidentsToOneEpisode",
    number_column: "incidentNumber",
    number_with_prefix_column: "incidentNumberWithPrefix",
    member_singular: "incident",
    member_plural: "incidents",
    member_singular_title: "Incident",
    single_membership_rule: "an incident can be in only one episode in this project",
    member_privacy_kind: PRIV_INCIDENT,
};

pub(super) const ALERT_EPISODE: EpisodeNames = EpisodeNames {
    table: "AlertEpisode",
    member_type: WorkspaceEventType::Alert,
    noun: "alert episode",
    service: "AlertEpisodeService",
    state_keys: ["currentAlertStateId", "currentAlertState"],
    state_title: "Alert State",
    state_table: "AlertState",
    invalid_state_message: "Invalid alert state provided. The state does not exist or does not belong to this project.",
    no_created_state_message: "Created alert state not found for this project. Please add created alert state from settings.",
    timeline_table: "AlertEpisodeStateTimeline",
    record_column: "alertEpisodeId",
    timeline_state_keys: ["alertStateId", "alertState"],
    kind: StateTimelineRecordKind::AlertEpisode,
    triggered_kind: TriggeredRecordKind::AlertEpisode,
    owner_user_table: "AlertEpisodeOwnerUser",
    owner_team_table: "AlertEpisodeOwnerTeam",
    counter_column: "alertEpisodeCounter",
    starts_at_column: "alertEpisodeNumbersStartAt",
    prefix_column: "alertEpisodeNumberPrefix",
    ids_to_add_key: "alertIdsToAdd",
    member_table: "AlertEpisodeMember",
    member_record_table: "Alert",
    member_record_column: "alertId",
    severity_keys: ["alertSeverityId", "alertSeverity"],
    severity_title: "Alert Severity",
    count_column: "alertCount",
    last_added_column: "lastAlertAddedAt",
    owners_notified_column: "isOwnerNotifiedOfAlertAdded",
    limit_column: "limitAlertsToOneEpisode",
    number_column: "alertNumber",
    number_with_prefix_column: "alertNumberWithPrefix",
    member_singular: "alert",
    member_plural: "alerts",
    member_singular_title: "Alert",
    single_membership_rule: "an alert can be in only one episode in this project",
    member_privacy_kind: PRIV_ALERT,
};

/// Parses `miscDataProps.incidentIdsToAdd` / `miscDataProps.alertIdsToAdd` with exact Node
/// `EpisodeMembersAdd.parseIds` validation rules.
fn parse_ids_to_add(value: &Value, names: &EpisodeNames) -> Result<Vec<String>, DbError> {
    let key = names.ids_to_add_key;
    let singular = names.member_singular;
    let plural = names.member_plural;
    let items = value
        .as_array()
        .ok_or_else(|| DbError::BadData(format!("{key} must be an array of {singular} IDs.")))?;
    let invalid = format!("{key} must only contain {singular} IDs.");
    let mut seen = HashSet::new();
    let mut ids = Vec::new();
    for item in items {
        let raw = item
            .as_str()
            .or_else(|| {
                let obj = item.as_object()?;
                if obj.get("_type").and_then(Value::as_str) == Some("ObjectID") {
                    obj.get("value").and_then(Value::as_str)
                } else {
                    None
                }
            })
            .ok_or_else(|| DbError::BadData(invalid.clone()))?;
        let parsed = Uuid::parse_str(raw.trim())
            .map_err(|_| DbError::BadData(invalid.clone()))?
            .to_string();
        if seen.insert(parsed.clone()) {
            ids.push(parsed);
        }
    }
    if ids.is_empty() {
        return Err(DbError::BadData(format!(
            "Please select at least one {singular} to add to the episode."
        )));
    }
    if ids.len() > MAX_EPISODE_MEMBERS_PER_ADD {
        return Err(DbError::BadData(format!(
            "You can add at most {MAX_EPISODE_MEMBERS_PER_ADD} {plural} to an episode at a time. {} were selected.",
            ids.len()
        )));
    }
    Ok(ids)
}

/// Formats Node's `EpisodeSingleMembership.getNewEpisodeRefusal`.
fn format_new_episode_single_membership_refusal(
    names: &EpisodeNames,
    record_labels: &[Option<String>],
) -> String {
    let count = record_labels.len();
    let labels: Vec<&str> = record_labels.iter().filter_map(Option::as_deref).collect();
    if count <= 1 {
        let subject = match labels.first() {
            Some(label) => format!("{} {label}", names.member_singular_title),
            None => format!("One of the {}", names.member_plural),
        };
        return format!(
            "{subject} is already in an episode, and {}. Leave it out, or remove it from its episode first.",
            names.single_membership_rule
        );
    }
    let subject = if labels.len() == count {
        let named = &labels[..labels.len().min(MAX_RECORDS_NAMED_IN_REFUSAL)];
        let rest = labels.len() - named.len();
        if rest > 0 {
            let noun = if rest == 1 {
                names.member_singular
            } else {
                names.member_plural
            };
            format!("{} and {rest} more {noun}", named.join(", "))
        } else if named.len() <= 1 {
            named.first().copied().unwrap_or_default().to_string()
        } else {
            format!(
                "{} and {}",
                named[..named.len() - 1].join(", "),
                named[named.len() - 1]
            )
        }
    } else {
        format!("{count} of the {}", names.member_plural)
    };
    format!(
        "{subject} are already in an episode, and {}. Leave them out, or remove them from their episodes first.",
        names.single_membership_rule
    )
}

fn record_label_from_row(row: &PgRow, names: &EpisodeNames) -> Option<String> {
    if let Some(prefixed) = row
        .get(names.number_with_prefix_column)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return Some(prefixed.to_string());
    }
    row.get(names.number_column)
        .and_then(Value::as_i64)
        .map(|n| format!("#{n}"))
}

/// Validates `miscDataProps.incidentIdsToAdd` / `alertIdsToAdd` before episode creation
/// (matching Node's `IncidentEpisodeMemberService.validateIncidentsForNewEpisode` /
/// `AlertEpisodeMemberService.validateAlertsForNewEpisode`), returning the deduplicated IDs and
/// optional most severe severity ID among them.
async fn validate_members_for_new_episode(
    ctx: HookContext<'_>,
    postgres: Option<&PgPool>,
    episode: EpisodeRecord,
    project_id: &str,
    ids_raw: &Value,
    episode_data: &PgRow,
    props: &InteractionProps,
) -> Result<(Vec<String>, Option<Uuid>), DbError> {
    let names = episode.names();
    let ids = parse_ids_to_add(ids_raw, names)?;
    let member_table = find_table(names.member_table)
        .ok_or_else(|| DbError::Database(format!("No table is named {}.", names.member_table)))?;
    let record_table = find_table(names.member_record_table).ok_or_else(|| {
        DbError::Database(format!("No table is named {}.", names.member_record_table))
    })?;

    // 1. Check caller has create permission on IncidentEpisodeMember / AlertEpisodeMember.
    let pending_ep_id = Uuid::new_v4();
    if !props.is_root {
        let mut perm_probe = PgRow::new();
        perm_probe.insert(
            "projectId".to_string(),
            Value::String(project_id.to_string()),
        );
        perm_probe.insert(
            names.record_column.to_string(),
            Value::String(pending_ep_id.to_string()),
        );
        perm_probe.insert(
            names.member_record_column.to_string(),
            Value::String(ids[0].clone()),
        );
        perm_probe.insert(
            "addedBy".to_string(),
            Value::String(if props.user_id.is_some() {
                "manual".to_string()
            } else {
                "api".to_string()
            }),
        );
        ctx.service
            .rbac()
            .check_create_permission(member_table, &perm_probe, props, Vec::new())?;
    }

    // 2. Read requested incidents/alerts as the caller (enforces project scoping, privacy, labels, ownership).
    let mut query = Map::new();
    query.insert(
        "_id".to_string(),
        json!({ "_type": "Includes", "value": ids }),
    );
    query.insert(
        "projectId".to_string(),
        Value::String(project_id.to_string()),
    );
    let mut select = Map::new();
    for col in [
        "_id",
        names.severity_keys[0],
        names.number_column,
        names.number_with_prefix_column,
        "isPrivate",
    ] {
        select.insert(col.to_string(), Value::Bool(true));
    }
    let found = match ctx
        .service
        .find_by(
            record_table,
            query,
            Some(&select),
            None,
            0,
            1000,
            props,
            false,
        )
        .await
    {
        Ok(res) => res.rows,
        Err(DbError::NotAuthorized(_)) => Vec::new(),
        Err(err) => return Err(err),
    };

    let mut row_by_id: std::collections::HashMap<String, PgRow> =
        std::collections::HashMap::with_capacity(found.len());
    for row in found {
        let id = id_of(&row, "_id").to_ascii_lowercase();
        if !id.is_empty() {
            row_by_id.insert(id, row);
        }
    }
    let all_visible = ids
        .iter()
        .all(|id| row_by_id.contains_key(&id.to_ascii_lowercase()));
    if !all_visible {
        return Err(DbError::BadData(format!(
            "Some of the {} to add to the episode do not exist in this project, or you do not have access to them.",
            names.member_plural
        )));
    }

    // 3. Check private-record write reach & create scope against the pending episode.
    if !props.is_root && !props.is_master_admin {
        let mut unreachable_private = false;
        for id in &ids {
            let key = id.to_ascii_lowercase();
            let is_private = row_by_id
                .get(&key)
                .and_then(|r| to_stored_boolean(r.get("isPrivate")))
                .unwrap_or(false);
            if is_private {
                if let Ok(rec_uuid) = Uuid::parse_str(id) {
                    let reached = ctx
                        .service
                        .private_record_reached(
                            member_table,
                            DatabaseRequestType::Create,
                            rec_uuid,
                            names.member_privacy_kind,
                            props,
                        )
                        .await?;
                    if !reached {
                        unreachable_private = true;
                        break;
                    }
                }
            }
        }
        if unreachable_private {
            return Err(DbError::NotAuthorized(format!(
                "Some of the {} to add to the episode are private, and none of the teams of yours that own them may add them to an episode.",
                names.member_plural
            )));
        }

        let label_ids = ctx
            .table
            .access_control_column
            .and_then(|col| episode_data.get(col))
            .map(resolve_reference_ids)
            .unwrap_or_default();
        let pending = PendingRecord {
            table_name: ctx.table.table_name,
            id: pending_ep_id,
            label_ids: label_ids
                .iter()
                .filter_map(|id| Uuid::parse_str(id).ok())
                .collect(),
            owned_by_creator: props.user_id.is_some()
                && OwnerTableRegistry::has_owner_tables(ctx.table.table_name),
        };
        for id in &ids {
            let mut probe = PgRow::new();
            probe.insert(
                "projectId".to_string(),
                Value::String(project_id.to_string()),
            );
            probe.insert(
                names.record_column.to_string(),
                Value::String(pending_ep_id.to_string()),
            );
            probe.insert(
                names.member_record_column.to_string(),
                Value::String(id.clone()),
            );
            ctx.service
                .check_create_scope_of(member_table, &probe, props, Some(&pending))
                .await?;
        }
    }

    // 4. Enforce single-episode membership if enabled on the project.
    let id_uuids: Vec<Uuid> = ids
        .iter()
        .filter_map(|id| Uuid::parse_str(id).ok())
        .collect();
    if let (Some(pool), Ok(proj_uuid)) = (postgres, Uuid::parse_str(project_id)) {
        let limit_one: bool = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT COALESCE("{limit_col}", FALSE)
               FROM "Project"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            limit_col = names.limit_column
        )))
        .bind(proj_uuid)
        .fetch_optional(pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?
        .unwrap_or(false);
        if limit_one && !id_uuids.is_empty() {
            let held: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                r#"SELECT DISTINCT "{rec_col}"
                   FROM "{member_table}"
                   WHERE "projectId" = $1
                     AND "{rec_col}" = ANY($2::uuid[])
                     AND "deletedAt" IS NULL"#,
                rec_col = names.member_record_column,
                member_table = names.member_table,
            )))
            .bind(proj_uuid)
            .bind(&id_uuids)
            .fetch_all(pool)
            .await
            .map_err(|e| DbError::Database(e.to_string()))?;
            if !held.is_empty() {
                let held_set: HashSet<String> = held
                    .into_iter()
                    .map(|u| u.to_string().to_ascii_lowercase())
                    .collect();
                let labels: Vec<Option<String>> = ids
                    .iter()
                    .filter(|id| held_set.contains(&id.to_ascii_lowercase()))
                    .map(|id| {
                        row_by_id
                            .get(&id.to_ascii_lowercase())
                            .and_then(|row| record_label_from_row(row, names))
                    })
                    .collect();
                return Err(DbError::BadData(
                    format_new_episode_single_membership_refusal(names, &labels),
                ));
            }
        }

        // 5. Find most severe severity among validated members.
        let most_severe =
            most_severe_severity_of_records(pool, episode == EpisodeRecord::Incident, &id_uuids)
                .await?;
        return Ok((ids, most_severe));
    }

    Ok((ids, None))
}

/// An incident episode's or alert episode's own record (`IncidentEpisodeService`,
/// `AlertEpisodeService`): defaults starting state & episode number, records initial state
/// timeline, adds picked owners, and schedules real on-call policy executions (`#14413`).
pub(super) struct EpisodeHooks {
    pub(super) episode: EpisodeRecord,
    pub(super) postgres: Option<PgPool>,
    pub(super) feeds: RecordFeeds,
    pub(super) cache: Option<Arc<dyn CacheBackend>>,
    /// What pages the first level of the on-call runs an episode starts.
    pub(super) run_starter: RunStarterRelay,
}

impl EpisodeHooks {
    /// Counts an episode just created, which notifies people, for whoever runs OneUptime
    /// (`recordTrigger`): a grouping rule opens most of them, a person the rest.
    fn count_trigger(&self, created: &PgRow, create_by: &CreateBy) {
        let is_by_hand = to_stored_boolean(
            created
                .get("isManuallyCreated")
                .or_else(|| create_by.data.get("isManuallyCreated")),
        )
        .unwrap_or(false);
        notification::count_trigger(
            match self.episode {
                EpisodeRecord::Incident => TriggerType::IncidentEpisode,
                EpisodeRecord::Alert => TriggerType::AlertEpisode,
            },
            !is_by_hand,
            None,
        );
    }

    /// Says on a founding member's record which episode it is in, where the server that added it
    /// stopped before it did.
    async fn name_episode_on_member(
        &self,
        ctx: HookContext<'_>,
        episode: &WorkspaceRecord,
        member_id: &str,
        create_by: &CreateBy,
    ) {
        let (Ok(member), Ok(episode_id)) =
            (Uuid::parse_str(member_id), Uuid::parse_str(&episode.id))
        else {
            return;
        };
        let named = update_record_episode_pointer_via_service(
            ctx.service,
            self.episode == EpisodeRecord::Incident,
            &episode.project_id,
            member,
            Some(episode_id),
            &create_by.props,
        );
        or_logged(
            named.await,
            (),
            "Naming the episode on a founding member failed",
        );
    }
}

/// The records an episode has by now, for a create that goes on after its server stopped, and
/// whether each says that this is its episode.
async fn members_of_episode(
    ctx: HookContext<'_>,
    names: &EpisodeNames,
    episode_id: &str,
) -> Result<HashMap<String, bool>, DbError> {
    let of_episode = object([(names.record_column, json!(episode_id))]);
    let members = read(
        ctx,
        names.member_table,
        of_episode.clone(),
        &[names.member_record_column],
        None,
    )
    .await?;
    let saying_so = read(ctx, names.member_record_table, of_episode, &["_id"], None).await?;
    let saying_so: HashSet<String> = saying_so
        .iter()
        .map(|record| id_of(record, "_id").to_ascii_lowercase())
        .collect();
    Ok(members
        .iter()
        .map(|member| id_of(member, names.member_record_column).to_ascii_lowercase())
        .map(|id| {
            let says_so = saying_so.contains(&id);
            (id, says_so)
        })
        .collect())
}

#[async_trait]
impl ModelHooks for EpisodeHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let names = self.episode.names();
        let props = &create_by.props;
        let project = props
            .tenant_id
            .clone()
            .or_else(|| create_by.data.get("projectId").and_then(read_id));
        let project_id = match project {
            Some(project) if props.is_root || props.tenant_id.is_some() => project,
            _ => return refuse(format!("ProjectId required to create {}.", names.noun)),
        };

        let data = &mut create_by.data;
        if !is_set(data, names.last_added_column) {
            data.insert(names.last_added_column.to_string(), json!(now_text()));
        }
        if self.episode == EpisodeRecord::Incident {
            let is_private = data.get("isPrivate").filter(|value| !value.is_null());
            if is_private.is_some_and(|value| to_stored_boolean(Some(value)) != Some(false)) {
                data.insert("isVisibleOnStatusPage".to_string(), json!(false));
                data.insert(
                    NOTIFIES_SUBSCRIBERS_ON_EPISODE_CREATE.to_string(),
                    json!(false),
                );
            }
            if !is_set(data, "declaredAt") {
                data.insert("declaredAt".to_string(), json!(now_text()));
            }
            decide_subscribers(
                data,
                NOTIFIES_SUBSCRIBERS_ON_EPISODE_CREATE,
                "subscriberNotificationStatusOnEpisodeCreated",
                SUBSCRIBERS_SKIPPED_ON_EPISODE_CREATE_MESSAGE,
            );
        }

        // Validate `miscDataProps.incidentIdsToAdd` / `alertIdsToAdd` before taking an episode
        // number (`IncidentEpisodeService.onBeforeCreate` / `AlertEpisodeService.onBeforeCreate`).
        // If no severity was supplied, default from the most severe founding member.
        let mut member_ids_to_add = Vec::new();
        if let Some(ids_raw) = create_by
            .misc_data_props
            .get(names.ids_to_add_key)
            .filter(|v| !v.is_null())
            .cloned()
        {
            let (validated_ids, most_severe_sev) = validate_members_for_new_episode(
                ctx,
                self.postgres.as_ref(),
                self.episode,
                &project_id,
                &ids_raw,
                &create_by.data,
                &create_by.props,
            )
            .await?;
            member_ids_to_add = validated_ids;
            if let Some(sev_id) = most_severe_sev {
                if read_consistent(&create_by.data, &names.severity_keys, names.severity_title)?
                    .is_none()
                {
                    stamp(
                        &mut create_by.data,
                        &names.severity_keys,
                        Some(&sev_id.to_string()),
                    );
                }
            }
        }

        let data = &mut create_by.data;
        let picked = read_consistent(data, &names.state_keys, names.state_title)?;
        let state_id = match picked {
            Some(picked) => {
                let states = project_states_for_table(ctx, names.state_table, &project_id).await?;
                if starting_stage(&states, &picked).is_none() {
                    return refuse(names.invalid_state_message);
                }
                picked
            }
            None => {
                created_state_id_for_table(
                    ctx,
                    names.state_table,
                    names.no_created_state_message,
                    &project_id,
                )
                .await?
            }
        };

        check_owners_picked_on_create(
            ctx,
            names.owner_picks(),
            &create_by.data,
            &create_by.misc_data_props,
            &create_by.props,
        )
        .await?;

        stamp(&mut create_by.data, &names.state_keys, Some(&state_id));

        if !is_set(&create_by.data, "episodeNumber") && self.postgres.is_some() {
            let (number, prefix) = take_next_number_for_columns(
                self.postgres.as_ref(),
                names.counter_column,
                names.starts_at_column,
                names.prefix_column,
                &project_id,
            )
            .await?;
            create_by
                .data
                .insert("episodeNumber".to_string(), json!(number));
            create_by.data.insert(
                "episodeNumberWithPrefix".to_string(),
                json!(NumberPrefixUtil::format_number(prefix.as_deref(), number)),
            );
        }

        if member_ids_to_add.is_empty() {
            Ok(OnCreate::new(create_by))
        } else {
            Ok(OnCreate::with_carry_forward(
                create_by,
                CarryForward::new(EpisodeCreateCarry {
                    member_ids: member_ids_to_add,
                }),
            ))
        }
    }

    /// The episode's follow-up job goes with it, in one write, and goes on with the create should
    /// this server stop.
    async fn on_create_permitted(
        &self,
        _ctx: HookContext<'_>,
        on_create: &mut OnCreate,
    ) -> Result<(), DbError> {
        let carried = on_create.carry_forward.get::<EpisodeCreateCarry>();
        let handed_on = carried.map_or(Value::Null, |members| json!(members));
        let kind = self.episode.workspace("", "").event_type;
        queue_follow_up_with_record(on_create, kind, handed_on);
        Ok(())
    }

    /// In a create that goes on after its server stopped, each step does what is left of it.
    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        mut created: PgRow,
    ) -> Result<PgRow, DbError> {
        let names = self.episode.names();
        let carried_member_ids = on_create
            .take_handed_on::<EpisodeCreateCarry>()
            .map(|carried| carried.member_ids)
            .unwrap_or_default();
        let is_resumed = on_create.resumed.is_some();
        let create_by = &on_create.create_by;
        let record_id = id_of(&created, "_id");
        let project_id = id_of(&created, "projectId");
        if !is_resumed {
            self.count_trigger(&created, create_by);
        }
        let record = self.episode.workspace(&project_id, &record_id);
        // What the create says about the episode waits for its Created message in its channels.
        let kept = record_follow_up::keep(self.postgres.as_ref(), &record);

        // The project's privacy rules first (`IncidentEpisodePrivacyRuleEngineService`,
        // `AlertEpisodePrivacyRuleEngineService`).
        let kinds = match self.episode {
            EpisodeRecord::Incident => (
                FeedRecordKind::IncidentEpisode,
                RuleRecordKind::IncidentEpisode,
            ),
            EpisodeRecord::Alert => (FeedRecordKind::AlertEpisode, RuleRecordKind::AlertEpisode),
        };
        apply_privacy_rules_on_create(
            ctx,
            self.postgres.as_ref(),
            kinds,
            &mut created,
            &create_by.props,
        )
        .await;

        // Add founding members (`miscDataProps.incidentIdsToAdd` / `alertIdsToAdd`) once the
        // episode exists and its privacy rules have settled (`addIncidentsCreatedWith` /
        // `addAlertsCreatedWith`). Each founding member is marked already owner-notified so the
        // episode-created notification is not duplicated.
        let creating_user_id: Option<String> = if create_by.props.is_root {
            created
                .get("createdByUserId")
                .and_then(Value::as_str)
                .map(str::to_string)
        } else {
            create_by.props.user_id.clone()
        };
        let mut added_member_ids: Vec<String> = Vec::new();
        let members_there = if is_resumed && !carried_member_ids.is_empty() {
            members_of_episode(ctx, names, &record_id).await?
        } else {
            HashMap::new()
        };
        if !carried_member_ids.is_empty() {
            if let Some(member_table) = find_table(names.member_table) {
                let added_by_str = if creating_user_id.is_some() {
                    "manual"
                } else {
                    "api"
                };
                let added_at_str = now_text();
                for rec_id in &carried_member_ids {
                    if let Some(says_so) = members_there.get(&rec_id.to_ascii_lowercase()) {
                        if !says_so {
                            self.name_episode_on_member(ctx, &record, rec_id, create_by)
                                .await;
                        }
                        added_member_ids.push(rec_id.clone());
                        continue;
                    }
                    let mut row = PgRow::new();
                    row.insert("projectId".to_string(), Value::String(project_id.clone()));
                    row.insert(
                        names.record_column.to_string(),
                        Value::String(record_id.clone()),
                    );
                    row.insert(
                        names.member_record_column.to_string(),
                        Value::String(rec_id.clone()),
                    );
                    row.insert(
                        "addedBy".to_string(),
                        Value::String(added_by_str.to_string()),
                    );
                    row.insert("addedAt".to_string(), Value::String(added_at_str.clone()));
                    row.insert(names.owners_notified_column.to_string(), Value::Bool(true));
                    if let Some(uid) = &creating_user_id {
                        row.insert("addedByUserId".to_string(), Value::String(uid.clone()));
                        row.insert("createdByUserId".to_string(), Value::String(uid.clone()));
                    }
                    let mut root_props = actor_root_props(&project_id, &create_by.props);
                    root_props.user_id = creating_user_id.clone();
                    let mut member_create = CreateBy::new(row, root_props);
                    member_create
                        .misc_data_props
                        .insert(EPISODE_MEMBERS_ADDED_TOGETHER.to_string(), json!(true));
                    match ctx.service.create_with(member_table, member_create).await {
                        Ok(_) => added_member_ids.push(rec_id.clone()),
                        Err(err) => {
                            tracing::error!(
                                project_id = %project_id,
                                episode_id = %record_id,
                                member_id = %rec_id,
                                error = %err,
                                "Adding founding member failed in {}.onCreateSuccess",
                                names.service
                            );
                        }
                    }
                }
            }
            if !added_member_ids.is_empty() {
                if let (Some(pool), Ok(proj_uuid), Ok(ep_uuid)) = (
                    self.postgres.as_ref(),
                    Uuid::parse_str(&project_id),
                    Uuid::parse_str(&record_id),
                ) {
                    match sync_episode_count_and_templates(
                        pool,
                        self.episode == EpisodeRecord::Incident,
                        proj_uuid,
                        ep_uuid,
                        true,
                    )
                    .await
                    {
                        Ok(new_count) => {
                            created.insert(names.count_column.to_string(), json!(new_count));
                        }
                        Err(err) => {
                            tracing::error!(
                                project_id = %project_id,
                                episode_id = %record_id,
                                error = %err,
                                "Updating episode count after adding founding members failed"
                            );
                        }
                    }
                }
            }
        }

        let first_tl = episode_first_state(
            ctx,
            self.episode,
            &created,
            &create_by.props,
            is_resumed.then_some(&self.feeds),
        )
        .await;
        or_logged(
            first_tl,
            (),
            &format!(
                "Handle {} state change failed in {}.onCreateSuccess",
                names.noun, names.service
            ),
        );

        let misc = &create_by.misc_data_props;
        let notifies = create_by.props.is_root && misc.get("notifyOwners") == Some(&json!(true));
        let owners = add_owners(
            ctx,
            names.owner_picks(),
            &record_id,
            &project_id,
            misc,
            &create_by.props,
            Some(!notifies),
        )
        .await;
        or_logged(
            owners,
            (),
            &format!("Add owners failed in {}.onCreateSuccess", names.service),
        );

        write_grouping_rule_entry(ctx, self.episode, &project_id, &record_id, create_by).await;

        if let (Some(pool), Ok(proj_uuid), Ok(rec_uuid)) = (
            self.postgres.as_ref(),
            Uuid::parse_str(&project_id),
            Uuid::parse_str(&record_id),
        ) {
            let rule_kind = match self.episode {
                EpisodeRecord::Incident => RuleRecordKind::IncidentEpisode,
                EpisodeRecord::Alert => RuleRecordKind::AlertEpisode,
            };
            or_logged(
                apply_label_rules(pool, ctx.service, rule_kind, proj_uuid, rec_uuid).await,
                0,
                &format!("Label rules failed in {}.onCreateSuccess", names.service),
            );
            or_logged(
                apply_owner_rules(pool, ctx.service, rule_kind, proj_uuid, rec_uuid).await,
                0,
                &format!("Owner rules failed in {}.onCreateSuccess", names.service),
            );
        }

        if !is_resumed || !self.feeds.has_created_entry(ctx.service, &record).await? {
            self.feeds
                .write_created(ctx.service, &record, &create_by.props)
                .await;
        }

        let are_members_told = is_resumed
            && !added_member_ids.is_empty()
            && self
                .feeds
                .has_told_members_added(ctx.service, &record, &added_member_ids)
                .await?;
        if !added_member_ids.is_empty() && !are_members_told {
            self.feeds
                .tell_members_added(
                    ctx.service,
                    &record,
                    &added_member_ids,
                    creating_user_id.as_deref(),
                    &create_by.props,
                )
                .await;
        }

        if let (Some(pool), Ok(proj_uuid), Ok(rec_uuid)) = (
            self.postgres.as_ref(),
            Uuid::parse_str(&project_id),
            Uuid::parse_str(&record_id),
        ) {
            let scheduled = schedule_on_call_policies_for_record(
                pool,
                names.triggered_kind,
                proj_uuid,
                rec_uuid,
            )
            .await;
            if let Ok(scheduled) = &scheduled {
                remember_created_record_runs_page_start(
                    self.cache.as_deref(),
                    &created,
                    &scheduled.immediate_execution_log_ids,
                )
                .await;
                let (kind, did) = (names.triggered_kind, &scheduled.rules_did);
                tell_on_call_rules(pool, ctx.service, kind, (proj_uuid, rec_uuid), did).await;
                tell_runs_created(
                    run_feed(pool, ctx, &self.feeds, self.cache.as_deref()),
                    &scheduled.execution_log_ids,
                )
                .await;
                self.run_starter
                    .start_in_background(scheduled.immediate_execution_log_ids.clone());
            }
            or_logged(
                scheduled.map(|_| ()),
                (),
                &format!(
                    "On-call policy scheduling failed in {}.onCreateSuccess",
                    names.service
                ),
            );
        }
        on_create.carry_forward = CarryForward::new(StepsDone {
            kept,
            is_quiet: false,
        });
        Ok(created)
    }

    async fn after_create_owners(
        &self,
        _ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: &PgRow,
    ) {
        let record = self
            .episode
            .workspace(&id_of(created, "projectId"), &id_of(created, "_id"));
        record_follow_up::let_go_when_done(self.postgres.as_ref(), &record, on_create).await;
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if self.episode == EpisodeRecord::Incident {
            apply_status_page_visibility_on_update(&mut update_by);
        }
        // A state the update writes moves the episode: held to its timeline's rule before
        // anything is written.
        self.episode
            .state_written_by_update()
            .check_move(ctx, &mut update_by)
            .await?;
        let needs_rows = has_record_feed_update(&update_by.data)
            || update_by.data.contains_key("incidentSeverityId")
            || update_by.data.contains_key("alertSeverityId")
            || update_by.data.contains_key("title")
            || update_by.data.contains_key("description")
            || update_by.data.contains_key("labels")
            || update_by.data.contains_key("monitors")
            || update_by.data.contains_key("enableReminders");
        if needs_rows {
            let select = columns(&["_id", "projectId"]);
            let rows = ctx
                .service
                .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
                .await?;
            let pairs: Vec<(String, String)> = rows
                .iter()
                .filter_map(|r| {
                    let id = id_of(r, "_id");
                    let pid = id_of(r, "projectId");
                    (!id.is_empty() && !pid.is_empty()).then_some((id, pid))
                })
                .collect();
            return Ok(OnUpdate::with_carry_forward(
                update_by,
                CarryForward::new(RecordUpdateCarry { rows: pairs }),
            ));
        }
        Ok(OnUpdate::new(update_by))
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        // A state the update wrote is a change of the episode's state, recorded on its
        // timeline, which moves its members as every change of its state does.
        let _ = self
            .episode
            .state_written_by_update()
            .record_move(ctx, &on_update.update_by, updated_ids)
            .await?;
        let data = &on_update.update_by.data;
        let carried_rows = on_update
            .carry_forward
            .take::<RecordUpdateCarry>()
            .map(|c| c.rows)
            .unwrap_or_default();

        let feed_kind = match self.episode {
            EpisodeRecord::Incident => FeedRecordKind::IncidentEpisode,
            EpisodeRecord::Alert => FeedRecordKind::AlertEpisode,
        };
        if has_record_feed_update(data) {
            let updated_set: HashSet<String> = updated_ids
                .iter()
                .map(|id| id.to_string().to_lowercase())
                .collect();
            let targets: Vec<(String, String)> = if !carried_rows.is_empty() {
                carried_rows
                    .iter()
                    .filter(|(id, _)| updated_set.contains(&id.to_lowercase()))
                    .cloned()
                    .collect()
            } else if let Some(tenant) = on_update.update_by.props.tenant_id.as_deref() {
                updated_ids
                    .iter()
                    .map(|id| (id.to_string(), tenant.to_string()))
                    .collect()
            } else {
                Vec::new()
            };
            for (rec_id, proj_id) in &targets {
                post_episode_update_feeds(
                    ctx,
                    feed_kind,
                    proj_id,
                    rec_id,
                    data,
                    &on_update.update_by.props,
                )
                .await;
            }
        }

        let affects_rules = data.contains_key("incidentSeverityId")
            || data.contains_key("alertSeverityId")
            || data.contains_key("title")
            || data.contains_key("description")
            || data.contains_key("labels");
        if affects_rules {
            if let Some(ref pool) = self.postgres {
                let kind = match self.episode {
                    EpisodeRecord::Incident => TriggeredRecordKind::IncidentEpisode,
                    EpisodeRecord::Alert => TriggeredRecordKind::AlertEpisode,
                };
                for &rec_id in updated_ids {
                    let rec_id_str = rec_id.to_string();
                    let proj_str = carried_rows
                        .iter()
                        .find(|(id, _)| id.eq_ignore_ascii_case(&rec_id_str))
                        .map(|(_, p)| p.as_str())
                        .or(on_update.update_by.props.tenant_id.as_deref());
                    if let Some(proj_uuid) = proj_str.and_then(|s| Uuid::parse_str(s).ok()) {
                        let rule_kind = match self.episode {
                            EpisodeRecord::Incident => RuleRecordKind::IncidentEpisode,
                            EpisodeRecord::Alert => RuleRecordKind::AlertEpisode,
                        };
                        match reevaluate_waiting_runs_on_record_change_with_feed(
                            pool,
                            Some(run_feed(pool, ctx, &self.feeds, self.cache.as_deref())),
                            kind,
                            proj_uuid,
                            rec_id,
                        )
                        .await
                        {
                            Ok(started) => self.run_starter.start_in_background(started),
                            Err(err) => tracing::error!(
                                episode_id = %rec_id,
                                project_id = %proj_uuid,
                                error = %err,
                                "Failed to re-evaluate waiting on-call runs on episode update"
                            ),
                        }
                        let record = (proj_uuid, rec_id);
                        if let Err(err) =
                            apply_owner_rules_again(pool, ctx.service, rule_kind, record, None)
                                .await
                        {
                            tracing::error!(
                                episode_id = %rec_id,
                                project_id = %proj_uuid,
                                error = %err,
                                "Failed to re-evaluate owner rules on episode update"
                            );
                        }
                    }
                }
            }
        }
        Ok(())
    }

    async fn on_delete_success(
        &self,
        _ctx: HookContext<'_>,
        _on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        if deleted_ids.is_empty() {
            return Ok(());
        }
        if let Some(ref pool) = self.postgres {
            let (run_col, noun) = match self.episode {
                EpisodeRecord::Incident => ("triggeredByIncidentEpisodeId", "incident episode"),
                EpisodeRecord::Alert => ("triggeredByAlertEpisodeId", "alert episode"),
            };
            cancel_active_on_call_runs_for_records(pool, run_col, deleted_ids, noun).await;
        }
        Ok(())
    }
}

/// Inserts an episode's initial state timeline row unless its timeline already holds that state.
/// The "Episode Created by grouping rule" entry a grouping rule hands over with the episode it
/// opens, written once (`GroupingRuleEpisodeAdditions.applyToIncidentEpisode` and
/// `applyToAlertEpisode`). Only OneUptime's own create hands one over.
pub(super) async fn write_grouping_rule_entry(
    ctx: HookContext<'_>,
    episode: EpisodeRecord,
    project_id: &str,
    episode_id: &str,
    create_by: &CreateBy,
) {
    if !create_by.props.is_root {
        return;
    }
    let entry = create_by
        .misc_data_props
        .get(GROUPING_RULE_ADDITIONS_KEY)
        .and_then(|additions| additions.get("createdEntry"));
    let text = |key: &str| {
        entry
            .and_then(|entry| entry.get(key))
            .and_then(Value::as_str)
    };
    let (Some(feed_info), Some(more_info)) = (
        text("feedInfoInMarkdown").filter(|text| !text.is_empty()),
        text("moreInformationInMarkdown"),
    ) else {
        return;
    };
    let (feed_table, episode_column, type_column, feed_kind) = match episode {
        EpisodeRecord::Incident => (
            "IncidentEpisodeFeed",
            "incidentEpisodeId",
            "incidentEpisodeFeedEventType",
            FeedRecordKind::IncidentEpisode,
        ),
        EpisodeRecord::Alert => (
            "AlertEpisodeFeed",
            "alertEpisodeId",
            "alertEpisodeFeedEventType",
            FeedRecordKind::AlertEpisode,
        ),
    };
    let written = find_rows(
        ctx,
        feed_table,
        object([
            (episode_column, json!(episode_id)),
            (type_column, json!("EpisodeCreated")),
            ("feedInfoInMarkdown", json!(feed_info)),
        ]),
        columns(&["_id"]),
        None,
        1,
    )
    .await;
    match written {
        Ok(rows) if rows.is_empty() => {
            feeds::write_feed_entry(
                ctx.service,
                feeds::FeedEntryWrite {
                    kind: feed_kind,
                    project_id,
                    record_id: episode_id,
                    event_type: "EpisodeCreated",
                    markdown: feed_info.to_string(),
                    more_info: Some(more_info.to_string()),
                    display_color: Some(GREEN_500.to_string()),
                },
                &create_by.props,
            )
            .await;
        }
        Ok(_) => {}
        Err(error) => tracing::error!(
            episode_id,
            error = %error,
            "Error creating episode feed for episode creation"
        ),
    }
}

/// The first row of a new episode's state timeline ([`first_state`]).
pub(super) async fn episode_first_state(
    ctx: HookContext<'_>,
    episode: EpisodeRecord,
    created: &PgRow,
    by: &InteractionProps,
    feeds: Option<&RecordFeeds>,
) -> Result<(), DbError> {
    let names = episode.names();
    let [state_column, _] = names.timeline_state_keys;
    let record_id = id_of(created, "_id");
    let project_id = id_of(created, "projectId");
    let state_id = id_of(created, names.state_keys[0]);
    if record_id.is_empty() || project_id.is_empty() || state_id.is_empty() {
        return Ok(());
    }
    let last = find_rows(
        ctx,
        names.timeline_table,
        object([
            (names.record_column, json!(record_id)),
            ("projectId", json!(project_id)),
        ]),
        columns(&["_id", state_column]),
        Some(("createdAt", "DESC")),
        1,
    )
    .await?;
    let in_state_already = last
        .first()
        .is_some_and(|row| id_of(row, state_column) == state_id);
    let mut props = InteractionProps::root();
    if episode == EpisodeRecord::Incident {
        written_by_api_key(&mut props, by);
    }
    if !in_state_already {
        let mut row = object([
            (names.record_column, json!(record_id)),
            (state_column, json!(state_id)),
            ("projectId", json!(project_id)),
            ("isOwnerNotified", json!(true)),
        ]);
        if episode == EpisodeRecord::Incident {
            if let Some(declared_at) = last
                .is_empty()
                .then(|| created.get("declaredAt"))
                .flatten()
                .filter(|at| !js::is_falsy(Some(at)))
            {
                row.insert("startsAt".to_string(), declared_at.clone());
            }
            row.insert(
                "shouldStatusPageSubscribersBeNotified".to_string(),
                json!(false),
            );
            row.insert("subscriberNotificationStatus".to_string(), json!("Skipped"));
            row.insert(
                "subscriberNotificationStatusMessage".to_string(),
                json!(
                    "The episode's first state is part of its created notification, so it is not sent to subscribers on its own."
                ),
            );
        }
        if let Some(root_cause) = created
            .get("rootCause")
            .filter(|value| !js::is_falsy(Some(value)))
        {
            row.insert("rootCause".to_string(), root_cause.clone());
        }
        ctx.service
            .create(table(names.timeline_table)?, row, &props, Vec::new())
            .await?;
    } else if let Some(feeds) = feeds {
        let record = episode.workspace(&project_id, &record_id);
        feeds
            .go_on_with_first_state(ctx.service, &record, props)
            .await?;
    }
    Ok(())
}
