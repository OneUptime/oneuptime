//! Label and privacy rule engines.

use super::*;
use ou_model_hooks::record_follow_up::PRIVACY_RULES_UNREAD;

// ============================================================================
// 1. Label Rule Engine
// ============================================================================

pub(crate) struct LabelRuleTableSpec {
    pub(crate) rule_table: &'static str,
    pub(crate) rule_fk: &'static str,
    title_col: &'static str,
    desc_col: &'static str,
    severity_join: Option<(&'static str, &'static str)>,
    label_filter_join: &'static str,
    pub(crate) label_to_add_join: &'static str,
    monitor_join: Option<&'static str>,
    monitor_label_join: Option<&'static str>,
    has_inheritance: bool,
    record_label_join: &'static str,
    record_fk: &'static str,
}

impl LabelRuleTableSpec {
    pub(crate) const fn for_kind(kind: RuleRecordKind) -> Self {
        match kind {
            RuleRecordKind::Incident => Self {
                rule_table: "IncidentLabelRule",
                rule_fk: "incidentLabelRuleId",
                title_col: "incidentTitlePattern",
                desc_col: "incidentDescriptionPattern",
                severity_join: Some(("IncidentLabelRuleIncidentSeverity", "incidentSeverityId")),
                label_filter_join: "IncidentLabelRuleIncidentLabel",
                label_to_add_join: "IncidentLabelRuleLabelToAdd",
                monitor_join: Some("IncidentLabelRuleMonitor"),
                monitor_label_join: Some("IncidentLabelRuleMonitorLabel"),
                has_inheritance: true,
                record_label_join: "IncidentLabel",
                record_fk: "incidentId",
            },
            RuleRecordKind::Alert => Self {
                rule_table: "AlertLabelRule",
                rule_fk: "alertLabelRuleId",
                title_col: "alertTitlePattern",
                desc_col: "alertDescriptionPattern",
                severity_join: Some(("AlertLabelRuleAlertSeverity", "alertSeverityId")),
                label_filter_join: "AlertLabelRuleAlertLabel",
                label_to_add_join: "AlertLabelRuleLabelToAdd",
                monitor_join: Some("AlertLabelRuleMonitor"),
                monitor_label_join: Some("AlertLabelRuleMonitorLabel"),
                has_inheritance: true,
                record_label_join: "AlertLabel",
                record_fk: "alertId",
            },
            RuleRecordKind::IncidentEpisode => Self {
                rule_table: "IncidentEpisodeLabelRule",
                rule_fk: "incidentEpisodeLabelRuleId",
                title_col: "episodeTitlePattern",
                desc_col: "episodeDescriptionPattern",
                severity_join: Some((
                    "IncidentEpisodeLabelRuleIncidentSeverity",
                    "incidentSeverityId",
                )),
                label_filter_join: "IncidentEpisodeLabelRuleEpisodeLabel",
                label_to_add_join: "IncidentEpisodeLabelRuleLabelToAdd",
                monitor_join: None,
                monitor_label_join: None,
                has_inheritance: false,
                record_label_join: "IncidentEpisodeLabel",
                record_fk: "incidentEpisodeId",
            },
            RuleRecordKind::AlertEpisode => Self {
                rule_table: "AlertEpisodeLabelRule",
                rule_fk: "alertEpisodeLabelRuleId",
                title_col: "episodeTitlePattern",
                desc_col: "episodeDescriptionPattern",
                severity_join: Some(("AlertEpisodeLabelRuleAlertSeverity", "alertSeverityId")),
                label_filter_join: "AlertEpisodeLabelRuleEpisodeLabel",
                label_to_add_join: "AlertEpisodeLabelRuleLabelToAdd",
                monitor_join: None,
                monitor_label_join: None,
                has_inheritance: false,
                record_label_join: "AlertEpisodeLabel",
                record_fk: "alertEpisodeId",
            },
            RuleRecordKind::ScheduledMaintenance => Self {
                rule_table: "ScheduledMaintenanceLabelRule",
                rule_fk: "scheduledMaintenanceLabelRuleId",
                title_col: "titlePattern",
                desc_col: "descriptionPattern",
                severity_join: None,
                label_filter_join: "ScheduledMaintenanceLabelRuleEventLabel",
                label_to_add_join: "ScheduledMaintenanceLabelRuleLabelToAdd",
                monitor_join: Some("ScheduledMaintenanceLabelRuleMonitor"),
                monitor_label_join: Some("ScheduledMaintenanceLabelRuleMonitorLabel"),
                has_inheritance: true,
                record_label_join: "ScheduledMaintenanceLabel",
                record_fk: "scheduledMaintenanceId",
            },
        }
    }
}

