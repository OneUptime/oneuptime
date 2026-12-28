//! Owner and runbook rule engines.

use super::*;
use ou_jobs::{runbook_execution_job, PgJobQueue};
use ou_model_hooks::runbook_execution::record_run_started;
use ou_model_hooks::runbook_run_steps::new_step_executions;

// ============================================================================
// 2. Owner Rule Engine
// ============================================================================

/// Under what the follow-up job of a new record keeps, in the `miscDataProps` of its create, whom
/// the owner rules add to it: a create that goes on after a stop tells the record's feed of them.
const OWNERS_OF_RULES: &str = "ownersOfRules";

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
/// `OwnerRulePlan`): each rule that matched, in the order they ran, and who it adds.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OwnerRulePlan {
    /// At least one rule matched, whether or not it adds anyone.
    pub any_rule_matched: bool,
    /// The rules that matched and add something, in the order they ran, with whom each adds.
    pub entries: Vec<OwnerRulePlanEntry>,
    /// The people and teams the rules pass on from the record's resources, by slot of
    /// [`INHERITED_OWNER_SOURCES`].
    inherited: [(Vec<Uuid>, Vec<Uuid>); 6],
}

impl OwnerRulePlan {
    /// The teams that its rules add, or the people, each once, and whether they are told: when
    /// one of the rules that add them tells its owners.
    fn owners(&self, of_teams: bool) -> Vec<(Uuid, bool)> {
        let mut owners: Vec<(Uuid, bool)> = Vec::new();
        for rule in &self.entries {
            let added = if of_teams {
                &rule.team_ids
            } else {
                &rule.user_ids
            };
            for &id in added {
                match owners.iter_mut().find(|(owner, _)| *owner == id) {
                    Some((_, is_told)) => *is_told |= rule.notify,
                    None => owners.push((id, rule.notify)),
                }
            }
        }
        owners
    }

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
    let evaluation = RuleEvaluation::of(spec.rule_table, Some(subject.project_id));
    let matches = |rule: &&OwnerRuleRow| evaluation.matches(|| matches_rule(&rule.filter, subject));
    let matched: Vec<&OwnerRuleRow> = rules.iter().filter(matches).collect();
    let mut plan = OwnerRulePlan {
        any_rule_matched: !matched.is_empty(),
        ..OwnerRulePlan::default()
    };
    let rule_ids: Vec<Uuid> = matched.iter().map(|rule| rule.id).collect();
    let named = |list, column| load_rule_join_vecs(pool, list, spec.rule_fk, column, &rule_ids);
    let users_named = named(spec.owner_user_rule_join, "userId").await?;
    let teams_named = named(spec.owner_team_rule_join, "teamId").await?;

    // Who owns the record's resources, for the sources a matching rule inherits from.
    let monitor_ids: Vec<Uuid> = subject.monitors.iter().map(|m| m.id).collect();
    let resource_ids: [&[Uuid]; 6] = [
        &monitor_ids,
        &subject.host_ids,
        &subject.k8s_cluster_ids,
        &subject.docker_host_ids,
        &subject.podman_host_ids,
        &subject.service_ids,
    ];
    for (slot, (_, user_table, team_table, resource, _)) in
        INHERITED_OWNER_SOURCES.into_iter().enumerate()
    {
        let ids = resource_ids[slot];
        if ids.is_empty() || !matched.iter().any(|rule| rule.inherits[slot]) {
            continue;
        }
        let owned = (subject.project_id, resource, ids);
        plan.inherited[slot] = (
            owners_of_resources(pool, (user_table, "userId"), owned).await?,
            owners_of_resources(pool, (team_table, "teamId"), owned).await?,
        );
    }

