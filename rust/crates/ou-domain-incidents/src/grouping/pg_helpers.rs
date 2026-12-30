use super::*;
use crate::pg::pg_err;
use crate::rules::RuleSubject;
use std::collections::BTreeSet;

/// Monotonic millisecond `updatedAt` expression for episode `UPDATE ... e` statements so
/// interleaved member-count or flapping writes never move `updatedAt` backwards behind a
/// concurrent severity raise (`MONOTONIC_UPDATED_AT_SQL`).
const MONOTONIC_ALIASED_EPISODE_UPDATED_AT_SQL: &str = "GREATEST(date_trunc('milliseconds', clock_timestamp()), COALESCE(date_trunc('milliseconds', e.\"updatedAt\") + interval '1 millisecond', date_trunc('milliseconds', clock_timestamp())))";

pub(super) async fn load_pg_join_map(
    pool: &PgPool,
    table: &str,
    rule_col: &str,
    target_col: &str,
    rule_ids: &[Uuid],
) -> Result<HashMap<Uuid, Vec<Uuid>>, DomainError> {
    if rule_ids.is_empty() {
        return Ok(HashMap::new());
    }
    let rows: Vec<(Uuid, Uuid)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        r#"SELECT "{rule_col}", "{target_col}" FROM "{table}" WHERE "{rule_col}" = ANY($1::uuid[])"#
    )))
    .bind(rule_ids)
    .fetch_all(pool)
    .await
    .map_err(pg_err("grouping"))?;
    let mut out: HashMap<Uuid, Vec<Uuid>> = HashMap::new();
    for (rid, tid) in rows {
        let entry = out.entry(rid).or_default();
        if !entry.contains(&tid) {
            entry.push(tid);
        }
    }
    Ok(out)
}

/// The order a project's grouping rules are asked in, the first that matches being the one: from the
/// top of their list down, and of two at one number the older first, as the setting says. "Who is
/// told" reads them in it too, so both name the same rule.
pub(crate) const GROUPING_RULE_ORDER: &str = r#""priority" ASC, "createdAt" ASC, "_id" ASC"#;