/// Evaluates all enabled `*LabelRule` rules for `record_id` and attaches matching labels
/// (including inherited labels from monitors/hosts/clusters/services when configured). The
/// record's feed says which rules did, written through `service`.
pub async fn apply_label_rules(
    pool: &PgPool,
    service: &PgService,
    kind: RuleRecordKind,
    project_id: Uuid,
    record_id: Uuid,
) -> Result<usize, DomainError> {
    let rules = RuleApplication::on_create();
    let record = (project_id, record_id);
    let outcome = apply_chosen_label_rules(pool, service, kind, record, &rules).await?;
    Ok(outcome.added)
}

/// [`apply_label_rules`], of the rules `rules` names: whether one matched, and how many labels the
/// record gained. The audit log is told of its labels before and after, as a change of whoever ran
/// the rule, or as OneUptime's own.
pub(crate) async fn apply_chosen_label_rules(
    pool: &PgPool,
    service: &PgService,
    kind: RuleRecordKind,
    (project_id, record_id): (Uuid, Uuid),
    rules: &RuleApplication,
) -> Result<RuleOutcome, DomainError> {
    let mut outcome = RuleOutcome::default();
    let spec = LabelRuleTableSpec::for_kind(kind);
    let extra_cols = if spec.has_inheritance {
        r#", "monitorNamePattern", "monitorDescriptionPattern",
             COALESCE("inheritLabelsFromMonitors", FALSE) AS "inhMon",
             COALESCE("inheritLabelsFromHosts", FALSE) AS "inhHost",
             COALESCE("inheritLabelsFromKubernetesClusters", FALSE) AS "inhK8s",
             COALESCE("inheritLabelsFromDockerHosts", FALSE) AS "inhDocker",
             COALESCE("inheritLabelsFromServices", FALSE) AS "inhSvc",
             COALESCE("inheritLabelsFromPodmanHosts", FALSE) AS "inhPodman""#
    } else {
        r#", NULL::text AS "monitorNamePattern", NULL::text AS "monitorDescriptionPattern",
             FALSE AS "inhMon", FALSE AS "inhHost", FALSE AS "inhK8s",
             FALSE AS "inhDocker", FALSE AS "inhSvc", FALSE AS "inhPodman""#
    };

    let sql = format!(
        r#"SELECT "_id", "name", "criteria",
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
        .bind(rules.only)
        .fetch_all(pool)
        .await
        .map_err(|e| pg_failed(spec.rule_table, e))?;
    if rows.is_empty() {
        return Ok(outcome);
    }

    let Some(subject) = load_rule_subject(pool, kind, project_id, record_id).await? else {
        return Ok(outcome);
    };

    let mut rule_ids = Vec::with_capacity(rows.len());
    for row in &rows {
        rule_ids.push(
            row.try_get::<Uuid, _>("_id")
                .map_err(|e| pg_failed("apply_label_rules._id", e))?,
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
    let add_labels_by_rule = load_rule_join_vecs(
        pool,
        spec.label_to_add_join,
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

    let mut matched_rules: Vec<String> = Vec::new();
    let mut labels_to_add: Vec<Uuid> = Vec::new();
    let mut seen: HashSet<Uuid> = subject.label_ids.clone();
    let mut inherit_flags = [false; 6]; // mon, host, k8s, docker, svc, podman

    for row in rows {
        let rule_id: Uuid = row
            .try_get("_id")
            .map_err(|e| pg_failed("apply_label_rules.rule_id", e))?;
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

        if !matches_rule(&filter, &subject) {
            continue;
        }
        outcome.matched = true;
        let name = row.try_get::<Option<String>, _>("name");
        matched_rules.push(name.ok().flatten().unwrap_or_default());

        if let Some(ids) = add_labels_by_rule.get(&rule_id) {
            for &lid in ids {
                if seen.insert(lid) {
                    labels_to_add.push(lid);
                }
            }
        }
        inherit_flags[0] |= row.try_get::<bool, _>("inhMon").unwrap_or(false);
        inherit_flags[1] |= row.try_get::<bool, _>("inhHost").unwrap_or(false);
        inherit_flags[2] |= row.try_get::<bool, _>("inhK8s").unwrap_or(false);
        inherit_flags[3] |= row.try_get::<bool, _>("inhDocker").unwrap_or(false);
        inherit_flags[4] |= row.try_get::<bool, _>("inhSvc").unwrap_or(false);
        inherit_flags[5] |= row.try_get::<bool, _>("inhPodman").unwrap_or(false);
    }

    // Collect inherited labels from attached resources.
    if inherit_flags[0] {
        for mon in &subject.monitors {
            for &lid in &mon.label_ids {
                if seen.insert(lid) {
                    labels_to_add.push(lid);
                }
            }
        }
    }
    let resource_label_sources: [(bool, &str, &str, &[Uuid]); 5] = [
        (inherit_flags[1], "HostLabel", "hostId", &subject.host_ids),
        (
            inherit_flags[2],
            "KubernetesClusterLabel",
            "kubernetesClusterId",
            &subject.k8s_cluster_ids,
        ),
        (
            inherit_flags[3],
            "DockerHostLabel",
            "dockerHostId",
            &subject.docker_host_ids,
        ),
        (
            inherit_flags[4],
            "ServiceLabel",
            "serviceId",
            &subject.service_ids,
        ),
        (
            inherit_flags[5],
            "PodmanHostLabel",
            "podmanHostId",
            &subject.podman_host_ids,
        ),
    ];
    for (enabled, table_name, col, ids) in resource_label_sources {
        if !enabled || ids.is_empty() {
            continue;
        }
        let inherited: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT DISTINCT "labelId" FROM "{table_name}" WHERE "{col}" = ANY($1)"#
        )))
        .bind(ids)
        .fetch_all(pool)
        .await
        .map_err(|e| pg_failed(table_name, e))?;
        for lid in inherited {
            if seen.insert(lid) {
                labels_to_add.push(lid);
            }
        }
    }

    if labels_to_add.is_empty() {
        return Ok(outcome);
    }

    // Keep only non-deleted, non-archived labels belonging to `project_id`.
    let valid_labels: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id"
           FROM "Label"
           WHERE "projectId" = $1
             AND "_id" = ANY($2)
             AND "deletedAt" IS NULL
             AND COALESCE("isArchived", FALSE) = FALSE"#,
    )
    .bind(project_id)
    .bind(&labels_to_add)
    .fetch_all(pool)
    .await
    .map_err(|e| pg_failed("apply_label_rules.valid_labels", e))?;

    let insert_sql = format!(
        r#"INSERT INTO "{join}" ("{fk}", "labelId")
           SELECT $1::uuid, label FROM UNNEST($2::uuid[]) AS label
           ON CONFLICT DO NOTHING
           RETURNING "labelId""#,
        join = spec.record_label_join,
        fk = spec.record_fk,
    );
    labels_to_add.retain(|label| valid_labels.contains(label));
    let added: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(insert_sql))
        .bind(record_id)
        .bind(&labels_to_add)
        .fetch_all(pool)
        .await
        .map_err(|e| pg_failed(spec.record_label_join, e))?;
    if let Some(table) = find_table(kind.record_table()).filter(|_| !added.is_empty()) {
        let had: BTreeSet<Uuid> = subject.label_ids.iter().copied().collect();
        let now: BTreeSet<Uuid> = had.iter().chain(&added).copied().collect();
        let list = |labels: &BTreeSet<Uuid>| {
            let labels = labels.iter().map(|id| json!(id.to_string())).collect();
            Map::from_iter([("labels".to_string(), Value::Array(labels))])
        };
        let change = RecordChange::new(record_id, Some(project_id), Some(list(&had)), list(&now));
        let by = rules.written_as.clone();
        service
            .record_update_in_audit_log(table, change, &by.unwrap_or_else(InteractionProps::root))
            .await;
    }
    outcome.added = added.len();
    let record = (project_id, record_id);
    let ran = RulesThatRan::new(kind, record, rules.occasion, matched_rules);
    tell_labels_added(pool, service, &ran, &added).await;
    Ok(outcome)
}