    for rule in matched {
        // `CreatorTeams.pick`: the teams the rule lists that the creator is an accepted member of.
        let is_the_creators = |team: &&Uuid| subject.creator_team_ids.contains(*team);
        let creator_teams = rule.creator_team_ids.iter().filter(is_the_creators);
        let creator_team_ids: Vec<Uuid> = creator_teams.copied().collect();
        let named_users = users_named.get(&rule.id).map_or(&[][..], Vec::as_slice);
        let named_teams = teams_named.get(&rule.id).map_or(&[][..], Vec::as_slice);
        let adds_something = !named_users.is_empty()
            || !named_teams.is_empty()
            || !rule.creator_team_ids.is_empty()
            || rule.inherits.contains(&true);
        if !adds_something {
            continue;
        }
        let sources = plan.inherited.iter().zip(rule.inherits);
        let inherited = sources.filter_map(|(owners, inherits)| inherits.then_some(owners));
        let inherited_users = inherited.clone().flat_map(|(users, _)| users);
        let inherited_teams = inherited.flat_map(|(_, teams)| teams);
        let teams = named_teams.iter().chain(&creator_team_ids);
        let (user_ids, team_ids) = (
            each_once(named_users.iter().chain(inherited_users)),
            each_once(teams.chain(inherited_teams)),
        );
        plan.entries.push(OwnerRulePlanEntry {
            rule_id: rule.id,
            rule_name: rule.name.clone(),
            notify: rule.notify,
            user_ids,
            team_ids,
            creator_team_ids,
        });
    }
    Ok(plan)
}

/// The people or teams (`column`) that `owner_table` names for the resources `ids` of the project,
/// which it knows by `resource`.
async fn owners_of_resources(
    pool: &PgPool,
    (owner_table, column): (&str, &str),
    (project_id, resource, ids): (Uuid, &str, &[Uuid]),
) -> Result<Vec<Uuid>, DomainError> {
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        r#"SELECT DISTINCT "{column}"
           FROM "{owner_table}"
           WHERE "projectId" = $1 AND "{resource}" = ANY($2) AND "deletedAt" IS NULL"#
    )))
    .bind(project_id)
    .bind(ids)
    .fetch_all(pool)
    .await
    .map_err(|e| pg_failed(owner_table, e))
}

/// `ids` in their order, each once.
fn each_once<'a>(ids: impl Iterator<Item = &'a Uuid>) -> Vec<Uuid> {
    let mut known = HashSet::new();
    ids.copied().filter(|id| known.insert(*id)).collect()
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
/// record's feed says which rules did, and whom they could not add. `misc` is what the create of
/// the record carries beside it: where that goes on after a stop, the feed also names those whom
/// the rules had added by then, unless it does already.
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
    misc: Option<&Map<String, Value>>,
) -> Result<usize, DomainError> {
    let record = (project_id, record_id);
    let rules = RuleApplication {
        create: misc.and_then(|misc| applying_create(kind, record, misc)),
        ..RuleApplication::on_create()
    };
    let outcome = apply_chosen_owner_rules(pool, service, kind, record, &rules).await?;
    owners_gained(&outcome)
}

/// The create, which carries `misc`, of the new record `record_id` of `project_id`.
fn applying_create(
    kind: RuleRecordKind,
    (project_id, record_id): (Uuid, Uuid),
    misc: &Map<String, Value>,
) -> Option<ApplyingCreate> {
    let event_type = WorkspaceEventType::from_table(kind.record_table())?;
    let begun = misc.get(OWNERS_OF_RULES);
    let begun = begun.and_then(|ids| serde_json::from_value(ids.clone()).ok());
    Some(ApplyingCreate {
        record: WorkspaceRecord::new(project_id.to_string(), event_type, record_id.to_string()),
        owners_begun: begun.unwrap_or_default(),
    })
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
    if let Some(create) = &chosen.create {
        let begun = create.owners_begun.as_slice();
        add_those_not_told_of(pool, kind, (record_id, begun), &plan, &mut owners).await?;
    }
    let names = plan.entries.iter().map(|rule| rule.rule_name.clone());
    let ran = RulesThatRan::new(kind, record, chosen.occasion, names.collect());
    tell_owners_added(service, &ran, &owners, &plan.sources_of(&owners)).await;
    Ok(outcome)
}