/// The project's enabled grouping rules, in [`GROUPING_RULE_ORDER`]. Which records one matches is
/// said by its `criteria` or, without any, by its single settings; its `matchCriteria` and
/// `groupByFields`, which the API takes as well, say nothing.
pub(super) async fn load_pg_grouping_rules(
    pool: &PgPool,
    kind: EpisodeKind,
    project_id: Uuid,
) -> Result<Vec<PgGroupingRule>, DomainError> {
    let rows = match kind {
        EpisodeKind::Incident => sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"SELECT "_id", "name", "priority", "criteria",
                      "incidentTitlePattern" AS "titlePattern",
                      "incidentDescriptionPattern" AS "descriptionPattern",
                      "monitorNamePattern", "monitorDescriptionPattern",
                      NULL::text AS "monitorType",
                      COALESCE("groupByMonitor", FALSE) AS "groupByMonitor",
                      COALESCE("groupBySeverity", FALSE) AS "groupBySeverity",
                      COALESCE("groupByIncidentTitle", FALSE) AS "groupByTitle",
                      COALESCE("groupByIncidentLabels", FALSE) AS "groupByLabels",
                      COALESCE("groupByMonitorLabels", FALSE) AS "groupByMonitorLabels",
                      COALESCE("groupByConnectedServices", FALSE) AS "groupByConnectedServices",
                      COALESCE("groupByAffectedResource", FALSE) AS "groupByAffectedResource",
                      FALSE AS "groupBySeriesFingerprint",
                      COALESCE("enableTimeWindow", FALSE) AS "enableTimeWindow",
                      COALESCE("timeWindowMinutes", 60)::int AS "timeWindowMinutes",
                      "timeWindowMinutes"::bigint AS "timeWindowMinutesStored",
                      COALESCE("enableMinimumIncidentCount", FALSE) AS "enableMinCount",
                      COALESCE("minimumIncidentCount", 1)::int AS "minCount",
                      COALESCE("enableReopenWindow", FALSE) AS "enableReopenWindow",
                      COALESCE("reopenWindowMinutes", 0)::int AS "reopenWindowMinutes",
                      FALSE AS "enableFlapping",
                      3::int AS "flappingThreshold",
                      15::int AS "flappingWindow",
                      15::int AS "flappingCooldown",
                      "episodeTitleTemplate", "episodeDescriptionTemplate",
                      "defaultAssignToUserId", "defaultAssignToTeamId",
                      FALSE AS "suppressAlertNotifications",
                      COALESCE("showEpisodeOnStatusPage", FALSE) AS "showEpisodeOnStatusPage"
               FROM "IncidentGroupingRule"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL AND COALESCE("isEnabled", TRUE) = TRUE
               ORDER BY {GROUPING_RULE_ORDER}"#
        )))
        .bind(project_id)
        .fetch_all(pool)
        .await
        .map_err(pg_err("grouping"))?,
        EpisodeKind::Alert => sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"SELECT "_id", "name", "priority", "criteria",
                      "alertTitlePattern" AS "titlePattern",
                      "alertDescriptionPattern" AS "descriptionPattern",
                      "monitorNamePattern", "monitorDescriptionPattern",
                      "monitorType",
                      COALESCE("groupByMonitor", FALSE) AS "groupByMonitor",
                      COALESCE("groupBySeverity", FALSE) AS "groupBySeverity",
                      COALESCE("groupByAlertTitle", FALSE) AS "groupByTitle",
                      COALESCE("groupByAlertLabels", FALSE) AS "groupByLabels",
                      COALESCE("groupByMonitorLabels", FALSE) AS "groupByMonitorLabels",
                      COALESCE("groupByConnectedServices", FALSE) AS "groupByConnectedServices",
                      COALESCE("groupByAffectedResource", FALSE) AS "groupByAffectedResource",
                      COALESCE("groupBySeriesFingerprint", FALSE) AS "groupBySeriesFingerprint",
                      COALESCE("enableTimeWindow", FALSE) AS "enableTimeWindow",
                      COALESCE("timeWindowMinutes", 60)::int AS "timeWindowMinutes",
                      "timeWindowMinutes"::bigint AS "timeWindowMinutesStored",
                      COALESCE("enableMinimumAlertCount", FALSE) AS "enableMinCount",
                      COALESCE("minimumAlertCount", 1)::int AS "minCount",
                      COALESCE("enableReopenWindow", FALSE) AS "enableReopenWindow",
                      COALESCE("reopenWindowMinutes", 0)::int AS "reopenWindowMinutes",
                      COALESCE("enableFlappingDetection", FALSE) AS "enableFlapping",
                      COALESCE("flappingAlertCountThreshold", 3)::int AS "flappingThreshold",
                      COALESCE("flappingWindowMinutes", 15)::int AS "flappingWindow",
                      COALESCE("flappingCooldownMinutes", 15)::int AS "flappingCooldown",
                      "episodeTitleTemplate", "episodeDescriptionTemplate",
                      "defaultAssignToUserId", "defaultAssignToTeamId",
                      COALESCE("suppressAlertNotifications", FALSE) AS "suppressAlertNotifications",
                      FALSE AS "showEpisodeOnStatusPage"
               FROM "AlertGroupingRule"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL AND COALESCE("isEnabled", TRUE) = TRUE
               ORDER BY {GROUPING_RULE_ORDER}"#
        )))
        .bind(project_id)
        .fetch_all(pool)
        .await
        .map_err(pg_err("grouping"))?,
    };

    if rows.is_empty() {
        return Ok(Vec::new());
    }

    let mut rule_ids = Vec::with_capacity(rows.len());
    for row in &rows {
        rule_ids.push(row.try_get::<Uuid, _>("_id").map_err(pg_err("grouping"))?);
    }

    let (
        rule_fk,
        sev_tbl,
        sev_col,
        lbl_tbl,
        mon_tbl,
        mlbl_tbl,
        ep_lbl_tbl,
        ep_user_tbl,
        ep_team_tbl,
        pol_tbl,
    ) = match kind {
        EpisodeKind::Incident => (
            "incidentGroupingRuleId",
            "IncidentGroupingRuleIncidentSeverity",
            "incidentSeverityId",
            "IncidentGroupingRuleIncidentLabel",
            "IncidentGroupingRuleMonitor",
            "IncidentGroupingRuleMonitorLabel",
            "IncidentGroupingRuleEpisodeLabel",
            "IncidentGroupingRuleEpisodeOwnerUser",
            "IncidentGroupingRuleEpisodeOwnerTeam",
            "IncidentGroupingRuleOnCallDutyPolicy",
        ),
        EpisodeKind::Alert => (
            "alertGroupingRuleId",
            "AlertGroupingRuleAlertSeverity",
            "alertSeverityId",
            "AlertGroupingRuleAlertLabel",
            "AlertGroupingRuleMonitor",
            "AlertGroupingRuleMonitorLabel",
            "AlertGroupingRuleEpisodeLabel",
            "AlertGroupingRuleEpisodeOwnerUser",
            "AlertGroupingRuleEpisodeOwnerTeam",
            "AlertGroupingRuleOnCallDutyPolicy",
        ),
    };

    let sevs = load_pg_join_map(pool, sev_tbl, rule_fk, sev_col, &rule_ids).await?;
    let lbls = load_pg_join_map(pool, lbl_tbl, rule_fk, "labelId", &rule_ids).await?;
    let mons = load_pg_join_map(pool, mon_tbl, rule_fk, "monitorId", &rule_ids).await?;
    let mlbls = load_pg_join_map(pool, mlbl_tbl, rule_fk, "labelId", &rule_ids).await?;
    let ep_lbls = load_pg_join_map(pool, ep_lbl_tbl, rule_fk, "labelId", &rule_ids).await?;
    let ep_users = load_pg_join_map(pool, ep_user_tbl, rule_fk, "userId", &rule_ids).await?;
    let ep_teams = load_pg_join_map(pool, ep_team_tbl, rule_fk, "teamId", &rule_ids).await?;
    let policies =
        load_pg_join_map(pool, pol_tbl, rule_fk, "onCallDutyPolicyId", &rule_ids).await?;

    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let id: Uuid = row.try_get("_id").map_err(pg_err("grouping"))?;
        let min_count_i32: i32 = row.try_get("minCount").unwrap_or(1);
        let flap_thresh_i32: i32 = row.try_get("flappingThreshold").unwrap_or(3);
        let filter = LegacyRuleFilter {
            criteria: row.try_get("criteria").ok().flatten(),
            severity_ids: sevs
                .get(&id)
                .map(|v| v.iter().copied().collect())
                .unwrap_or_default(),
            monitor_ids: mons
                .get(&id)
                .map(|v| v.iter().copied().collect())
                .unwrap_or_default(),
            label_ids: lbls
                .get(&id)
                .map(|v| v.iter().copied().collect())
                .unwrap_or_default(),
            monitor_label_ids: mlbls
                .get(&id)
                .map(|v| v.iter().copied().collect())
                .unwrap_or_default(),
            creator_team_ids: HashSet::new(),
            owning_team_ids: HashSet::new(),
            title_pattern: row.try_get("titlePattern").ok().flatten(),
            description_pattern: row.try_get("descriptionPattern").ok().flatten(),
            monitor_name_pattern: row.try_get("monitorNamePattern").ok().flatten(),
            monitor_description_pattern: row.try_get("monitorDescriptionPattern").ok().flatten(),
            monitor_type: row.try_get("monitorType").ok().flatten(),
        };
        out.push(PgGroupingRule {
            id,
            name: row.try_get("name").ok().flatten(),
            filter,
            group_by_monitor: row.try_get("groupByMonitor").unwrap_or(false),
            group_by_severity: row.try_get("groupBySeverity").unwrap_or(false),
            group_by_title: row.try_get("groupByTitle").unwrap_or(false),
            group_by_labels: row.try_get("groupByLabels").unwrap_or(false),
            group_by_monitor_labels: row.try_get("groupByMonitorLabels").unwrap_or(false),
            group_by_connected_services: row.try_get("groupByConnectedServices").unwrap_or(false),
            group_by_affected_resource: row.try_get("groupByAffectedResource").unwrap_or(false),
            group_by_series_fingerprint: row.try_get("groupBySeriesFingerprint").unwrap_or(false),
            enable_time_window: row.try_get("enableTimeWindow").unwrap_or(false),
            time_window_minutes: i64::from(
                row.try_get::<i32, _>("timeWindowMinutes").unwrap_or(60),
            ),
            time_window_minutes_stored: row.try_get("timeWindowMinutesStored").ok().flatten(),
            enable_minimum_count: row.try_get("enableMinCount").unwrap_or(false),
            minimum_count: usize::try_from(min_count_i32.max(1)).unwrap_or(1),
            enable_reopen_window: row.try_get("enableReopenWindow").unwrap_or(false),
            reopen_window_minutes: i64::from(
                row.try_get::<i32, _>("reopenWindowMinutes").unwrap_or(0),
            ),
            enable_flapping_detection: row.try_get("enableFlapping").unwrap_or(false),
            flapping_threshold: usize::try_from(flap_thresh_i32.max(1)).unwrap_or(3),
            flapping_window_minutes: i64::from(
                row.try_get::<i32, _>("flappingWindow").unwrap_or(15).max(1),
            ),
            flapping_cooldown_minutes: i64::from(
                row.try_get::<i32, _>("flappingCooldown")
                    .unwrap_or(15)
                    .max(1),
            ),
            episode_title_template: row.try_get("episodeTitleTemplate").ok().flatten(),
            episode_description_template: row.try_get("episodeDescriptionTemplate").ok().flatten(),
            default_assign_to_user_id: row.try_get("defaultAssignToUserId").ok().flatten(),
            default_assign_to_team_id: row.try_get("defaultAssignToTeamId").ok().flatten(),
            suppress_alert_notifications: row
                .try_get("suppressAlertNotifications")
                .unwrap_or(false),
            show_episode_on_status_page: row.try_get("showEpisodeOnStatusPage").unwrap_or(false),
            episode_label_ids: ep_lbls.get(&id).cloned().unwrap_or_default(),
            episode_owner_user_ids: ep_users.get(&id).cloned().unwrap_or_default(),
            episode_owner_team_ids: ep_teams.get(&id).cloned().unwrap_or_default(),
            on_call_policy_ids: policies.get(&id).cloned().unwrap_or_default(),
        });
    }
    Ok(out)
}