// ============================================================================
// 1b. Privacy Rule Engine
// ============================================================================

/// Where a record family's privacy rules live (`IncidentPrivacyRule`, `AlertPrivacyRule`,
/// `IncidentEpisodePrivacyRule`, `AlertEpisodePrivacyRule`) and the record they make private.
struct PrivacyRuleTableSpec {
    rule_table: &'static str,
    rule_fk: &'static str,
    title_col: &'static str,
    desc_col: &'static str,
    severity_join: (&'static str, &'static str),
    label_filter_join: &'static str,
    monitor_join: Option<&'static str>,
    monitor_label_join: Option<&'static str>,
    record_table: &'static str,
    rule_kind_words: &'static str,
    record_words: &'static str,
}

impl PrivacyRuleTableSpec {
    const fn for_kind(kind: RuleRecordKind) -> Option<Self> {
        match kind {
            RuleRecordKind::Incident => Some(Self {
                rule_table: "IncidentPrivacyRule",
                rule_fk: "incidentPrivacyRuleId",
                title_col: "incidentTitlePattern",
                desc_col: "incidentDescriptionPattern",
                severity_join: ("IncidentPrivacyRuleIncidentSeverity", "incidentSeverityId"),
                label_filter_join: "IncidentPrivacyRuleIncidentLabel",
                monitor_join: Some("IncidentPrivacyRuleMonitor"),
                monitor_label_join: Some("IncidentPrivacyRuleMonitorLabel"),
                record_table: "Incident",
                rule_kind_words: "Incident Privacy Rule",
                record_words: "Incident",
            }),
            RuleRecordKind::Alert => Some(Self {
                rule_table: "AlertPrivacyRule",
                rule_fk: "alertPrivacyRuleId",
                title_col: "alertTitlePattern",
                desc_col: "alertDescriptionPattern",
                severity_join: ("AlertPrivacyRuleAlertSeverity", "alertSeverityId"),
                label_filter_join: "AlertPrivacyRuleAlertLabel",
                monitor_join: Some("AlertPrivacyRuleMonitor"),
                monitor_label_join: Some("AlertPrivacyRuleMonitorLabel"),
                record_table: "Alert",
                rule_kind_words: "Alert Privacy Rule",
                record_words: "Alert",
            }),
            RuleRecordKind::IncidentEpisode => Some(Self {
                rule_table: "IncidentEpisodePrivacyRule",
                rule_fk: "incidentEpisodePrivacyRuleId",
                title_col: "episodeTitlePattern",
                desc_col: "episodeDescriptionPattern",
                severity_join: (
                    "IncidentEpisodePrivacyRuleIncidentSeverity",
                    "incidentSeverityId",
                ),
                label_filter_join: "IncidentEpisodePrivacyRuleEpisodeLabel",
                monitor_join: None,
                monitor_label_join: None,
                record_table: "IncidentEpisode",
                rule_kind_words: "Incident Episode Privacy Rule",
                record_words: "Episode",
            }),
            RuleRecordKind::AlertEpisode => Some(Self {
                rule_table: "AlertEpisodePrivacyRule",
                rule_fk: "alertEpisodePrivacyRuleId",
                title_col: "episodeTitlePattern",
                desc_col: "episodeDescriptionPattern",
                severity_join: ("AlertEpisodePrivacyRuleAlertSeverity", "alertSeverityId"),
                label_filter_join: "AlertEpisodePrivacyRuleEpisodeLabel",
                monitor_join: None,
                monitor_label_join: None,
                record_table: "AlertEpisode",
                rule_kind_words: "Alert Episode Privacy Rule",
                record_words: "Episode",
            }),
            RuleRecordKind::ScheduledMaintenance => None,
        }
    }
}

