//! Owner and runbook rule engines.

use super::*;
use ou_jobs::{runbook_execution_job, PgJobQueue};
use ou_model_hooks::runbook_execution::record_run_started;

// ============================================================================
// 2. Owner Rule Engine
// ============================================================================

pub(crate) struct OwnerRuleTableSpec {
    pub(crate) rule_table: &'static str,
    pub(crate) rule_fk: &'static str,
    title_col: &'static str,
    desc_col: &'static str,
    severity_join: Option<(&'static str, &'static str)>,
    label_filter_join: &'static str,
    monitor_join: Option<&'static str>,
    monitor_label_join: Option<&'static str>,
    creator_team_join: Option<&'static str>,
    pub(crate) owner_user_rule_join: &'static str,
    pub(crate) owner_team_rule_join: &'static str,
    has_inheritance: bool,
    record_owner_user_table: &'static str,
    record_owner_team_table: &'static str,
    record_fk: &'static str,
}

impl OwnerRuleTableSpec {
    pub(crate) const fn for_kind(kind: RuleRecordKind) -> Self {
        match kind {
            RuleRecordKind::Incident => Self {
                rule_table: "IncidentOwnerRule",
                rule_fk: "incidentOwnerRuleId",
                title_col: "incidentTitlePattern",
                desc_col: "incidentDescriptionPattern",
                severity_join: Some(("IncidentOwnerRuleIncidentSeverity", "incidentSeverityId")),
                label_filter_join: "IncidentOwnerRuleIncidentLabel",
                monitor_join: Some("IncidentOwnerRuleMonitor"),
                monitor_label_join: Some("IncidentOwnerRuleMonitorLabel"),
                creator_team_join: Some("IncidentOwnerRuleCreatorTeam"),
                owner_user_rule_join: "IncidentOwnerRuleOwnerUser",
                owner_team_rule_join: "IncidentOwnerRuleOwnerTeam",
                has_inheritance: true,
                record_owner_user_table: "IncidentOwnerUser",
                record_owner_team_table: "IncidentOwnerTeam",
                record_fk: "incidentId",
            },
            RuleRecordKind::Alert => Self {
                rule_table: "AlertOwnerRule",
                rule_fk: "alertOwnerRuleId",
                title_col: "alertTitlePattern",
                desc_col: "alertDescriptionPattern",
                severity_join: Some(("AlertOwnerRuleAlertSeverity", "alertSeverityId")),
                label_filter_join: "AlertOwnerRuleAlertLabel",
                monitor_join: Some("AlertOwnerRuleMonitor"),
                monitor_label_join: Some("AlertOwnerRuleMonitorLabel"),
                creator_team_join: Some("AlertOwnerRuleCreatorTeam"),
                owner_user_rule_join: "AlertOwnerRuleOwnerUser",
                owner_team_rule_join: "AlertOwnerRuleOwnerTeam",
                has_inheritance: true,
                record_owner_user_table: "AlertOwnerUser",
                record_owner_team_table: "AlertOwnerTeam",
                record_fk: "alertId",
            },
            RuleRecordKind::IncidentEpisode => Self {
                rule_table: "IncidentEpisodeOwnerRule",
                rule_fk: "incidentEpisodeOwnerRuleId",
                title_col: "episodeTitlePattern",
                desc_col: "episodeDescriptionPattern",
                severity_join: Some((
                    "IncidentEpisodeOwnerRuleIncidentSeverity",
                    "incidentSeverityId",
                )),
                label_filter_join: "IncidentEpisodeOwnerRuleEpisodeLabel",
                monitor_join: None,
                monitor_label_join: None,
                creator_team_join: None,
                owner_user_rule_join: "IncidentEpisodeOwnerRuleOwnerUser",
                owner_team_rule_join: "IncidentEpisodeOwnerRuleOwnerTeam",
                has_inheritance: false,
                record_owner_user_table: "IncidentEpisodeOwnerUser",
                record_owner_team_table: "IncidentEpisodeOwnerTeam",
                record_fk: "incidentEpisodeId",
            },
            RuleRecordKind::AlertEpisode => Self {
                rule_table: "AlertEpisodeOwnerRule",
                rule_fk: "alertEpisodeOwnerRuleId",
                title_col: "episodeTitlePattern",
                desc_col: "episodeDescriptionPattern",
                severity_join: Some(("AlertEpisodeOwnerRuleAlertSeverity", "alertSeverityId")),
                label_filter_join: "AlertEpisodeOwnerRuleEpisodeLabel",
                monitor_join: None,
                monitor_label_join: None,
                creator_team_join: None,
                owner_user_rule_join: "AlertEpisodeOwnerRuleOwnerUser",
                owner_team_rule_join: "AlertEpisodeOwnerRuleOwnerTeam",
                has_inheritance: false,
                record_owner_user_table: "AlertEpisodeOwnerUser",
                record_owner_team_table: "AlertEpisodeOwnerTeam",
                record_fk: "alertEpisodeId",
            },
            RuleRecordKind::ScheduledMaintenance => Self {
                rule_table: "ScheduledMaintenanceOwnerRule",
                rule_fk: "scheduledMaintenanceOwnerRuleId",
                title_col: "titlePattern",
                desc_col: "descriptionPattern",
                severity_join: None,
                label_filter_join: "ScheduledMaintenanceOwnerRuleEventLabel",
                monitor_join: Some("ScheduledMaintenanceOwnerRuleMonitor"),
                monitor_label_join: Some("ScheduledMaintenanceOwnerRuleMonitorLabel"),
                creator_team_join: None,
                owner_user_rule_join: "ScheduledMaintenanceOwnerRuleOwnerUser",
                owner_team_rule_join: "ScheduledMaintenanceOwnerRuleOwnerTeam",
                has_inheritance: true,
                record_owner_user_table: "ScheduledMaintenanceOwnerUser",
                record_owner_team_table: "ScheduledMaintenanceOwnerTeam",
                record_fk: "scheduledMaintenanceId",
            },
        }
    }
}