pub(super) async fn load_pg_record_grouping_extra(
    executor: impl sqlx::PgExecutor<'_>,
    kind: EpisodeKind,
    project_id: Uuid,
    record_id: Uuid,
) -> Result<Option<PgRecordGroupingExtra>, DomainError> {
    let sql = match kind {
        EpisodeKind::Incident => {
            r#"SELECT i."title", i."description", COALESCE(i."isPrivate", FALSE) AS "isPrivate",
                      i."incidentSeverityId" AS "severityId", sev."name" AS "severityName",
                      (SELECT m."name"
                       FROM "IncidentMonitor" im
                       JOIN "Monitor" m ON m."_id" = im."monitorId" AND m."deletedAt" IS NULL
                       WHERE im."incidentId" = i."_id"
                       ORDER BY m."_id" ASC
                       LIMIT 1) AS "monitorName",
                      i."seriesFingerprint"
               FROM "Incident" i
               LEFT JOIN "IncidentSeverity" sev
                 ON sev."_id" = i."incidentSeverityId" AND sev."deletedAt" IS NULL
               WHERE i."_id" = $1 AND i."projectId" = $2 AND i."deletedAt" IS NULL"#
        }
        EpisodeKind::Alert => {
            r#"SELECT a."title", a."description", COALESCE(a."isPrivate", FALSE) AS "isPrivate",
                      a."alertSeverityId" AS "severityId", sev."name" AS "severityName",
                      m."name" AS "monitorName", a."seriesFingerprint"
               FROM "Alert" a
               LEFT JOIN "Monitor" m
                 ON m."_id" = a."monitorId" AND m."deletedAt" IS NULL
               LEFT JOIN "AlertSeverity" sev
                 ON sev."_id" = a."alertSeverityId" AND sev."deletedAt" IS NULL
               WHERE a."_id" = $1 AND a."projectId" = $2 AND a."deletedAt" IS NULL"#
        }
    };
    let row = sqlx::query(sql)
        .bind(record_id)
        .bind(project_id)
        .fetch_optional(executor)
        .await
        .map_err(pg_err("grouping"))?;
    Ok(row.map(|row| PgRecordGroupingExtra {
        title: row.try_get("title").ok().flatten(),
        description: row.try_get("description").ok().flatten(),
        is_private: row.try_get("isPrivate").unwrap_or(false),
        severity_id: row.try_get("severityId").ok().flatten(),
        severity_name: row.try_get("severityName").ok().flatten(),
        monitor_name: row.try_get("monitorName").ok().flatten(),
        series_fingerprint: row.try_get("seriesFingerprint").ok().flatten(),
    }))
}

/// These ids as a key names them: sorted, each once.
pub(crate) fn sorted_ids<'a>(ids: impl IntoIterator<Item = &'a Uuid>) -> String {
    let ids: BTreeSet<&Uuid> = ids.into_iter().collect();
    let ids: Vec<String> = ids.into_iter().map(Uuid::to_string).collect();
    ids.join(",")
}

/// The grouping key of a record, as Node's `buildGroupingKey` builds it: records with the same
/// key belong together. A record without what the rule groups by (a service, a resource, a series)
/// is grouped by its monitor.
pub(super) fn build_node_raw_grouping_key(
    kind: EpisodeKind,
    rule: &PgGroupingRule,
    subject: &RuleSubject,
    extra: &PgRecordGroupingExtra,
    places: &RecordPlaces,
) -> String {
    let monitor = subject.monitors.first();
    let monitor_or = |none: &str| match monitor {
        Some(monitor) if !rule.group_by_monitor => format!("monitor:{}", monitor.id),
        _ => none.to_string(),
    };
    let mut parts: Vec<String> = Vec::new();

    if let Some(monitor) = monitor.filter(|_| rule.group_by_monitor) {
        parts.push(format!("monitor:{}", monitor.id));
    }
    if let Some(severity) = subject.severity_id.filter(|_| rule.group_by_severity) {
        parts.push(format!("severity:{severity}"));
    }
    if rule.group_by_title && !subject.title.is_empty() {
        parts.push(EpisodeGroupingKey::get_title_part(&subject.title));
    }
    if rule.group_by_labels {
        parts.push(format!(
            "{}:{}",
            labels_part_name(kind),
            sorted_ids(&subject.label_ids)
        ));
    }
    if rule.group_by_monitor_labels && monitor.is_some() {
        let labels = subject.monitors.iter().flat_map(|m| m.label_ids.iter());
        parts.push(format!("monitorLabels:{}", sorted_ids(labels)));
    }
    if rule.group_by_connected_services {
        parts.push(if places.connected_services.is_empty() {
            monitor_or("services:none")
        } else {
            // Which of the rule's episodes it joins is decided by their services.
            "services:connected".to_string()
        });
    }
    if rule.group_by_affected_resource {
        parts.push(resources_key_part(
            &places.resources,
            monitor.map(|monitor| monitor.id),
            rule.group_by_monitor,
        ));
    }
    if rule.group_by_series_fingerprint {
        parts.push(match extra.series_fingerprint.as_deref() {
            Some(series) if !series.is_empty() => format!("series:{series}"),
            _ => monitor_or("series:none"),
        });
    }

    if parts.is_empty() {
        // Without a "group by" option, all the rule matches is one group.
        "default".to_string()
    } else {
        parts.join("|")
    }
}

const fn labels_part_name(kind: EpisodeKind) -> &'static str {
    match kind {
        EpisodeKind::Incident => "incidentLabels",
        EpisodeKind::Alert => "alertLabels",
    }
}

/// The keys earlier versions of this server gave the record's group, whose open episodes go on
/// taking its records. None where such a key put records together that Node keeps apart: all those
/// not linked to a service themselves, or to no resource of the five kinds these versions knew, and
/// those whose monitor has no labels with those of no monitor.
pub(super) fn build_former_grouping_keys(
    kind: EpisodeKind,
    rule: &PgGroupingRule,
    subject: &RuleSubject,
    extra: &PgRecordGroupingExtra,
) -> Vec<String> {
    let services = sorted_ids(&subject.service_ids);
    let resources = former_resources(subject);
    let monitor_labels = sorted_ids(subject.monitors.iter().flat_map(|m| m.label_ids.iter()));
    if (rule.group_by_connected_services && services.is_empty())
        || (rule.group_by_affected_resource && resources.is_empty())
        || (rule.group_by_monitor_labels && monitor_labels.is_empty())
    {
        return Vec::new();
    }
    let rule_part = format!("rule:{}", rule.id);
    let monitor = subject.monitors.first().map(|monitor| monitor.id);
    let labels = sorted_ids(&subject.label_ids);
    let series = extra
        .series_fingerprint
        .as_deref()
        .map(|series| series.trim().to_lowercase())
        .filter(|series| !series.is_empty());

    let mut latest: Vec<String> = Vec::new();
    let mut first: Vec<String> = vec![rule_part.clone()];
    let or_none = |id: Option<Uuid>| id.map_or_else(|| "none".to_string(), |id| id.to_string());
    if rule.group_by_monitor {
        latest.extend(monitor.map(|id| format!("monitor:{id}")));
        first.push(format!("monitor:{}", or_none(monitor)));
    }
    if rule.group_by_severity {
        latest.extend(subject.severity_id.map(|id| format!("severity:{id}")));
        first.push(format!("severity:{}", or_none(subject.severity_id)));
    }
    if rule.group_by_title {
        let title = EpisodeGroupingKey::get_title_part(&subject.title);
        if !subject.title.trim().is_empty() {
            latest.push(title.clone());
        }
        first.push(title);
    }
    if rule.group_by_labels {
        if !labels.is_empty() {
            latest.push(format!("{}:{labels}", labels_part_name(kind)));
        }
        first.push(format!("labels:{labels}"));
    }
    if rule.group_by_monitor_labels {
        latest.push(format!("monitorLabels:{monitor_labels}"));
    }
    if rule.group_by_connected_services {
        latest.push(format!("services:{services}"));
        first.push(format!("services:{services}"));
    }
    if rule.group_by_affected_resource {
        latest.push(format!("resource:{resources}"));
        first.push(format!("resource:{resources}"));
    }
    if rule.group_by_series_fingerprint {
        first.push(format!("series:{}", series.as_deref().unwrap_or("none")));
        latest.extend(match series {
            Some(series) => Some(format!("series:{series}")),
            None => monitor.map(|id| format!("monitor:{id}")),
        });
    }
    if latest.is_empty() {
        latest.push(rule_part);
    }
    let mut keys = vec![latest.join("|")];
    // The first version's did not name the monitor's labels.
    if !rule.group_by_monitor_labels {
        keys.push(first.join("|"));
    }
    keys
}