/// What a privacy rule run did to a record.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PrivacyRulesApplied {
    /// The names of the rules that made the record private, in the order they were saved; empty
    /// when none matched, or the record was private already.
    pub rule_names: Vec<String>,
    /// The record's feed line, in Node's words, when a rule made it private.
    pub feed_markdown: Option<String>,
}

/// The feed line of a record a privacy rule made private (`RuleFeedMarkdown.executedLine` and the
/// engines' sentence): `🔒 **Incident Privacy Rule executed:** **Payroll**`, then who may still
/// see it.
fn privacy_rule_feed_markdown(spec: &PrivacyRuleTableSpec, rule_names: &[String]) -> String {
    let plural = if rule_names.len() > 1 { "s" } else { "" };
    let rules = rule_names
        .iter()
        .map(|name| format!("**{}**", ou_markdown::escape::escape_markdown_inline(name)))
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "🔒 **{kind}{plural} executed:** {rules}\n\n{record} has been marked **private** — visible only to its owners, Project Admins, and Project Owners.",
        kind = spec.rule_kind_words,
        record = spec.record_words,
    )
}

/// Which privacy rules make a record private (Node's `*PrivacyRuleEngineService.planRules`):
/// read, never written.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct PrivacyRulePlan {
    /// Whether the record is private already.
    pub(crate) is_private: bool,
    /// The names of the rules that match it, in the order they were saved: a rule that cannot
    /// be checked in full counts as matching.
    pub(crate) matched: Vec<String>,
}