/// An enabled owner rule of a project, as the owner rule engine reads it: what it matches on,
/// whom it names, its Creator's Teams list (added when the creator is a member, never a match
/// condition), whether it tells them, and the resources it inherits owners from.
#[derive(Debug, Clone)]
struct OwnerRuleRow {
    id: Uuid,
    name: String,
    notify: bool,
    filter: LegacyRuleFilter,
    /// Teams listed under Creator's Team (`IncidentOwnerRuleCreatorTeam` /
    /// `AlertOwnerRuleCreatorTeam`): each one the creator belongs to is added as an owner.
    creator_team_ids: Vec<Uuid>,
    /// The switches of [`INHERITED_OWNER_SOURCES`] it turns on, by slot.
    inherits: [bool; 6],
}

/// The resources an incident, alert or maintenance owner rule can inherit owners from, one
/// switch each, by slot (in Node's `OWNER_RULE_INHERIT_SOURCES` order): the switch's column
/// alias, the source's owner tables, the column they name a resource by, and what a record's
/// feed calls the resources.
const INHERITED_OWNER_SOURCES: [(&str, &str, &str, &str, &str); 6] = [
    (
        "inhMon",
        "MonitorOwnerUser",
        "MonitorOwnerTeam",
        "monitorId",
        "monitors",
    ),
    (
        "inhHost",
        "HostOwnerUser",
        "HostOwnerTeam",
        "hostId",
        "hosts",
    ),
    (
        "inhK8s",
        "KubernetesClusterOwnerUser",
        "KubernetesClusterOwnerTeam",
        "kubernetesClusterId",
        "Kubernetes clusters",
    ),
    (
        "inhDocker",
        "DockerHostOwnerUser",
        "DockerHostOwnerTeam",
        "dockerHostId",
        "Docker hosts",
    ),
    (
        "inhPodman",
        "PodmanHostOwnerUser",
        "PodmanHostOwnerTeam",
        "podmanHostId",
        "Podman hosts",
    ),
    (
        "inhSvc",
        "ServiceOwnerUser",
        "ServiceOwnerTeam",
        "serviceId",
        "services",
    ),
];

/// The project's enabled owner rules of `kind`, in the order the engine runs them (oldest
/// first), with what each matches on and adds.
async fn load_owner_rules(
    pool: &PgPool,
    spec: &OwnerRuleTableSpec,
    project_id: Uuid,
    only: Option<Uuid>,
) -> Result<Vec<OwnerRuleRow>, DomainError> {
    let extra_cols = if spec.has_inheritance {
        r#", "monitorNamePattern", "monitorDescriptionPattern",
             COALESCE("inheritOwnersFromMonitors", FALSE) AS "inhMon",
             COALESCE("inheritOwnersFromHosts", FALSE) AS "inhHost",
             COALESCE("inheritOwnersFromKubernetesClusters", FALSE) AS "inhK8s",
             COALESCE("inheritOwnersFromDockerHosts", FALSE) AS "inhDocker",
             COALESCE("inheritOwnersFromServices", FALSE) AS "inhSvc",
             COALESCE("inheritOwnersFromPodmanHosts", FALSE) AS "inhPodman""#
    } else {
        r#", NULL::text AS "monitorNamePattern", NULL::text AS "monitorDescriptionPattern",
             FALSE AS "inhMon", FALSE AS "inhHost", FALSE AS "inhK8s",
             FALSE AS "inhDocker", FALSE AS "inhSvc", FALSE AS "inhPodman""#
    };

    let sql = format!(
        r#"SELECT "_id", "name", "criteria", COALESCE("notifyOwners", TRUE) AS "notifyOwners",
                  "{title}" AS "titlePattern",
                  "{desc}" AS "descPattern"
                  {extra_cols}
           FROM "{table}"
           WHERE "projectId" = $1
             AND "deletedAt" IS NULL
             AND "isEnabled" = TRUE
             AND ($2::uuid IS NULL OR "_id" = $2)
           ORDER BY "createdAt" ASC, "_id" ASC"#,
        title = spec.title_col,
        desc = spec.desc_col,
        table = spec.rule_table,
    );
    let rows = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(project_id)
        .bind(only)
        .fetch_all(pool)
        .await
        .map_err(|e| pg_failed(spec.rule_table, e))?;
    if rows.is_empty() {
        return Ok(Vec::new());
    }

    let mut rule_ids = Vec::with_capacity(rows.len());
    for row in &rows {
        rule_ids.push(
            row.try_get::<Uuid, _>("_id")
                .map_err(|e| pg_failed("apply_owner_rules._id", e))?,
        );
    }

    let sevs_by_rule = match spec.severity_join {
        Some((tbl, col)) => load_rule_join_sets(pool, tbl, spec.rule_fk, col, &rule_ids).await?,
        None => HashMap::new(),
    };
    let filter_labels_by_rule = load_rule_join_sets(
        pool,
        spec.label_filter_join,
        spec.rule_fk,
        "labelId",
        &rule_ids,
    )
    .await?;
    let mons_by_rule = match spec.monitor_join {
        Some(tbl) => load_rule_join_sets(pool, tbl, spec.rule_fk, "monitorId", &rule_ids).await?,
        None => HashMap::new(),
    };
    let mon_labels_by_rule = match spec.monitor_label_join {
        Some(tbl) => load_rule_join_sets(pool, tbl, spec.rule_fk, "labelId", &rule_ids).await?,
        None => HashMap::new(),
    };
    // Creator's Teams are added as owners when the creator belongs to them (`CreatorTeams.pick`),
    // never used as a matching condition; Owning Teams (`IncidentOwnerRuleOwningTeam`) control
    // who may edit/delete the rule (`TeamOwnedRulePermission`), never whether the rule matches.
    let creator_teams_by_rule = match spec.creator_team_join {
        Some(tbl) => load_rule_join_vecs(pool, tbl, spec.rule_fk, "teamId", &rule_ids).await?,
        None => HashMap::new(),
    };

    let mut rules = Vec::with_capacity(rows.len());
    for row in rows {
        let rule_id: Uuid = row
            .try_get("_id")
            .map_err(|e| pg_failed("apply_owner_rules.rule_id", e))?;
        let notify: bool = row.try_get("notifyOwners").unwrap_or(true);
        let filter = LegacyRuleFilter {
            criteria: row.try_get("criteria").ok().flatten(),
            severity_ids: sevs_by_rule.get(&rule_id).cloned().unwrap_or_default(),
            label_ids: filter_labels_by_rule
                .get(&rule_id)
                .cloned()
                .unwrap_or_default(),
            monitor_ids: mons_by_rule.get(&rule_id).cloned().unwrap_or_default(),
            monitor_label_ids: mon_labels_by_rule
                .get(&rule_id)
                .cloned()
                .unwrap_or_default(),
            title_pattern: row
                .try_get::<Option<String>, _>("titlePattern")
                .ok()
                .flatten()
                .filter(|s| !s.trim().is_empty()),
            description_pattern: row
                .try_get::<Option<String>, _>("descPattern")
                .ok()
                .flatten()
                .filter(|s| !s.trim().is_empty()),
            monitor_name_pattern: row
                .try_get::<Option<String>, _>("monitorNamePattern")
                .ok()
                .flatten()
                .filter(|s| !s.trim().is_empty()),
            monitor_description_pattern: row
                .try_get::<Option<String>, _>("monitorDescriptionPattern")
                .ok()
                .flatten()
                .filter(|s| !s.trim().is_empty()),
            ..LegacyRuleFilter::default()
        };
        let mut inherits = [false; 6];
        for (slot, (column, ..)) in INHERITED_OWNER_SOURCES.iter().enumerate() {
            inherits[slot] = row.try_get::<bool, _>(*column).unwrap_or(false);
        }
        rules.push(OwnerRuleRow {
            id: rule_id,
            name: row
                .try_get::<Option<String>, _>("name")
                .ok()
                .flatten()
                .unwrap_or_default(),
            notify,
            filter,
            creator_team_ids: creator_teams_by_rule
                .get(&rule_id)
                .cloned()
                .unwrap_or_default(),
            inherits,
        });
    }
    Ok(rules)
}