/// The record's own resources of the five kinds the earlier versions knew, as they wrote them.
fn former_resources(subject: &RuleSubject) -> String {
    let parts: Vec<String> = [
        ("host", &subject.host_ids),
        ("kubernetes", &subject.k8s_cluster_ids),
        ("docker", &subject.docker_host_ids),
        ("podman", &subject.podman_host_ids),
        ("service", &subject.service_ids),
    ]
    .into_iter()
    .filter(|(_, ids)| !ids.is_empty())
    .map(|(kind, ids)| format!("{kind}:{}", sorted_ids(ids)))
    .collect();
    parts.join(";")
}

pub(super) async fn highest_severity_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    sev_table: &str,
    candidates: &[Option<Uuid>],
) -> Result<Option<Uuid>, DomainError> {
    let ids: Vec<Uuid> = candidates.iter().copied().flatten().collect();
    if ids.is_empty() {
        return Ok(None);
    }
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        r#"SELECT "_id"
           FROM "{sev_table}"
           WHERE "_id" = ANY($1::uuid[]) AND "deletedAt" IS NULL
           ORDER BY COALESCE("order", 1000) ASC, "createdAt" ASC
           LIMIT 1"#
    )))
    .bind(&ids)
    .fetch_optional(&mut **tx)
    .await
    .map_err(pg_err("grouping"))
}

/// The rule that puts records in an episode, as their member rows keep it
/// (`IncidentEpisodeMemberAddedBy.Rule`, `matchedRuleId`), and whether the episode's owners are
/// told of them on their own: not of the records an episode opens with
/// (`addIncidentsGroupedByRule`).
#[derive(Debug, Clone, Copy)]
pub(super) struct MembersAddedBy {
    pub(super) rule_id: Uuid,
    pub(super) are_owners_told: bool,
}

pub(super) struct AttachMembersParams<'a> {
    pub(super) project_id: Uuid,
    pub(super) episode_id: Uuid,
    pub(super) record_ids: &'a [Uuid],
    pub(super) title_template: Option<&'a str>,
    pub(super) desc_template: Option<&'a str>,
    pub(super) now: DateTime<Utc>,
    pub(super) added_by: MembersAddedBy,
}

/// The members that records became in an episode, with what else making them wrote: told of
/// once the transaction is committed ([`announce_members`]).
#[derive(Debug)]
pub(super) struct AddedMembers {
    ids: Vec<Uuid>,
    /// The records they are of, in the same order.
    record_ids: Vec<Uuid>,
    episode_id: Uuid,
    /// The records that did not point at the episode before.
    moved: Vec<Uuid>,
    /// What it changed in the episode, but for its count, the time of its last record and the
    /// texts that follow the count: Node starts no workflow for those when records come
    /// (`countIncidentsAdded`, `countAlertsAdded`).
    episode_columns: Vec<&'static str>,
    /// The entries of the records' own feed that say which episode they joined, and its table.
    joined_entries: Option<(&'static str, Vec<Uuid>)>,
}

impl std::ops::Deref for AddedMembers {
    type Target = [Uuid];

    fn deref(&self) -> &[Uuid] {
        &self.ids
    }
}

pub(super) async fn attach_members_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    meta: PgEpisodeMeta,
    params: AttachMembersParams<'_>,
) -> Result<AddedMembers, DomainError> {
    let AttachMembersParams {
        project_id,
        episode_id,
        record_ids,
        title_template,
        desc_template,
        now,
        added_by,
    } = params;
    let owners_told_col = match meta.kind {
        EpisodeKind::Incident => "isOwnerNotifiedOfIncidentAdded",
        EpisodeKind::Alert => "isOwnerNotifiedOfAlertAdded",
    };
    let mut added = AddedMembers {
        ids: Vec::with_capacity(record_ids.len()),
        record_ids: Vec::with_capacity(record_ids.len()),
        episode_id,
        moved: Vec::new(),
        episode_columns: Vec::new(),
        joined_entries: None,
    };
    for &rec_id in record_ids {
        let member_id: Option<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "{members}"
               ("_id", "version", "projectId", "{ep_col}", "{rec_col}", "addedAt",
                "addedBy", "matchedRuleId", "{owners_told_col}",
                "isFirstMembership", "createdByActorType", "createdAt", "updatedAt")
               SELECT $1, 1, $2, $3, $4, $5, 'rule', $6, $7,
                      NOT EXISTS (
                          SELECT 1 FROM "{members}" f
                          WHERE f."{rec_col}" = $4 AND f."deletedAt" IS NULL
                      ),
                      'System', $5, $5
               WHERE NOT EXISTS (
                   SELECT 1 FROM "{members}" m
                   WHERE m."{ep_col}" = $3 AND m."{rec_col}" = $4 AND m."deletedAt" IS NULL
               )
               RETURNING "_id""#,
            members = meta.member_table,
            ep_col = meta.ep_col,
            rec_col = meta.rec_col,
        )))
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(episode_id)
        .bind(rec_id)
        .bind(now)
        .bind(added_by.rule_id)
        .bind(added_by.are_owners_told)
        .fetch_optional(&mut **tx)
        .await
        .map_err(pg_err("grouping"))?;
        if let Some(member_id) = member_id {
            added.ids.push(member_id);
            added.record_ids.push(rec_id);
        }

        let is_moved: Option<bool> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"UPDATE "{rec_table}" r
               SET "{ep_col}" = $1,
                   "groupingWaitKey" = NULL,
                   "updatedAt" = NOW(),
                   "version" = r."version" + 1
               FROM (SELECT "{ep_col}" AS "episode" FROM "{rec_table}" WHERE "_id" = $2) old
               WHERE r."_id" = $2 AND r."deletedAt" IS NULL
               RETURNING old."episode" IS DISTINCT FROM r."{ep_col}""#,
            rec_table = meta.rec_table,
            ep_col = meta.ep_col,
        )))
        .bind(episode_id)
        .bind(rec_id)
        .fetch_optional(&mut **tx)
        .await
        .map_err(pg_err("grouping"))?;
        if is_moved == Some(true) {
            added.moved.push(rec_id);
        }
    }

    // Whoever else adds a record to the episode, or takes one off it, holds its row from before
    // they count until that is written (`count_episode_records`), so one counts after the other.
    // The rows of the records come before the episode's, there too: no two wait for each other.
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"SELECT 1 FROM "{}" WHERE "_id" = $1 FOR NO KEY UPDATE"#,
        meta.ep_table
    )))
    .bind(episode_id)
    .execute(&mut **tx)
    .await
    .map_err(pg_err("grouping"))?;
    let count: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        r#"SELECT COUNT(*)::bigint
           FROM "{members}" m
           JOIN "{rec_table}" r ON r."_id" = m."{rec_col}" AND r."deletedAt" IS NULL
           WHERE m."{ep_col}" = $1 AND m."deletedAt" IS NULL"#,
        members = meta.member_table,
        rec_table = meta.rec_table,
        rec_col = meta.rec_col,
        ep_col = meta.ep_col,
    )))
    .bind(episode_id)
    .fetch_one(&mut **tx)
    .await
    .map_err(pg_err("grouping"))?;
    let count_i32 = i32::try_from(count.max(0)).unwrap_or(i32::MAX);
    let count_usize = usize::try_from(count.max(1)).unwrap_or(1);

    let rendered_title = title_template
        .filter(|s| !s.trim().is_empty())
        .map(|tpl| {
            let r = EpisodeTemplateVariables::render_with_count(tpl, meta.kind, count_usize);
            EpisodeTemplateVariables::fit_episode_title(&r)
        })
        .filter(|s| !s.is_empty());
    let rendered_desc = desc_template
        .filter(|s| !s.trim().is_empty())
        .map(|tpl| EpisodeTemplateVariables::render_with_count(tpl, meta.kind, count_usize));

    let is_new: Option<(bool, bool)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        r#"UPDATE "{ep_table}" e
           SET "{count_col}" = $2,
               "{last_col}" = GREATEST(COALESCE(e."{last_col}", $3), $3),
               "{all_res_col}" = NULL,
               "title" = COALESCE($4, e."title"),
               "description" = COALESCE($5, e."description"),
               "updatedAt" = {monotonic_updated_at},
               "version" = e."version" + 1
           FROM (SELECT "title", "description", "{all_res_col}" AS "allResolvedAt"
                 FROM "{ep_table}" WHERE "_id" = $1) old
           WHERE e."_id" = $1 AND e."deletedAt" IS NULL
           RETURNING e."title" IS DISTINCT FROM old."title"
                       OR e."description" IS DISTINCT FROM old."description",
                     old."allResolvedAt" IS NOT NULL"#,
        ep_table = meta.ep_table,
        count_col = meta.ep_count_col,
        last_col = meta.ep_last_added_col,
        all_res_col = meta.all_resolved_col,
        monotonic_updated_at = MONOTONIC_ALIASED_EPISODE_UPDATED_AT_SQL,
    )))
    .bind(episode_id)
    .bind(count_i32)
    .bind(now)
    .bind(rendered_title)
    .bind(rendered_desc)
    .fetch_optional(&mut **tx)
    .await
    .map_err(pg_err("grouping"))?;
    let (are_texts_new, was_all_resolved) = is_new.unwrap_or_default();
    if are_texts_new {
        let episode = (project_id, episode_id);
        queue_pages_of_new_texts(tx, meta.kind, episode)
            .await
            .map_err(pg_err("grouping"))?;
    }
    if was_all_resolved {
        added.episode_columns.push(meta.all_resolved_col);
    }
    Ok(added)
}