/// A project's enabled privacy rules of one kind, in the order they were saved, to be matched
/// against its records.
pub(crate) struct PrivacyRules {
    project_id: Uuid,
    rule_table: &'static str,
    /// Each rule's id, its name and what it asks.
    rules: Vec<(Uuid, String, LegacyRuleFilter)>,
}

impl PrivacyRules {
    /// The rules of `kind` - only the rule `only`, when it is set (Run now): `None` when the
    /// project has none.
    pub(crate) async fn read(
        pool: &PgPool,
        kind: RuleRecordKind,
        project_id: Uuid,
        only: Option<Uuid>,
    ) -> Result<Option<Self>, DomainError> {
        let Some(spec) = PrivacyRuleTableSpec::for_kind(kind) else {
            return Ok(None);
        };
        let monitor_cols = if spec.monitor_join.is_some() {
            r#", "monitorNamePattern", "monitorDescriptionPattern""#
        } else {
            r#", NULL::text AS "monitorNamePattern", NULL::text AS "monitorDescriptionPattern""#
        };
        // Every name here is the schema's own, never the caller's.
        let sql = format!(
            r#"SELECT "_id", "name", "criteria",
                      "{title}" AS "titlePattern",
                      "{desc}" AS "descPattern"
                      {monitor_cols}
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
            return Ok(None);
        }

        let mut rule_ids = Vec::with_capacity(rows.len());
        for row in &rows {
            rule_ids.push(
                row.try_get::<Uuid, _>("_id")
                    .map_err(|e| pg_failed("PrivacyRules._id", e))?,
            );
        }
        let (severity_table, severity_col) = spec.severity_join;
        let mut sevs_by_rule =
            load_rule_join_sets(pool, severity_table, spec.rule_fk, severity_col, &rule_ids)
                .await?;
        let mut labels_by_rule = load_rule_join_sets(
            pool,
            spec.label_filter_join,
            spec.rule_fk,
            "labelId",
            &rule_ids,
        )
        .await?;
        let mut mons_by_rule = match spec.monitor_join {
            Some(tbl) => {
                load_rule_join_sets(pool, tbl, spec.rule_fk, "monitorId", &rule_ids).await?
            }
            None => HashMap::new(),
        };
        let mut mon_labels_by_rule = match spec.monitor_label_join {
            Some(tbl) => load_rule_join_sets(pool, tbl, spec.rule_fk, "labelId", &rule_ids).await?,
            None => HashMap::new(),
        };

        let text = |row: &sqlx::postgres::PgRow, column: &str| -> Option<String> {
            row.try_get::<Option<String>, _>(column)
                .ok()
                .flatten()
                .filter(|s| !s.trim().is_empty())
        };
        let rules = rows
            .iter()
            .zip(rule_ids)
            .map(|(row, rule_id)| {
                let filter = LegacyRuleFilter {
                    criteria: row.try_get("criteria").ok().flatten(),
                    severity_ids: sevs_by_rule.remove(&rule_id).unwrap_or_default(),
                    label_ids: labels_by_rule.remove(&rule_id).unwrap_or_default(),
                    monitor_ids: mons_by_rule.remove(&rule_id).unwrap_or_default(),
                    monitor_label_ids: mon_labels_by_rule.remove(&rule_id).unwrap_or_default(),
                    title_pattern: text(row, "titlePattern"),
                    description_pattern: text(row, "descPattern"),
                    monitor_name_pattern: text(row, "monitorNamePattern"),
                    monitor_description_pattern: text(row, "monitorDescriptionPattern"),
                    ..LegacyRuleFilter::default()
                };
                let name = text(row, "name").unwrap_or_else(|| "Unnamed Rule".to_string());
                (rule_id, name, filter)
            })
            .collect();
        Ok(Some(Self {
            project_id,
            rule_table: spec.rule_table,
            rules,
        }))
    }