/// One owner rule that matched a record, and everyone it adds: the people and teams it names,
/// the listed Creator's Teams the creator belongs to, and the owners of the resources it inherits
/// from, each once (Node's `OwnerRulePlanEntry`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnerRulePlanEntry {
    /// The rule.
    pub rule_id: Uuid,
    /// Its name, as the project wrote it ("" for none).
    pub rule_name: String,
    /// Whether the people and teams it adds are told (its Notify Owners).
    pub notify: bool,
    /// The people it adds: those it names, then those it inherits.
    pub user_ids: Vec<Uuid>,
    /// The teams it adds: those it names, then the creator's teams it picks, then those it inherits.
    pub team_ids: Vec<Uuid>,
    /// Of those teams, the ones it adds as the creator's team (`creatorTeamIds`).
    pub creator_team_ids: Vec<Uuid>,
}

/// What a record's owner rules will add, worked out before anything is written (Node's
/// `OwnerRulePlan`): each rule that matched, in the order they ran, and who it adds; and
/// everyone the rules add, each with whether they are told.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OwnerRulePlan {
    /// At least one rule matched, whether or not it adds anyone.
    pub any_rule_matched: bool,
    /// The rules that matched and add something, in the order they ran, with whom each adds.
    pub entries: Vec<OwnerRulePlanEntry>,
    /// Everyone the rules add, and whether they are told.
    pub users_to_add: HashMap<Uuid, bool>,
    /// Every team the rules add, and whether it is told.
    pub teams_to_add: HashMap<Uuid, bool>,
    /// The people and teams the rules pass on from the record's resources, by slot of
    /// [`INHERITED_OWNER_SOURCES`].
    inherited: [(Vec<Uuid>, Vec<Uuid>); 6],
}

impl OwnerRulePlan {
    /// Where owners of the plan come from beside the rules' own lists, as the record's feed says
    /// it: only what brought one of the owners `added`.
    fn sources_of(&self, added: &OwnersAdded) -> OwnerSources {
        let is_added = |ids: &[String], id: &Uuid| ids.contains(&id.to_string());
        let inherited = INHERITED_OWNER_SOURCES
            .iter()
            .zip(&self.inherited)
            .filter(|(_, (users, teams))| {
                users.iter().any(|user| is_added(&added.user_ids, user))
                    || teams.iter().any(|team| is_added(&added.team_ids, team))
            })
            .map(|((.., resources), _)| *resources)
            .collect();
        let mut creator_teams = self.entries.iter().flat_map(|rule| &rule.creator_team_ids);
        OwnerSources {
            inherited,
            has_creator_teams: creator_teams.any(|team| is_added(&added.team_ids, team)),
        }
    }
}