/// An alert episode's flapping once a rule put an alert in it (Node's
/// `evaluateAndUpdateEpisodeFlapping`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct EpisodeFlapping {
    /// It flaps: it did already, or `flappingAlertCountThreshold` alerts joined it within
    /// `flappingWindowMinutes`.
    pub(super) is_flapping: bool,
    /// It started to with this alert: how many alerts joined it within the window.
    pub(super) entered_with: Option<i64>,
    /// It had flapped before, until a time that is taken off it now.
    had_ended: bool,
}

/// Evaluates an alert episode's flapping under the grouping lock, once the alert is in it: an open
/// one flapping already stays so; one that `flappingAlertCountThreshold` alerts joined within
/// `flappingWindowMinutes` starts to, and is marked so from now. One that `was_resolved` before the
/// alert joined it had stopped to, whatever its mark says.
pub(super) async fn evaluate_pg_alert_flapping_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    episode_id: Uuid,
    rule: &PgGroupingRule,
    now: DateTime<Utc>,
    was_resolved: bool,
) -> Result<EpisodeFlapping, DomainError> {
    let was_flapping: bool = sqlx::query_scalar(
        r#"SELECT COALESCE("isFlapping", FALSE) FROM "AlertEpisode" WHERE "_id" = $1"#,
    )
    .bind(episode_id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(pg_err("grouping"))?
    .unwrap_or(false);
    if was_flapping && !was_resolved {
        return Ok(EpisodeFlapping {
            is_flapping: true,
            ..EpisodeFlapping::default()
        });
    }

    let cutoff = now - Duration::minutes(rule.flapping_window_minutes.max(1));
    let recent_members: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*)::bigint
           FROM "AlertEpisodeMember"
           WHERE "alertEpisodeId" = $1
             AND "deletedAt" IS NULL
             AND COALESCE("addedAt", "createdAt") >= $2"#,
    )
    .bind(episode_id)
    .bind(cutoff)
    .fetch_one(&mut **tx)
    .await
    .map_err(pg_err("grouping"))?;

    let threshold_i64 = i64::try_from(rule.flapping_threshold.max(1)).unwrap_or(3);
    if recent_members < threshold_i64 {
        return Ok(EpisodeFlapping::default());
    }
    let had_ended: Option<bool> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        r#"UPDATE "AlertEpisode" e
           SET "isFlapping" = TRUE,
               "flappingDetectedAt" = $2,
               "flappingResolvedAt" = NULL,
               "updatedAt" = {MONOTONIC_ALIASED_EPISODE_UPDATED_AT_SQL},
               "version" = e."version" + 1
           FROM (SELECT "flappingResolvedAt" FROM "AlertEpisode" WHERE "_id" = $1) old
           WHERE e."_id" = $1 AND e."deletedAt" IS NULL
           RETURNING old."flappingResolvedAt" IS NOT NULL"#
    )))
    .bind(episode_id)
    .bind(now)
    .fetch_optional(&mut **tx)
    .await
    .map_err(pg_err("grouping"))?;
    Ok(EpisodeFlapping {
        is_flapping: true,
        entered_with: Some(recent_members),
        had_ended: had_ended.unwrap_or(false),
    })
}

/// The entry of an alert episode that started to flap, in Node's words: how many alerts arrived
/// how fast, and what its flapping holds back.
pub(super) async fn tell_flapping(
    service: &PgService,
    project_id: Uuid,
    episode_id: Uuid,
    rule: &PgGroupingRule,
    flapping: EpisodeFlapping,
) {
    let Some(alerts) = flapping.entered_with else {
        return;
    };
    let mut changed = vec!["isFlapping", "flappingDetectedAt"];
    if flapping.had_ended {
        changed.push("flappingResolvedAt");
    }
    service
        .announce_update("AlertEpisode", &[episode_id], &changed)
        .await;
    let record = WorkspaceRecord::new(
        project_id.to_string(),
        WorkspaceEventType::AlertEpisode,
        episode_id.to_string(),
    );
    let entry = RecordEntry::new(
        AlertEpisodeFeedEventType::EPISODE_UPDATED.as_str(),
        format!(
            "⚠️ **Flapping detected** — {alerts} alerts arrived within {} minutes.",
            rule.flapping_window_minutes.max(1)
        ),
    )
    .more_information(Some(format!(
        "Auto-resolve will wait at least **{} minutes** after all alerts resolve, and extra reopen notifications are dampened until this episode stabilizes.",
        rule.flapping_cooldown_minutes.max(1)
    )))
    .color(YELLOW_500);
    // A failure is logged by the writer, and fails no grouping.
    let _ = RecordFeeds::default().write(service, &record, entry).await;
}

pub(super) async fn copy_rule_relations_to_episode_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    kind: EpisodeKind,
    episode_id: Uuid,
    handed_over: &RuleHandOver,
) -> Result<(), DomainError> {
    let (lbl_tbl, pol_tbl, ep_col) = match kind {
        EpisodeKind::Incident => (
            "IncidentEpisodeLabel",
            "IncidentEpisodeOnCallDutyPolicy",
            "incidentEpisodeId",
        ),
        EpisodeKind::Alert => (
            "AlertEpisodeLabel",
            "AlertEpisodeOnCallDutyPolicy",
            "alertEpisodeId",
        ),
    };

    for &lid in &handed_over.label_ids {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "{lbl_tbl}" ("{ep_col}", "labelId")
               VALUES ($1, $2) ON CONFLICT DO NOTHING"#
        )))
        .bind(episode_id)
        .bind(lid)
        .execute(&mut **tx)
        .await
        .map_err(pg_err("grouping"))?;
    }

    for &pid in &handed_over.on_call_policy_ids {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "{pol_tbl}" ("{ep_col}", "onCallDutyPolicyId")
               VALUES ($1, $2) ON CONFLICT DO NOTHING"#
        )))
        .bind(episode_id)
        .bind(pid)
        .execute(&mut **tx)
        .await
        .map_err(pg_err("grouping"))?;
    }

    Ok(())
}

/// What a grouping rule gives the episode it opens beyond the row's own columns, kept to the
/// project's own as Node kept it (`RuleRecordScope.keepRecordsInProject`,
/// `GroupingRuleEpisodeOwners`): its episode labels and on-call policies, its Episode Owners -
/// the people it names, and its teams that are the project's - and its default assignee, only
/// while it names one of the project's teams and members. The default assignee is no owner.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(super) struct RuleHandOver {
    pub(super) label_ids: Vec<Uuid>,
    pub(super) on_call_policy_ids: Vec<Uuid>,
    pub(super) owner_user_ids: Vec<Uuid>,
    pub(super) owner_team_ids: Vec<Uuid>,
    pub(super) assignee_user_id: Option<Uuid>,
    pub(super) assignee_team_id: Option<Uuid>,
}