/// Puts down in `owners`, beside those whom this run of the rules added, whom an earlier one had
/// `begun` to add: those who own the record by now, and of whom its feed does not tell yet.
async fn add_those_not_told_of(
    pool: &PgPool,
    kind: RuleRecordKind,
    (record_id, begun): (Uuid, &[Uuid]),
    plan: &OwnerRulePlan,
    owners: &mut OwnersAdded,
) -> Result<(), DomainError> {
    if begun.is_empty() {
        return Ok(());
    }
    let spec = OwnerRuleTableSpec::for_kind(kind);
    let record_fk = spec.record_fk;
    let feed = feed_of(kind).feed();
    let (feed_table, event_type) = (feed.table, feed.event_type_column);
    let feed_record = feed.record_column;
    let people = ("userId", spec.record_owner_user_table, &mut owners.user_ids);
    let teams = ("teamId", spec.record_owner_team_table, &mut owners.team_ids);
    for (column, owner_table, added) in [people, teams] {
        let not_told_of: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT owner."{column}" FROM "{owner_table}" owner
               WHERE owner."{record_fk}" = $1 AND owner."{column}" = ANY($2)
                 AND owner."deletedAt" IS NULL AND owner."createdByUserId" IS NULL
                 AND NOT EXISTS (
                     SELECT 1 FROM "{feed_table}" line
                     WHERE line."{feed_record}" = $1 AND line."{event_type}" = $3
                       AND line."createdAt" > owner."createdAt")"#
        )))
        .bind(record_id)
        .bind(begun)
        .bind(OWNER_RULE_EXECUTED)
        .fetch_all(pool)
        .await
        .map_err(|error| pg_failed(owner_table, error))?;
        let mut of_plan = plan.owners(column == "teamId");
        of_plan.retain(|(id, _)| not_told_of.contains(id) || added.contains(&id.to_string()));
        *added = of_plan.iter().map(|(id, _)| id.to_string()).collect();
    }
    Ok(())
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
    let (column, owner_table, project_owners) = if of_teams {
        (
            "teamId",
            spec.record_owner_team_table,
            r#"SELECT "_id" FROM "Team"
               WHERE "projectId" = $1 AND "_id" = ANY($2) AND "deletedAt" IS NULL"#,
        )
    } else {
        (
            "userId",
            spec.record_owner_user_table,
            r#"SELECT DISTINCT "userId" FROM "TeamMember"
               WHERE "projectId" = $1 AND "userId" = ANY($2)
                 AND "hasAcceptedInvitation" = TRUE AND "deletedAt" IS NULL"#,
        )
    };
    let record_fk = spec.record_fk;
    let mut left = plan.owners(of_teams);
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
    left.retain(|(owner, _)| !has_already.contains(owner));
    let ids_left: Vec<Uuid> = left.iter().map(|(owner, _)| *owner).collect();
    let of_project: Vec<Uuid> = sqlx::query_scalar(project_owners)
        .bind(project_id)
        .bind(&ids_left)
        .fetch_all(pool)
        .await
        .map_err(|e| pg_failed(owner_table, e))?;

    if let Some(create) = &chosen.create {
        let is_added = |owner: &Uuid| of_project.contains(owner);
        let added: Vec<Uuid> = ids_left.into_iter().filter(is_added).collect();
        if !added.is_empty() {
            keep_ids(pool, &create.record, OWNERS_OF_RULES, &added).await;
        }
    }
    let written_as = chosen
        .written_as
        .clone()
        .unwrap_or_else(InteractionProps::root);
    let mut failures = Vec::new();
    for (owner, is_told) in left {
        let owner_id = owner.to_string();
        if !of_project.contains(&owner) {
            owners.not_added.push(OwnerNotAdded {
                column,
                id: owner_id,
                refusal: None,
            });
            continue;
        }
        let is_told = chosen.may_tell_owners && is_told;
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
    let evaluation = RuleEvaluation::of("RunbookRule", Some(project_id));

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
        if !evaluation.matches(|| matches_rule(&filter, &subject)) {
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
        let step_executions = new_step_executions(steps.as_ref());
        if step_executions.is_empty() {
            continue;
        }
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
        .bind(Value::Array(step_executions))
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