/// Which of `rules` match `subject`, and whom each of them adds - read, never written. The
/// create and the change of a record ([`apply_owner_rules`]) and the create form's preview
/// ([`plan_owner_rules_for_subject`]) all go through here, so the preview says what the rules
/// do when the record is written.
async fn plan_owner_rules(
    pool: &PgPool,
    spec: &OwnerRuleTableSpec,
    rules: &[OwnerRuleRow],
    subject: &RuleSubject,
) -> Result<OwnerRulePlan, DomainError> {
    let mut plan = OwnerRulePlan::default();
    if rules.is_empty() {
        return Ok(plan);
    }
    let rule_ids: Vec<Uuid> = rules.iter().map(|rule| rule.id).collect();
    let rule_users = load_rule_join_vecs(
        pool,
        spec.owner_user_rule_join,
        spec.rule_fk,
        "userId",
        &rule_ids,
    )
    .await?;
    let rule_teams = load_rule_join_vecs(
        pool,
        spec.owner_team_rule_join,
        spec.rule_fk,
        "teamId",
        &rule_ids,
    )
    .await?;

    // Node's `OwnerRulePlanBuilder`: a single `inheritNotify` flag across all matched rules that
    // inherit from any source — inherited owners are notified when any matched rule that inherits
    // has `notifyOwners` enabled.
    let mut inherit_notify: Option<bool> = None;
    let mut inherited_sources = [false; 6];
    let mut matched: Vec<(&OwnerRuleRow, Vec<Uuid>)> = Vec::new();

    for rule in rules {
        if !matches_rule(&rule.filter, subject) {
            continue;
        }
        plan.any_rule_matched = true;
        let notify = rule.notify;
        let named_users = rule_users.get(&rule.id).map_or(&[][..], Vec::as_slice);
        let named_teams = rule_teams.get(&rule.id).map_or(&[][..], Vec::as_slice);
        // `CreatorTeams.pick`: teams the rule lists that the creator is an accepted member of,
        // in the rule's order (empty when the event has no creator).
        let picked_creator_teams: Vec<Uuid> = if subject.created_by_user_id.is_some() {
            let mut picked = Vec::new();
            for &tid in &rule.creator_team_ids {
                if subject.creator_team_ids.contains(&tid) && !picked.contains(&tid) {
                    picked.push(tid);
                }
            }
            picked
        } else {
            Vec::new()
        };
        let rule_inherits_any = rule.inherits.iter().any(|&v| v);
        if rule_inherits_any {
            inherit_notify = Some(inherit_notify.unwrap_or(false) || notify);
            for (slot, &inherits) in rule.inherits.iter().enumerate() {
                if inherits {
                    inherited_sources[slot] = true;
                }
            }
        }
        let adds_something = !named_users.is_empty()
            || !named_teams.is_empty()
            || !rule.creator_team_ids.is_empty()
            || rule_inherits_any;
        if !adds_something {
            continue;
        }
        for &uid in named_users {
            plan.users_to_add
                .entry(uid)
                .and_modify(|n| *n |= notify)
                .or_insert(notify);
        }
        for &tid in named_teams.iter().chain(picked_creator_teams.iter()) {
            plan.teams_to_add
                .entry(tid)
                .and_modify(|n| *n |= notify)
                .or_insert(notify);
        }
        matched.push((rule, picked_creator_teams));
    }

    // Who owns the record's resources, for the sources a matching rule inherits from.
    let monitor_ids: Vec<Uuid> = subject.monitors.iter().map(|m| m.id).collect();
    let source_ids: [&[Uuid]; 6] = [
        &monitor_ids,
        &subject.host_ids,
        &subject.k8s_cluster_ids,
        &subject.docker_host_ids,
        &subject.podman_host_ids,
        &subject.service_ids,
    ];
    let notify_inherited = inherit_notify.unwrap_or(false);
    let mut inherited: [(Vec<Uuid>, Vec<Uuid>); 6] = Default::default();
    for (slot, (_, user_tbl, team_tbl, fk_col, _)) in INHERITED_OWNER_SOURCES.iter().enumerate() {
        if !inherited_sources[slot] {
            continue;
        }
        let ids = source_ids[slot];
        if ids.is_empty() {
            continue;
        }
        let inh_users: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT DISTINCT "userId"
               FROM "{user_tbl}"
               WHERE "projectId" = $1 AND "{fk_col}" = ANY($2) AND "deletedAt" IS NULL"#
        )))
        .bind(subject.project_id)
        .bind(ids)
        .fetch_all(pool)
        .await
        .map_err(|e| pg_failed(user_tbl, e))?;
        for &uid in &inh_users {
            plan.users_to_add
                .entry(uid)
                .and_modify(|n| *n |= notify_inherited)
                .or_insert(notify_inherited);
        }
        let inh_teams: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT DISTINCT "teamId"
               FROM "{team_tbl}"
               WHERE "projectId" = $1 AND "{fk_col}" = ANY($2) AND "deletedAt" IS NULL"#
        )))
        .bind(subject.project_id)
        .bind(ids)
        .fetch_all(pool)
        .await
        .map_err(|e| pg_failed(team_tbl, e))?;
        for &tid in &inh_teams {
            plan.teams_to_add
                .entry(tid)
                .and_modify(|n| *n |= notify_inherited)
                .or_insert(notify_inherited);
        }
        inherited[slot] = (inh_users, inh_teams);
    }

    for (rule, picked_creator_teams) in matched {
        let mut user_ids: Vec<Uuid> = Vec::new();
        let mut team_ids: Vec<Uuid> = Vec::new();
        let push = |ids: &mut Vec<Uuid>, id: Uuid| {
            if !ids.contains(&id) {
                ids.push(id);
            }
        };
        for &uid in rule_users.get(&rule.id).map_or(&[][..], Vec::as_slice) {
            push(&mut user_ids, uid);
        }
        for &tid in rule_teams.get(&rule.id).map_or(&[][..], Vec::as_slice) {
            push(&mut team_ids, tid);
        }
        for &tid in &picked_creator_teams {
            push(&mut team_ids, tid);
        }
        for (slot, inherits) in rule.inherits.iter().enumerate() {
            if !*inherits {
                continue;
            }
            for &uid in &inherited[slot].0 {
                push(&mut user_ids, uid);
            }
            for &tid in &inherited[slot].1 {
                push(&mut team_ids, tid);
            }
        }
        plan.entries.push(OwnerRulePlanEntry {
            rule_id: rule.id,
            rule_name: rule.name.clone(),
            notify: rule.notify,
            user_ids,
            team_ids,
            creator_team_ids: picked_creator_teams,
        });
    }
    plan.inherited = inherited;
    Ok(plan)
}