/// The key under which a create hands over what a grouping rule gives the episode
/// (`GROUPING_RULE_ADDITIONS_KEY`).
pub const GROUPING_RULE_ADDITIONS_KEY: &str = "groupingRuleAdditions";

/// How many milliseconds after each other the entries are dated that the feed of an episode opens
/// with, when a grouping rule opens it: that it was created, by which rule, and the records it was
/// opened with. The Dashboard sorts a feed by its dates alone.
pub(crate) const OPENING_ENTRIES_APART_MS: i64 = 1;

impl RuleHandOver {
    pub(super) async fn read(
        tx: &mut Transaction<'_, Postgres>,
        project_id: Uuid,
        rule: &PgGroupingRule,
    ) -> Result<Self, DomainError> {
        let assignee_team: Vec<Uuid> = rule.default_assign_to_team_id.into_iter().collect();
        let assignee_team_id = ids_in_project(tx, "Team", project_id, &assignee_team)
            .await?
            .into_iter()
            .next();
        let assignee_user_id = match rule.default_assign_to_user_id {
            Some(user_id) => {
                let is_member: bool = sqlx::query_scalar(
                    r#"SELECT EXISTS(
                           SELECT 1 FROM "TeamMember"
                           WHERE "projectId" = $1 AND "userId" = $2
                             AND COALESCE("hasAcceptedInvitation", FALSE) = TRUE
                             AND "deletedAt" IS NULL
                       )"#,
                )
                .bind(project_id)
                .bind(user_id)
                .fetch_one(&mut **tx)
                .await
                .map_err(pg_err("grouping"))?;
                is_member.then_some(user_id)
            }
            None => None,
        };
        let mut owner_user_ids = Vec::new();
        for &user_id in &rule.episode_owner_user_ids {
            if !owner_user_ids.contains(&user_id) {
                owner_user_ids.push(user_id);
            }
        }
        Ok(Self {
            label_ids: ids_in_project(tx, "Label", project_id, &rule.episode_label_ids).await?,
            on_call_policy_ids: ids_in_project(
                tx,
                "OnCallDutyPolicy",
                project_id,
                &rule.on_call_policy_ids,
            )
            .await?,
            owner_user_ids,
            owner_team_ids: ids_in_project(tx, "Team", project_id, &rule.episode_owner_team_ids)
                .await?,
            assignee_user_id,
            assignee_team_id,
        })
    }

    /// What the episode's create carries for its hooks: the Episode Owners, told they were added
    /// as any owner is (`HandedOverOwners`), and its "Episode Created by grouping rule" entry
    /// (`GroupingRuleEpisodeAdditions`).
    pub(super) fn misc_data_props(&self, created_entry: &CreatedByRuleEntry) -> Map<String, Value> {
        let mut misc = Map::new();
        if !self.owner_user_ids.is_empty() || !self.owner_team_ids.is_empty() {
            let ids = |ids: &[Uuid]| ids.iter().map(Uuid::to_string).collect::<Vec<_>>();
            misc.insert("ownerUsers".to_string(), json!(ids(&self.owner_user_ids)));
            misc.insert("ownerTeams".to_string(), json!(ids(&self.owner_team_ids)));
            misc.insert("notifyOwners".to_string(), json!(true));
        }
        misc.insert(
            GROUPING_RULE_ADDITIONS_KEY.to_string(),
            json!({
                "createdEntry": {
                    "feedInfoInMarkdown": created_entry.feed_info,
                    "moreInformationInMarkdown": created_entry.more_info,
                }
            }),
        );
        misc
    }
}

/// Those of `ids` that are live rows of `table` in the project, in their order.
pub(super) async fn ids_in_project(
    tx: &mut Transaction<'_, Postgres>,
    table: &str,
    project_id: Uuid,
    ids: &[Uuid],
) -> Result<Vec<Uuid>, DomainError> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let found: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        r#"SELECT "_id" FROM "{table}"
           WHERE "_id" = ANY($1::uuid[]) AND "projectId" = $2 AND "deletedAt" IS NULL"#
    )))
    .bind(ids)
    .bind(project_id)
    .fetch_all(&mut **tx)
    .await
    .map_err(pg_err("grouping"))?;
    let mut kept = Vec::new();
    for id in ids {
        if found.contains(id) && !kept.contains(id) {
            kept.push(*id);
        }
    }
    if kept.len() < ids.len() {
        tracing::warn!(
            project_id = %project_id,
            table,
            "a grouping rule names records that are not in its project; the episode it opens is not given them"
        );
    }
    Ok(kept)
}

/// The episode's "Episode Created by grouping rule" entry (`getCreatedByRuleEntry`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct CreatedByRuleEntry {
    pub(super) feed_info: String,
    pub(super) more_info: String,
}

/// What a private record's title reads where the new episode's feed shows its key.
pub(super) const PRIVATE_INCIDENT_TITLE_GROUPING_KEY_PART: &str = "title:(private incident)";
pub(super) const PRIVATE_ALERT_TITLE_GROUPING_KEY_PART: &str = "title:(private alert)";

/// The rule, its grouping key, how it groups, its window and how many records open an episode:
/// what the episode's entry says beside it, in Node's words.
pub(super) fn created_by_rule_entry(
    kind: EpisodeKind,
    rule: &PgGroupingRule,
    raw_grouping_key: &str,
    title: &str,
    is_private: bool,
) -> CreatedByRuleEntry {
    let (noun, title_part, private_title_part, opening) = match kind {
        EpisodeKind::Incident => (
            "Incident",
            "Incident Title",
            PRIVATE_INCIDENT_TITLE_GROUPING_KEY_PART,
            "**Episode Created** by grouping rule **",
        ),
        EpisodeKind::Alert => (
            "Alert",
            "Alert Title",
            PRIVATE_ALERT_TITLE_GROUPING_KEY_PART,
            "🔔 **Episode Created** by grouping rule **",
        ),
    };
    let labels_part = format!("{noun} Labels");
    let mut group_by: Vec<&str> = Vec::new();
    for (is_grouped, part) in [
        (rule.group_by_monitor, "Monitor"),
        (rule.group_by_severity, "Severity"),
        (rule.group_by_title, title_part),
        (rule.group_by_labels, labels_part.as_str()),
        (rule.group_by_monitor_labels, "Monitor Labels"),
        (rule.group_by_connected_services, "Connected Services"),
        (rule.group_by_affected_resource, "Affected Resource"),
        (
            kind == EpisodeKind::Alert && rule.group_by_series_fingerprint,
            "Alert Series",
        ),
    ] {
        if is_grouped {
            group_by.push(part);
        }
    }
    let plural = noun.to_lowercase();
    let grouping = if group_by.is_empty() {
        format!("Grouping all matching {plural}s together")
    } else {
        format!("Grouping by: {}", group_by.join(", "))
    };
    // A private record's title is not the episode's to show.
    let shown_key = if is_private && rule.group_by_title && !title.is_empty() {
        raw_grouping_key.replace(
            &EpisodeGroupingKey::get_title_part(title),
            private_title_part,
        )
    } else {
        raw_grouping_key.to_string()
    };
    let rule_name = rule
        .name
        .as_deref()
        .filter(|name| !name.is_empty())
        .unwrap_or("Unnamed Rule");
    let mut more_info = FeedMarkdown::template(
        &["**Rule:** ", "\n\n**Grouping Key:** ", "\n\n**", "**"],
        &[
            MarkdownArg::Text(rule_name),
            MarkdownArg::Text(&shown_key),
            MarkdownArg::Text(&grouping),
        ],
    )
    .into_string();
    if rule.enable_time_window {
        if let Some(minutes) = rule
            .time_window_minutes_stored
            .filter(|minutes| *minutes != 0)
        {
            more_info.push_str(&format!("\n\n**Time Window:** {minutes} minutes"));
        }
    }
    let to_open = if rule.enable_minimum_count {
        rule.minimum_count.max(1)
    } else {
        1
    };
    if to_open > 1 {
        more_info.push_str(&format!(
            "\n\n**Opened once:** {to_open} matching {plural}s were ongoing"
        ));
    }
    CreatedByRuleEntry {
        feed_info: FeedMarkdown::template(&[opening, "**"], &[MarkdownArg::Text(rule_name)])
            .into_string(),
        more_info,
    }
}