    /// The names of the rules that match `subject`. One that cannot be checked in full counts as
    /// matching.
    pub(crate) fn matching(&self, subject: &RuleSubject) -> Vec<String> {
        let matches = |rule_id: &Uuid, filter: &LegacyRuleFilter| {
            ask_rule(filter, subject).unwrap_or_else(|| {
                tracing::warn!(
                    project_id = %self.project_id,
                    record_id = %subject.record_id,
                    rule = %rule_id,
                    "{} could not be checked in full; it counts as matching",
                    self.rule_table
                );
                true
            })
        };
        self.rules
            .iter()
            .filter(|(rule_id, _, filter)| matches(rule_id, filter))
            .map(|(_, name, _)| name.clone())
            .collect()
    }
}

/// Plans the project's enabled privacy rules of `kind` - only the rule `only`, when it is set
/// (Run now) - for the record `record_id`: `None` when the project has no such rule or the
/// record is gone. A record already private is planned only when `plans_private` is set: a
/// create asks no rule then, a run reports the rule as applied already.
pub(crate) async fn plan_privacy_rules(
    pool: &PgPool,
    kind: RuleRecordKind,
    (project_id, record_id): (Uuid, Uuid),
    only: Option<Uuid>,
    plans_private: bool,
) -> Result<Option<PrivacyRulePlan>, DomainError> {
    let Some(spec) = PrivacyRuleTableSpec::for_kind(kind) else {
        return Ok(None);
    };
    let Some(rules) = PrivacyRules::read(pool, kind, project_id, only).await? else {
        return Ok(None);
    };
    let is_private: Option<Option<bool>> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        r#"SELECT "isPrivate" FROM "{record}"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        record = spec.record_table,
    )))
    .bind(record_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(|e| pg_failed(spec.record_table, e))?;
    let is_private = match is_private {
        None => return Ok(None),
        Some(is_private) => is_private == Some(true),
    };
    if is_private && !plans_private {
        return Ok(Some(PrivacyRulePlan {
            is_private,
            matched: Vec::new(),
        }));
    }
    let subject = load_rule_subject(pool, kind, project_id, record_id).await?;
    Ok(subject.map(|subject| PrivacyRulePlan {
        is_private,
        matched: rules.matching(&subject),
    }))
}

/// The names of the project's privacy rules of `kind` that match `draft`.
async fn privacy_rules_matching_draft(
    pool: &PgPool,
    kind: RuleRecordKind,
    draft: DraftRuleRecord,
) -> Result<Vec<String>, DomainError> {
    let Some(rules) = PrivacyRules::read(pool, kind, draft.project_id, None).await? else {
        return Ok(Vec::new());
    };
    let subject = draft_rule_subject(pool, draft).await?;
    Ok(rules.matching(&subject))
}

/// What a project's privacy rules say of a record that is not written yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PrivacyOfNew {
    /// The names of the rules that make it private: none, and it stays as its create has it.
    Rules(Vec<String>),
    /// They could not be read. The record is private until they can be: its create asks again,
    /// and then its follow-up job does.
    Unread,
}