/// What the project's enabled `*OwnerRule` rules of `kind` would add to `subject`, a record not
/// written yet (the one a create form holds), worked out by the plan [`apply_owner_rules`]
/// carries out - and nothing written.
pub async fn plan_owner_rules_for_subject(
    pool: &PgPool,
    kind: RuleRecordKind,
    subject: &RuleSubject,
) -> Result<OwnerRulePlan, DomainError> {
    let spec = OwnerRuleTableSpec::for_kind(kind);
    let rules = load_owner_rules(pool, &spec, subject.project_id, None).await?;
    plan_owner_rules(pool, &spec, &rules, subject).await
}

/// Evaluates all enabled `*OwnerRule` rules for `record_id` and adds matching owner users
/// and teams through `service` (honoring `notifyOwners` and resource owner inheritance). The
/// record's feed says which rules did, and whom they could not add.
///
/// # Errors
///
/// When an owner could not be added whom another try may add; the others are.
pub async fn apply_owner_rules(
    pool: &PgPool,
    service: &PgService,
    kind: RuleRecordKind,
    project_id: Uuid,
    record_id: Uuid,
) -> Result<usize, DomainError> {
    let rules = RuleApplication::on_create();
    let record = (project_id, record_id);
    let outcome = apply_chosen_owner_rules(pool, service, kind, record, &rules).await?;
    owners_gained(&outcome)
}

/// How many owners the record gained, or the error that says that another try may add more.
fn owners_gained(outcome: &RuleOutcome) -> Result<usize, DomainError> {
    if outcome.may_yet_add {
        return Err(DomainError::Internal(
            "Not every owner that the rules name could be added.".to_string(),
        ));
    }
    Ok(outcome.added)
}

/// [`apply_owner_rules`] once more, on a record that changed. `what_changed` is what its feed says
/// about it ([`changed_in_words`](crate::rule_entries::changed_in_words)).
pub(crate) async fn apply_owner_rules_again(
    pool: &PgPool,
    service: &PgService,
    kind: RuleRecordKind,
    record: (Uuid, Uuid),
    what_changed: &'static str,
) -> Result<usize, DomainError> {
    let rules = RuleApplication {
        occasion: RuleOccasion::Changed(what_changed),
        ..RuleApplication::on_create()
    };
    let outcome = apply_chosen_owner_rules(pool, service, kind, record, &rules).await?;
    owners_gained(&outcome)
}

/// [`apply_owner_rules`], of the rules `chosen` names: whether one matched, and how many owners
/// the record gained.
pub(crate) async fn apply_chosen_owner_rules(
    pool: &PgPool,
    service: &PgService,
    kind: RuleRecordKind,
    (project_id, record_id): (Uuid, Uuid),
    chosen: &RuleApplication,
) -> Result<RuleOutcome, DomainError> {
    let mut outcome = RuleOutcome::default();
    let spec = OwnerRuleTableSpec::for_kind(kind);
    let rules = load_owner_rules(pool, &spec, project_id, chosen.only).await?;
    if rules.is_empty() {
        return Ok(outcome);
    }

    let Some(subject) = load_rule_subject(pool, kind, project_id, record_id).await? else {
        return Ok(outcome);
    };

    let plan = plan_owner_rules(pool, &spec, &rules, &subject).await?;
    outcome.matched = plan.any_rule_matched;

    let record = (project_id, record_id);
    let mut owners = OwnersAdded::default();
    for of_teams in [true, false] {
        let whom = (&plan, of_teams);
        match add_owners_of_plan(pool, service, &spec, record, chosen, whom, &mut owners).await {
            Ok(failures) => {
                outcome.has_failed |= !failures.is_empty();
                outcome.may_yet_add |= failures.iter().any(|error| !error.is_refusal());
            }
            // The feed tells of the teams all the same when the people cannot be read.
            Err(error) => {
                tracing::error!(
                    table = spec.rule_table,
                    %project_id,
                    %record_id,
                    %error,
                    "Failed adding the owners that rules name"
                );
                outcome.has_failed = true;
                outcome.may_yet_add = true;
            }
        }
    }
    outcome.added = owners.added();
    if !owners.not_added.is_empty() {
        // A run that could add nobody has not done what it was asked (`OwnerRuleFeed.getResult`).
        outcome.has_failed |= outcome.added == 0;
        let skipped = owners.not_added.iter();
        let skipped: Vec<String> = skipped
            .map(|owner| format!("{} {}", owner.column, owner.id))
            .collect();
        tracing::warn!(
            table = spec.rule_table,
            %project_id,
            %record_id,
            "Owner rules name people or teams who are not the project's; they were not added: {}",
            skipped.join(", ")
        );
    }
    let names = plan.entries.iter().map(|rule| rule.rule_name.clone());
    let ran = RulesThatRan::new(kind, record, chosen.occasion, names.collect());
    tell_owners_added(service, &ran, &owners, &plan.sources_of(&owners)).await;
    Ok(outcome)
}