/// Announces a row the engine wrote as its create would have ([`PgService::announce_create`]).
/// Says whether that came to its end; a failure is logged, as Node logged a failed step of a
/// create's chain.
pub(super) async fn announce(
    service: &PgService,
    table_name: &str,
    id: Uuid,
    create_by: CreateBy,
) -> bool {
    let Some(table) = find_table(table_name) else {
        return true;
    };
    match service.announce_create(table, id, create_by).await {
        Ok(_) => true,
        Err(error) => {
            tracing::error!(
                table = table_name,
                record_id = %id,
                error = %error,
                "a record the grouping engine wrote could not be announced as created"
            );
            false
        }
    }
}

/// The misc prop that tells a member's create its caller writes one entry for all the records it
/// added at once (`EpisodeMembersBatch`).
pub const EPISODE_MEMBERS_ADDED_TOGETHER: &str = "episodeMembersAddedTogether";

/// Raises an episode to the severity of a record that its grouping rule put in it, when that is the
/// more severe (`updateEpisodeSeverity` in Node's grouping engines). An update through `service`,
/// once the record is in: the episode's feed says so, and a policy of it that waits pages now where
/// a rule for the new severity lets it.
pub(super) async fn raise_to_severity_of(
    service: &PgService,
    pool: &PgPool,
    meta: PgEpisodeMeta,
    (project_id, episode_id): (Uuid, Uuid),
    record_id: Uuid,
) -> Result<(), DomainError> {
    raise_episode_severity_via_service(
        pool,
        service,
        meta.kind == EpisodeKind::Incident,
        project_id,
        episode_id,
        &[record_id],
        &InteractionProps::root(),
    )
    .await?;
    Ok(())
}

/// Announces the members the engine put in an episode as their creates would have, with what that
/// changed in the records and the episode, and what the records' feeds say of it since.
pub(super) async fn announce_members(
    service: &PgService,
    meta: PgEpisodeMeta,
    added: &AddedMembers,
) {
    service
        .announce_update(meta.rec_table, &added.moved, &[meta.ep_col])
        .await;
    service
        .announce_update(meta.ep_table, &[added.episode_id], &added.episode_columns)
        .await;
    for &member_id in added.iter() {
        let mut create_by = CreateBy::new(PgRow::new(), InteractionProps::root());
        create_by
            .misc_data_props
            .insert(EPISODE_MEMBERS_ADDED_TOGETHER.to_string(), json!(true));
        announce(service, meta.member_table, member_id, create_by).await;
    }
    if let Some((feed, entries)) = &added.joined_entries {
        service.announce_insert(feed, entries).await;
    }
}

/// Writes in the feed of each record that the engine put in an episode which one it joined, and has
/// the episode's feed and channels told of them at `added_at`, together with those that follow
/// within seconds (`EpisodeMembersAddedPost`). All of it is there once `tx` is committed, whatever
/// becomes of this server.
pub(super) async fn tell_members_added_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    meta: PgEpisodeMeta,
    project_id: Uuid,
    added: &mut AddedMembers,
    added_at: DateTime<Utc>,
) -> Result<(), DomainError> {
    if added.is_empty() {
        return Ok(());
    }
    write_joined_entries_in_tx(tx, meta, added).await?;
    let record_ids: Vec<String> = added.record_ids.iter().map(Uuid::to_string).collect();
    let member_type = match meta.kind {
        EpisodeKind::Incident => "Incident",
        EpisodeKind::Alert => "Alert",
    };
    gather_episode_members_added_post(
        tx,
        &project_id.to_string(),
        member_type,
        &added.episode_id.to_string(),
        &record_ids,
        added_at,
    )
    .await
    .map_err(pg_err("grouping"))
}

/// Writes in the feed of each of the records `added` which episode it joined.
async fn write_joined_entries_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    meta: PgEpisodeMeta,
    added: &mut AddedMembers,
) -> Result<(), DomainError> {
    let episode: Option<Value> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        r#"SELECT to_jsonb(e) FROM (
               SELECT "episodeNumber", "episodeNumberWithPrefix", "title", "isPrivate"
               FROM "{ep_table}" WHERE "_id" = $1
           ) e"#,
        ep_table = meta.ep_table,
    )))
    .bind(added.episode_id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(pg_err("grouping"))?;
    let entry = episode
        .as_ref()
        .and_then(Value::as_object)
        .and_then(|episode| joined_entry(meta.ep_type, episode));
    let Some(entry) = entry else {
        return Ok(());
    };
    let feed_ids: Vec<Uuid> = (0..added.ids.len()).map(|_| Uuid::now_v7()).collect();
    let ids: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        r#"WITH rows AS (
               SELECT m."projectId", m."{rec_col}" AS "recordId", m."addedAt",
                      ROW_NUMBER() OVER () AS rn
               FROM "{members}" m
               WHERE m."_id" = ANY($1::uuid[]) AND m."deletedAt" IS NULL
           ),
           ids AS (
               SELECT id, ord
               FROM UNNEST($5::uuid[]) WITH ORDINALITY AS t(id, ord)
           )
           INSERT INTO "{feed}"
           ("_id", "version", "projectId", "{record_column}", "{event_type_column}",
            "feedInfoInMarkdown", "displayColor", "postedAt",
            "createdByActorType", "createdAt", "updatedAt")
           SELECT ids.id, 1, rows."projectId", rows."recordId", $2, $3, $4, rows."addedAt",
                  'System', NOW(), NOW()
           FROM rows
           JOIN ids ON ids.ord = rows.rn
           RETURNING "_id""#,
        feed = entry.feed.table,
        record_column = entry.feed.record_column,
        event_type_column = entry.feed.event_type_column,
        rec_col = meta.rec_col,
        members = meta.member_table,
    )))
    .bind(&added.ids)
    .bind(entry.event_type)
    .bind(&entry.markdown)
    .bind(entry.display_color)
    .bind(&feed_ids)
    .fetch_all(&mut **tx)
    .await
    .map_err(pg_err("grouping"))?;
    added.joined_entries = Some((entry.feed.table, ids));
    Ok(())
}

/// What an incident episode's reopen by its grouping rule says in its state timeline (Node's
/// `EPISODE_REOPENED_BY_NEW_INCIDENT`, which the Dashboard shows in its reader's language:
/// `packages/Common/Utils/Monitor/StatusChangeNotes.ts`).
pub const EPISODE_REOPENED_BY_NEW_INCIDENT: &str =
    "Reopened because a new incident joined it within its reopen window.";

/// What an alert episode's reopen by its grouping rule says (Node's `EPISODE_REOPENED_BY_NEW_ALERT`).
pub const EPISODE_REOPENED_BY_NEW_ALERT: &str =
    "Reopened because a new alert joined it within its reopen window.";

/// The misc prop that makes a row of an episode's state timeline OneUptime's reopen of it for its
/// grouping rule's reopen window: the one move back up the project's list of states the timeline
/// allows, and only on OneUptime's own create (Node's `createReopen`).
pub const GROUPING_RULE_REOPEN_KEY: &str = "isGroupingRuleReopen";