/// Where a create keeps the names of the privacy rules that make its record private, for the
/// record's feed.
pub(crate) const PRIVACY_RULES_APPLIED: &str = "privacyRulesApplied";

impl PrivacyOfNew {
    /// Asks the rules of `kind` about `draft`.
    pub(crate) async fn of_draft(
        pool: &PgPool,
        kind: RuleRecordKind,
        draft: DraftRuleRecord,
    ) -> Self {
        let project_id = draft.project_id;
        Self::of(
            privacy_rules_matching_draft(pool, kind, draft).await,
            project_id,
        )
    }

    /// The names of the rules that `matching` holds, or that they could not be read.
    pub(crate) fn of(matching: Result<Vec<String>, DomainError>, project_id: Uuid) -> Self {
        matching.map_or_else(
            |error| {
                tracing::error!(
                    %project_id,
                    %error,
                    "The privacy rules of a new record could not be read: it is private until they are"
                );
                Self::Unread
            },
            Self::Rules,
        )
    }

    /// Whether the record is private by them.
    pub(crate) fn is_private(&self) -> bool {
        !matches!(self, Self::Rules(names) if names.is_empty())
    }

    /// Hands it to the steps of the record's create that follow its write, in the create's `misc`
    /// data, which its follow-up job keeps too.
    pub(crate) fn hand_on(self, misc: &mut Map<String, Value>) {
        match self {
            Self::Rules(names) => {
                misc.insert(PRIVACY_RULES_APPLIED.to_string(), json!(names));
            }
            Self::Unread => {
                misc.insert(PRIVACY_RULES_UNREAD.to_string(), Value::Bool(true));
            }
        }
    }
}

/// The table of the records a family's privacy rules make private, and the feed line of one
/// that `rule_names` made private.
pub(crate) fn privacy_rule_record(
    kind: RuleRecordKind,
    rule_names: &[String],
) -> Option<(&'static str, String)> {
    let spec = PrivacyRuleTableSpec::for_kind(kind)?;
    Some((
        spec.record_table,
        privacy_rule_feed_markdown(&spec, rule_names),
    ))
}

/// Node's `*PrivacyRuleEngineService.applyRulesTo*`, run first when an incident, alert or episode
/// is created, before anything is posted or sent about it: the project's enabled privacy rules are
/// matched against the record as label rules are, and when one matches the record is marked
/// private - read only by its owners, Project Admins and Project Owners. A rule that cannot be
/// checked in full counts as matching, as Node's do: a record is hidden rather than shown when
/// its rules cannot be read.
pub async fn apply_privacy_rules(
    pool: &PgPool,
    kind: RuleRecordKind,
    project_id: Uuid,
    record_id: Uuid,
) -> Result<PrivacyRulesApplied, DomainError> {
    let Some(spec) = PrivacyRuleTableSpec::for_kind(kind) else {
        return Ok(PrivacyRulesApplied::default());
    };
    let plan = plan_privacy_rules(pool, kind, (project_id, record_id), None, false).await?;
    let Some(PrivacyRulePlan {
        is_private: false,
        matched,
    }) = plan
    else {
        return Ok(PrivacyRulesApplied::default());
    };
    if matched.is_empty() {
        return Ok(PrivacyRulesApplied::default());
    }

    let marked = sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"UPDATE "{record}"
           SET "isPrivate" = TRUE, "updatedAt" = NOW()
           WHERE "_id" = $1 AND "projectId" = $2 AND "isPrivate" IS NOT TRUE"#,
        record = spec.record_table,
    )))
    .bind(record_id)
    .bind(project_id)
    .execute(pool)
    .await
    .map_err(|e| pg_failed(spec.record_table, e))?;
    if marked.rows_affected() == 0 {
        return Ok(PrivacyRulesApplied::default());
    }
    let feed_markdown = privacy_rule_feed_markdown(&spec, &matched);
    Ok(PrivacyRulesApplied {
        rule_names: matched,
        feed_markdown: Some(feed_markdown),
    })
}