/// Adds the teams of `plan`, or its people, that the record has not yet, and puts down in
/// `owners` whom it added and whom it skipped: a team that is not the project's, and a person who
/// is not a member of it. Answers why others could not be written; the rest are added all the same.
async fn add_owners_of_plan(
    pool: &PgPool,
    service: &PgService,
    spec: &OwnerRuleTableSpec,
    (project_id, record_id): (Uuid, Uuid),
    chosen: &RuleApplication,
    (plan, of_teams): (&OwnerRulePlan, bool),
    owners: &mut OwnersAdded,
) -> Result<Vec<DbError>, DomainError> {
    let (column, owner_table, told, project_owners) = if of_teams {
        (
            "teamId",
            spec.record_owner_team_table,
            &plan.teams_to_add,
            r#"SELECT "_id" FROM "Team"
               WHERE "projectId" = $1 AND "_id" = ANY($2) AND "deletedAt" IS NULL"#,
        )
    } else {
        (
            "userId",
            spec.record_owner_user_table,
            &plan.users_to_add,
            r#"SELECT DISTINCT "userId" FROM "TeamMember"
               WHERE "projectId" = $1 AND "userId" = ANY($2)
                 AND "hasAcceptedInvitation" = TRUE AND "deletedAt" IS NULL"#,
        )
    };
    let record_fk = spec.record_fk;
    let named = plan.entries.iter().flat_map(|rule| {
        if of_teams {
            &rule.team_ids
        } else {
            &rule.user_ids
        }
    });
    let mut left: Vec<Uuid> = Vec::new();
    for &owner in named {
        if !left.contains(&owner) {
            left.push(owner);
        }
    }
    if left.is_empty() {
        return Ok(Vec::new());
    }
    let table = ou_db_pg::metadata::find_table(owner_table)
        .ok_or_else(|| DomainError::Internal(format!("{owner_table} is no table")))?;
    let has_already: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        r#"SELECT "{column}" FROM "{owner_table}"
           WHERE "{record_fk}" = $1 AND "deletedAt" IS NULL AND "{column}" IS NOT NULL"#
    )))
    .bind(record_id)
    .fetch_all(pool)
    .await
    .map_err(|e| pg_failed(owner_table, e))?;
    left.retain(|owner| !has_already.contains(owner));
    let of_project: Vec<Uuid> = sqlx::query_scalar(project_owners)
        .bind(project_id)
        .bind(&left)
        .fetch_all(pool)
        .await
        .map_err(|e| pg_failed(owner_table, e))?;

    let written_as = chosen
        .written_as
        .clone()
        .unwrap_or_else(InteractionProps::root);
    let mut failures = Vec::new();
    for owner in left {
        let owner_id = owner.to_string();
        if !of_project.contains(&owner) {
            owners.not_added.push(OwnerNotAdded {
                column,
                id: owner_id,
                refusal: None,
            });
            continue;
        }
        let is_told = chosen.may_tell_owners && told.get(&owner).copied().unwrap_or(true);
        let row = Map::from_iter([
            ("projectId".to_string(), json!(project_id.to_string())),
            (record_fk.to_string(), json!(record_id.to_string())),
            (column.to_string(), json!(owner_id)),
            ("isOwnerNotified".to_string(), json!(!is_told)),
        ]);
        match service.create(table, row, &written_as, Vec::new()).await {
            Ok(_) if of_teams => owners.team_ids.push(owner_id),
            Ok(_) => owners.user_ids.push(owner_id),
            Err(error) => {
                tracing::warn!(
                    table = owner_table,
                    %record_id,
                    %owner_id,
                    %error,
                    "Failed adding an owner a rule names"
                );
                failures.push(error);
            }
        }
    }
    Ok(failures)
}

// ============================================================================
// 3. Runbook Rule Engine
// ============================================================================

/// Evaluates enabled `RunbookRule` rows for `kind` (`Incident`, `Alert`, `ScheduledMaintenance`),
/// creates `RunbookExecution` (`status = 'Scheduled'`, `triggerType = 'Rule'`), and enqueues
/// `Runbook:Execute` onto `ou_jobs` (the `Runbook` queue).
pub async fn apply_runbook_rules(
    pool: &PgPool,
    service: &PgService,
    kind: RuleRecordKind,
    project_id: Uuid,
    record_id: Uuid,
) -> Result<usize, DomainError> {
    let trigger_entity = match kind {
        RuleRecordKind::Incident => "Incident",
        RuleRecordKind::Alert => "Alert",
        RuleRecordKind::ScheduledMaintenance => "ScheduledMaintenance",
        RuleRecordKind::IncidentEpisode | RuleRecordKind::AlertEpisode => return Ok(0),
    };

    let rows = sqlx::query(
        r#"SELECT "_id", "criteria", "titlePattern", "descriptionPattern",
                  "monitorNamePattern", "monitorDescriptionPattern"
           FROM "RunbookRule"
           WHERE "projectId" = $1
             AND "triggerEntityType" = $2
             AND "deletedAt" IS NULL
             AND "isEnabled" = TRUE
           ORDER BY "createdAt" ASC, "_id" ASC"#,
    )
    .bind(project_id)
    .bind(trigger_entity)
    .fetch_all(pool)
    .await
    .map_err(|e| pg_failed("RunbookRule", e))?;
    if rows.is_empty() {
        return Ok(0);
    }

    let Some(subject) = load_rule_subject(pool, kind, project_id, record_id).await? else {
        return Ok(0);
    };

    let mut rule_ids = Vec::with_capacity(rows.len());
    for row in &rows {
        rule_ids.push(
            row.try_get::<Uuid, _>("_id")
                .map_err(|e| pg_failed("RunbookRule._id", e))?,
        );
    }

    let runbooks_by_rule = load_rule_join_vecs(
        pool,
        "RunbookRuleRunbook",
        "runbookRuleId",
        "runbookId",
        &rule_ids,
    )
    .await?;
    let inc_sevs = load_rule_join_sets(
        pool,
        "RunbookRuleIncidentSeverity",
        "runbookRuleId",
        "incidentSeverityId",
        &rule_ids,
    )
    .await?;
    let alert_sevs = load_rule_join_sets(
        pool,
        "RunbookRuleAlertSeverity",
        "runbookRuleId",
        "alertSeverityId",
        &rule_ids,
    )
    .await?;
    let labels_by_rule = load_rule_join_sets(
        pool,
        "RunbookRuleLabel",
        "runbookRuleId",
        "labelId",
        &rule_ids,
    )
    .await?;
    let mons_by_rule = load_rule_join_sets(
        pool,
        "RunbookRuleMonitor",
        "runbookRuleId",
        "monitorId",
        &rule_ids,
    )
    .await?;
    let mon_labels_by_rule = load_rule_join_sets(
        pool,
        "RunbookRuleMonitorLabel",
        "runbookRuleId",
        "labelId",
        &rule_ids,
    )
    .await?;

    let mut runbooks_to_start: Vec<Uuid> = Vec::new();
    let mut seen_runbooks: HashSet<Uuid> = HashSet::new();

    for row in rows {
        let rule_id: Uuid = row
            .try_get("_id")
            .map_err(|e| pg_failed("RunbookRule.rule_id", e))?;
        let Some(rb_ids) = runbooks_by_rule.get(&rule_id).filter(|v| !v.is_empty()) else {
            continue;
        };
        let severity_ids = match kind {
            RuleRecordKind::Incident => inc_sevs.get(&rule_id).cloned().unwrap_or_default(),
            RuleRecordKind::Alert => alert_sevs.get(&rule_id).cloned().unwrap_or_default(),
            _ => HashSet::new(),
        };
        let filter = LegacyRuleFilter {
            criteria: row.try_get("criteria").ok().flatten(),
            severity_ids,
            label_ids: labels_by_rule.get(&rule_id).cloned().unwrap_or_default(),
            monitor_ids: mons_by_rule.get(&rule_id).cloned().unwrap_or_default(),
            monitor_label_ids: mon_labels_by_rule
                .get(&rule_id)
                .cloned()
                .unwrap_or_default(),
            title_pattern: row
                .try_get::<Option<String>, _>("titlePattern")
                .ok()
                .flatten()
                .filter(|s| !s.trim().is_empty()),
            description_pattern: row
                .try_get::<Option<String>, _>("descriptionPattern")
                .ok()
                .flatten()
                .filter(|s| !s.trim().is_empty()),
            monitor_name_pattern: row
                .try_get::<Option<String>, _>("monitorNamePattern")
                .ok()
                .flatten()
                .filter(|s| !s.trim().is_empty()),
            monitor_description_pattern: row
                .try_get::<Option<String>, _>("monitorDescriptionPattern")
                .ok()
                .flatten()
                .filter(|s| !s.trim().is_empty()),
            ..LegacyRuleFilter::default()
        };
        if !matches_rule(&filter, &subject) {
            continue;
        }
        for &rb_id in rb_ids {
            if seen_runbooks.insert(rb_id) {
                runbooks_to_start.push(rb_id);
            }
        }
    }

    if runbooks_to_start.is_empty() {
        return Ok(0);
    }

    finish_runbook_rule_starts(
        pool,
        service,
        project_id,
        kind,
        record_id,
        &runbooks_to_start,
    )
    .await
}