/// Whether an alert episode flaps since an alert joined it at `joined_at`: an alert that reopens it
/// tells nobody of it then. That later alerts make it flap keeps back nothing of the reopening.
pub(super) fn flaps_since(joined_at: &str) -> String {
    format!(r#"COALESCE("flappingDetectedAt" = {joined_at}, FALSE)"#)
}

/// The episode that a grouping rule reopened for the record that joined it, and when. `None` when
/// it reopened none for it, or one that flaps since, which tells nobody of it.
pub(crate) async fn read_episode_reopened_for(
    pool: &PgPool,
    kind: EpisodeKind,
    (project_id, record_id): (Uuid, Uuid),
) -> Result<Option<(Uuid, DateTime<Utc>)>, DomainError> {
    let meta = PgEpisodeMeta::for_kind(kind);
    let (root_cause, is_flapping) = match kind {
        EpisodeKind::Incident => (EPISODE_REOPENED_BY_NEW_INCIDENT, "FALSE".to_string()),
        EpisodeKind::Alert => (
            EPISODE_REOPENED_BY_NEW_ALERT,
            flaps_since(r#"member."addedAt""#),
        ),
    };
    // One that a later record joined first was reopened for that one.
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        r#"SELECT member."{ep_col}", reopen."startsAt"
           FROM "{members}" member
           JOIN "{episodes}" episode ON episode."_id" = member."{ep_col}"
             AND episode."deletedAt" IS NULL
           JOIN "{timeline}" reopen ON reopen."{ep_col}" = member."{ep_col}"
             AND reopen."rootCause" = $3 AND reopen."deletedAt" IS NULL
             AND reopen."startsAt" >= date_trunc('milliseconds', member."addedAt")
           WHERE member."{rec_col}" = $1 AND member."projectId" = $2
             AND member."matchedRuleId" IS NOT NULL AND member."deletedAt" IS NULL
             AND NOT {is_flapping}
             AND NOT EXISTS (
                 SELECT 1 FROM "{members}" later
                 WHERE later."{ep_col}" = member."{ep_col}"
                   AND later."addedAt" > member."addedAt"
                   AND later."addedAt" <= reopen."startsAt"
             )
           ORDER BY reopen."startsAt" DESC
           LIMIT 1"#,
        ep_col = meta.ep_col,
        rec_col = meta.rec_col,
        episodes = meta.ep_table,
        members = meta.member_table,
        timeline = meta.ep_timeline_table,
    )))
    .bind(record_id)
    .bind(project_id)
    .bind(root_cause)
    .fetch_optional(pool)
    .await
    .map_err(pg_err("grouping"))
}

/// An episode that a grouping rule reopens: the state it is in, the latest row of its state
/// timeline and the state of that, and how often it was reopened, which only an alert episode
/// counts.
type EpisodeToReopen = (Option<Uuid>, Option<Uuid>, Option<Uuid>, Option<i32>);

/// Reopens a resolved episode its grouping rule put a record in within its reopen window, as
/// Node's `IncidentEpisodeService.reopenEpisode` and `AlertEpisodeService.reopenEpisode` did: a row
/// of its state timeline in the project's created state, created through `service` as OneUptime's
/// reopen, so that the timeline's hooks run - the episode takes the state and is no longer
/// resolved, its feed says so, its owners are told unless `notify_owners` is false, its on-call
/// runs follow it, and its records stay where they are - then its resolved times are cleared, and
/// an alert episode's reopen is counted. An episode already in the created state (reopened another
/// way since the rule found it) is left as it is. One whose last reopen ended once its row was
/// written is reopened anew, and that row is gone. A failure is logged, as Node logged a failed
/// step of grouping a record.
///
/// Says whether the episode is known to be open now: one that is not notifies nobody of the
/// record that should have reopened it.
pub(super) async fn reopen_episode(
    service: &PgService,
    pool: &PgPool,
    meta: PgEpisodeMeta,
    project_id: Uuid,
    episode_id: Uuid,
    created_state_id: Uuid,
    notify_owners: bool,
) -> bool {
    let (state_col, root_cause) = match meta.kind {
        EpisodeKind::Incident => ("incidentStateId", EPISODE_REOPENED_BY_NEW_INCIDENT),
        EpisodeKind::Alert => ("alertStateId", EPISODE_REOPENED_BY_NEW_ALERT),
    };
    let (Some(timelines), Some(episodes)) = (
        find_table(meta.ep_timeline_table),
        find_table(meta.ep_table),
    ) else {
        return false;
    };
    let reopen_count = match meta.kind {
        EpisodeKind::Incident => "NULL::int",
        EpisodeKind::Alert => r#"COALESCE(episode."reopenCount", 0)"#,
    };
    let read: Result<Option<EpisodeToReopen>, sqlx::Error> =
        sqlx::query_as(sqlx::AssertSqlSafe(format!(
            r#"SELECT episode."{ep_state_col}", latest."_id", latest."{state_col}", {reopen_count}
               FROM "{ep_table}" episode
               LEFT JOIN LATERAL (
                   SELECT "_id", "{state_col}" FROM "{timeline}"
                   WHERE "{ep_col}" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
                   ORDER BY "startsAt" DESC NULLS LAST, "createdAt" DESC
                   LIMIT 1
               ) latest ON TRUE
               WHERE episode."_id" = $1 AND episode."deletedAt" IS NULL"#,
            ep_state_col = meta.ep_state_col,
            ep_table = meta.ep_table,
            timeline = meta.ep_timeline_table,
            ep_col = meta.ep_col,
        )))
        .bind(episode_id)
        .bind(project_id)
        .fetch_optional(pool)
        .await;
    let (state, latest_row, latest_state, reopen_count) = match read {
        Ok(Some(episode)) => episode,
        Ok(None) => return false,
        Err(error) => {
            tracing::error!(
                episode_id = %episode_id,
                error = %error,
                "an episode its grouping rule reopens could not be read"
            );
            return false;
        }
    };
    let is_created = |state: Option<Uuid>| state == Some(created_state_id);
    if let Some(row) = latest_row.filter(|_| is_created(latest_state)) {
        if is_created(state) {
            return true;
        }
        let removed = service
            .delete_one_by_id(timelines, row, false, &InteractionProps::root())
            .await;
        if let Err(error) = removed {
            tracing::error!(
                episode_id = %episode_id,
                error = %error,
                "what the last reopening of an episode left behind could not be removed"
            );
            return false;
        }
    }

    let row = PgRow::from_iter([
        ("projectId".to_string(), json!(project_id.to_string())),
        (meta.ep_col.to_string(), json!(episode_id.to_string())),
        (state_col.to_string(), json!(created_state_id.to_string())),
        ("isOwnerNotified".to_string(), json!(!notify_owners)),
        ("rootCause".to_string(), json!(root_cause)),
    ]);
    let mut create_by = CreateBy::new(row, InteractionProps::root());
    create_by
        .misc_data_props
        .insert(GROUPING_RULE_REOPEN_KEY.to_string(), json!(true));
    if let Err(error) = service.create_with(timelines, create_by).await {
        tracing::error!(
            episode_id = %episode_id,
            error = %error,
            "an episode its grouping rule reopens could not be moved into its created state"
        );
        return false;
    }

    let mut cleared = PgRow::from_iter([
        ("resolvedAt".to_string(), Value::Null),
        (meta.all_resolved_col.to_string(), Value::Null),
    ]);
    if let Some(count) = reopen_count {
        cleared.insert("reopenCount".to_string(), json!(count.saturating_add(1)));
    }
    if let Err(error) = service
        .update_one_by_id(
            episodes,
            episode_id,
            cleared,
            None,
            &InteractionProps::root(),
        )
        .await
    {
        tracing::error!(
            episode_id = %episode_id,
            error = %error,
            "the resolved times of an episode its grouping rule reopened could not be cleared"
        );
    }
    true
}