const RUNBOOK_LOST_QUEUE_MINUTES: i64 = 5;
const RUNBOOK_RUN_NOT_QUEUED_REASON: &str =
    "OneUptime could not queue this run, so none of its steps ran. Run the runbook again.";
const APPROVAL_AFTER_LAST_STEP_ID_SUFFIX: &str = "-approval";
const APPROVAL_AFTER_LAST_STEP_FALLBACK_ID: &str = "approval-after-last-step";
const APPROVAL_AFTER_LAST_STEP_TITLE: &str = "Approve the result";
const APPROVAL_AFTER_LAST_STEP_DESCRIPTION: &str =
    "Review the previous step's result before finishing this run.";

fn step_order_of(step: &Value, index: usize) -> i64 {
    step.get("order")
        .and_then(|v| {
            v.as_i64()
                .or_else(|| v.as_f64().map(|f| f as i64))
                .or_else(|| v.as_str().and_then(|s| s.parse::<i64>().ok()))
        })
        .unwrap_or(i64::try_from(index).unwrap_or(0))
}

fn step_is_manual(step: &Value) -> bool {
    step.get("type")
        .or_else(|| step.get("stepType"))
        .and_then(Value::as_str)
        .is_some_and(|s| s.eq_ignore_ascii_case("Manual"))
}

/// Normalizes runbook steps (rewriting legacy post-step `requireApproval` flags into pre-step
/// `requireApprovalBeforeRunning` on the next non-Manual step or appending a trailing Manual
/// approval step, matching Node's `RunbookStarterClass.getStepExecutions` / `moveApprovalsBeforeTheirSteps`)
/// and snapshots them into pending `RunbookExecution.stepExecutions` entries.
pub(crate) fn build_runbook_step_executions_json(steps: Option<&Value>) -> Option<Value> {
    let Value::Array(items) = steps? else {
        return None;
    };
    if items.is_empty() {
        return None;
    }
    let mut run_order: Vec<usize> = (0..items.len()).collect();
    run_order.sort_by(|&a, &b| {
        step_order_of(&items[a], a)
            .cmp(&step_order_of(&items[b], b))
            .then_with(|| a.cmp(&b))
    });

    let mut approved_before: HashSet<usize> = HashSet::new();
    let mut approved_after_last = false;
    for (pos, &idx) in run_order.iter().enumerate() {
        let has_post_approval = items[idx]
            .get("requireApproval")
            .and_then(Value::as_bool)
            .unwrap_or(false)
            && !step_is_manual(&items[idx]);
        if !has_post_approval {
            continue;
        }
        if let Some(&next_idx) = run_order.get(pos + 1) {
            if !step_is_manual(&items[next_idx]) {
                approved_before.insert(next_idx);
            }
        } else {
            approved_after_last = true;
        }
    }

    let mut normalized: Vec<Value> =
        Vec::with_capacity(items.len() + usize::from(approved_after_last));
    for &idx in &run_order {
        let mut step = items[idx].clone();
        if let Some(obj) = step.as_object_mut() {
            obj.remove("requireApproval");
            if approved_before.contains(&idx) {
                obj.insert(
                    "requireApprovalBeforeRunning".to_string(),
                    Value::Bool(true),
                );
            }
        }
        normalized.push(step);
    }

    if approved_after_last {
        if let Some(&last_idx) = run_order.last() {
            let taken: HashSet<String> = items
                .iter()
                .filter_map(|s| s.get("id").and_then(Value::as_str).map(str::to_string))
                .collect();
            let base_id = items[last_idx]
                .get("id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|s| format!("{s}{APPROVAL_AFTER_LAST_STEP_ID_SUFFIX}"))
                .unwrap_or_else(|| APPROVAL_AFTER_LAST_STEP_FALLBACK_ID.to_string());
            let mut id = base_id.clone();
            let mut suffix = 2u32;
            while taken.contains(&id) {
                id = format!("{base_id}-{suffix}");
                suffix += 1;
            }
            let highest = items
                .iter()
                .enumerate()
                .map(|(i, s)| step_order_of(s, i))
                .max()
                .unwrap_or(-1);
            let next_order = (highest + 1).max(i64::try_from(items.len()).unwrap_or(0));
            normalized.push(json!({
                "id": id,
                "title": APPROVAL_AFTER_LAST_STEP_TITLE,
                "type": "Manual",
                "description": APPROVAL_AFTER_LAST_STEP_DESCRIPTION,
                "order": next_order,
                "requireApprovalBeforeRunning": false,
            }));
        }
    }

    let step_execs: Vec<Value> = normalized
        .into_iter()
        .map(|step| {
            json!({
                "step": step,
                "status": "Pending",
                "runnerJobId": Value::Null,
                "output": Value::Null,
                "errorMessage": Value::Null,
                "exitCode": Value::Null,
                "note": Value::Null,
                "startedAt": Value::Null,
                "completedAt": Value::Null,
            })
        })
        .collect();
    Some(Value::Array(step_execs))
}

pub(super) async fn finish_runbook_rule_starts(
    pool: &PgPool,
    service: &PgService,
    project_id: Uuid,
    kind: RuleRecordKind,
    record_id: Uuid,
    runbooks_to_start: &[Uuid],
) -> Result<usize, DomainError> {
    // Check Project.isBlocked (matches RunbookStarter.start for unattended triggers, #16599).
    let project_blocked: Option<bool> = sqlx::query_scalar(
        r#"SELECT COALESCE("isBlocked", FALSE)
           FROM "Project"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(|e| pg_failed("Project.isBlocked", e))?;
    if project_blocked != Some(false) {
        return Ok(0);
    }

    // Once for each record: the rules are asked again when a create goes on after its server
    // stopped.
    let record_column = match kind {
        RuleRecordKind::Alert => "alertId",
        RuleRecordKind::ScheduledMaintenance => "scheduledMaintenanceId",
        _ => "incidentId",
    };
    let active_runbooks: Vec<(Uuid, String, Option<Value>, bool)> =
        sqlx::query_as(sqlx::AssertSqlSafe(format!(
            r#"SELECT "_id", COALESCE("name", ''), "steps", COALESCE("isEnabled", TRUE)
               FROM "Runbook"
               WHERE "projectId" = $1
                 AND "_id" = ANY($2)
                 AND "deletedAt" IS NULL
                 AND NOT EXISTS (
                     SELECT 1 FROM "RunbookExecution" started
                     WHERE started."{record_column}" = $3
                       AND started."runbookId" = "Runbook"."_id"
                       AND started."triggerType" = 'Rule'
                 )"#
        )))
        .bind(project_id)
        .bind(runbooks_to_start)
        .bind(record_id)
        .fetch_all(pool)
        .await
        .map_err(|e| pg_failed("Runbook.lookup", e))?;

    let (inc_id, alert_id, maint_id) = match kind {
        RuleRecordKind::Incident => (Some(record_id), None, None),
        RuleRecordKind::Alert => (None, Some(record_id), None),
        RuleRecordKind::ScheduledMaintenance => (None, None, Some(record_id)),
        _ => (None, None, None),
    };

    let now = Utc::now();
    let stuck_after = now + chrono::Duration::minutes(RUNBOOK_LOST_QUEUE_MINUTES);
    let mut started = 0usize;
    for (runbook_id, runbook_name, steps, is_enabled) in active_runbooks {
        if !is_enabled {
            continue;
        }
        let Some(step_executions_json) = build_runbook_step_executions_json(steps.as_ref()) else {
            continue;
        };
        let exec_id = Uuid::new_v4();
        let snapshot_name: String = if runbook_name.trim().is_empty() {
            "Runbook".to_string()
        } else {
            runbook_name.chars().take(100).collect()
        };
        sqlx::query(
            r#"INSERT INTO "RunbookExecution"
               ("_id", "version", "projectId", "runbookId", "runbookNameSnapshot",
                "status", "stepExecutions", "inputs", "stuckAfter", "requeueCount",
                "incidentId", "alertId", "scheduledMaintenanceId",
                "triggerType", "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, 'Scheduled', $5, '{}'::jsonb, $6, 0, $7, $8, $9, 'Rule', 'System', $10, $10)"#,
        )
        .bind(exec_id)
        .bind(project_id)
        .bind(runbook_id)
        .bind(&snapshot_name)
        .bind(&step_executions_json)
        .bind(stuck_after)
        .bind(inc_id)
        .bind(alert_id)
        .bind(maint_id)
        .bind(now)
        .execute(pool)
        .await
        .map_err(|e| pg_failed("RunbookExecution.insert", e))?;
        let by_oneuptime = InteractionProps::root();
        record_run_started(service, (exec_id, project_id), &by_oneuptime).await;

        let queued = PgJobQueue::new(pool.clone())
            .enqueue(&runbook_execution_job(
                exec_id,
                now,
                std::time::Duration::ZERO,
            ))
            .await;
        if let Err(err) = queued {
            tracing::error!(
                runbook_execution_id = %exec_id,
                error = %err,
                "Failed enqueueing Runbook:Execute job onto ou_jobs; marking RunbookExecution Failed"
            );
            let _ = sqlx::query(
                r#"UPDATE "RunbookExecution"
                   SET "status" = 'Failed',
                       "completedAt" = $2,
                       "failureReason" = $3,
                       "updatedAt" = $2,
                       "version" = "version" + 1
                   WHERE "_id" = $1 AND "status" = 'Scheduled'"#,
            )
            .bind(exec_id)
            .bind(now)
            .bind(RUNBOOK_RUN_NOT_QUEUED_REASON)
            .execute(pool)
            .await;
            continue;
        }
        started += 1;
    }

    Ok(started)
}
