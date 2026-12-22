//! Run now on a label, an owner or a privacy rule (Node's `RuleRunner`): one rule applied to the
//! records that are there already. A rule fires when a record is created, so one written later
//! never reaches the records before it.
//!
//! A run goes over the project a bounded pass at a time ([`RECORDS_PER_PASS`]), by the records'
//! ids, and each pass hands back where the next one starts: applying a rule changes no id, so no
//! record is passed over or evaluated twice. Each record goes through the engine a create goes
//! through (`rules`), so a run does what a create does, and running a rule again adds nothing. What
//! a run adds is in the audit log as the person's who ran it, and the owners it adds are told only
//! when they asked for that.
//!
//! The rules run here are the label and owner rules of incidents, alerts, their episodes and
//! scheduled maintenance events, and the privacy rules of incidents, alerts and their episodes:
//! [`rule_of`]. A privacy rule makes what it matches private, as it would have on create, and its
//! feed says which rule did; one private already is left as it is.
//!
//! The rules that keep a status page's monitors and monitor groups, and an SLO's monitors, in step
//! with what they match sync again when they are run ([`sync_rule_of`], [`run_sync_pass`]): one
//! page or one SLO, in one pass.

use crate::hooks::{write_feed_entry, FeedEntryWrite, FeedRecordKind};
use crate::rules::{
    apply_chosen_label_rules, apply_chosen_owner_rules, plan_privacy_rules, privacy_rule_record,
    LabelRuleTableSpec, OwnerRuleTableSpec, PrivacyRulePlan, RuleApplication, RuleOutcome,
    RuleRecordKind,
};
use crate::state::DomainError;
use ou_db_pg::{find_table, InteractionProps, PgRow, PgService};
use ou_model_hooks::feed::RED_500;
use ou_model_hooks::monitor_rules::slos::SloMonitors;
use ou_model_hooks::monitor_rules::status_pages::{PageRules, MONITORS, MONITOR_GROUPS};
use serde::Serialize;
use serde_json::Value;
use sqlx::PgPool;
use uuid::Uuid;

/// The records one pass evaluates (`RULE_RUN_RESOURCES_PER_PASS`).
pub const RECORDS_PER_PASS: usize = 200;

/// What a rule does to the records it matches.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuleAction {
    /// Adds labels to them.
    AddLabels,
    /// Adds owners to them.
    AddOwners,
    /// Makes them private.
    MarkPrivate,
}

/// The records a rule of `rule_type` is over, and what it does to them; `None` for a kind of rule
/// that is not run here.
pub fn rule_of(rule_type: &str) -> Option<(RuleRecordKind, RuleAction)> {
    use RuleAction::{AddLabels, AddOwners, MarkPrivate};
    Some(match rule_type {
        "IncidentLabelRule" => (RuleRecordKind::Incident, AddLabels),
        "IncidentOwnerRule" => (RuleRecordKind::Incident, AddOwners),
        "AlertLabelRule" => (RuleRecordKind::Alert, AddLabels),
        "AlertOwnerRule" => (RuleRecordKind::Alert, AddOwners),
        "IncidentEpisodeLabelRule" => (RuleRecordKind::IncidentEpisode, AddLabels),
        "IncidentEpisodeOwnerRule" => (RuleRecordKind::IncidentEpisode, AddOwners),
        "AlertEpisodeLabelRule" => (RuleRecordKind::AlertEpisode, AddLabels),
        "AlertEpisodeOwnerRule" => (RuleRecordKind::AlertEpisode, AddOwners),
        "ScheduledMaintenanceLabelRule" => (RuleRecordKind::ScheduledMaintenance, AddLabels),
        "ScheduledMaintenanceOwnerRule" => (RuleRecordKind::ScheduledMaintenance, AddOwners),
        "IncidentPrivacyRule" => (RuleRecordKind::Incident, MarkPrivate),
        "AlertPrivacyRule" => (RuleRecordKind::Alert, MarkPrivate),
        "IncidentEpisodePrivacyRule" => (RuleRecordKind::IncidentEpisode, MarkPrivate),
        "AlertEpisodePrivacyRule" => (RuleRecordKind::AlertEpisode, MarkPrivate),
        _ => return None,
    })
}

/// A rule that keeps what a status page or an SLO shows in step with what it matches
/// (`RuleRunAction.SyncStatusPageMonitors`, `SyncSloMonitors`).
#[derive(Debug, Clone, Copy)]
pub enum SyncRule {
    /// A status page monitor rule, or monitor group rule: the page's resources it owns.
    Page(&'static PageRules),
    /// An SLO monitor rule: the monitors of its SLO, which all of the SLO's rules decide.
    Slo,
}

impl SyncRule {
    /// The rules' table.
    pub fn table(self) -> &'static str {
        match self {
            Self::Page(pages) => pages.table(),
            Self::Slo => "ServiceLevelObjectiveMonitorRule",
        }
    }
}

/// The sync rule a rule of `rule_type` is; `None` for any other kind of rule.
pub fn sync_rule_of(rule_type: &str) -> Option<SyncRule> {
    Some(match rule_type {
        "StatusPageMonitorRule" => SyncRule::Page(&MONITORS),
        "StatusPageMonitorGroupRule" => SyncRule::Page(&MONITOR_GROUPS),
        "ServiceLevelObjectiveMonitorRule" => SyncRule::Slo,
        _ => return None,
    })
}

/// One run of a sync rule, as it was asked for.
#[derive(Debug, Clone)]
pub struct SyncRuleRun {
    /// What the rule keeps in step.
    pub sync: SyncRule,
    /// The rule.
    pub rule_id: Uuid,
    /// The project it is run in.
    pub project_id: Uuid,
    /// Who runs it.
    pub props: InteractionProps,
}

/// The rule, as a sync reads it: refused when it is another project's, gone or turned off
/// (`assertRuleCanRun`); with an SLO monitor rule's SLO.
async fn sync_rule_to_run(pool: &PgPool, run: &SyncRuleRun) -> Result<Option<Uuid>, DomainError> {
    let table = run.sync.table();
    let slo_column = match run.sync {
        SyncRule::Slo => r#""serviceLevelObjectiveId""#,
        SyncRule::Page(_) => "NULL::uuid",
    };
    // The table is one of the three rules', never the caller's.
    let sql = format!(
        r#"SELECT "isEnabled", {slo_column} FROM "{table}"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#
    );
    let rule: Option<(Option<bool>, Option<Uuid>)> =
        sqlx::query_as(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(run.rule_id)
            .bind(run.project_id)
            .fetch_optional(pool)
            .await
            .map_err(|error| read_failed("the rule", &error))?;
    let refused = |why: &str| DomainError::BadData(why.to_string());
    let (is_enabled, slo) = rule.ok_or_else(|| refused("Rule not found."))?;
    if is_enabled != Some(true) {
        return Err(refused(
            "This rule is disabled. Enable it before running it.",
        ));
    }
    Ok(slo)
}

/// Runs a sync rule (`syncStatusPageMonitorRule`, `syncStatusPageMonitorGroupRule`,
/// `syncSloMonitorRule`): what it keeps in step synced again, as whoever ran it, in one pass - a
/// page's resources it adds, brings back in line and takes off, or the monitors its SLO's rules
/// add and let go.
pub async fn run_sync_pass(
    pool: &PgPool,
    service: &PgService,
    slos: &SloMonitors,
    run: &SyncRuleRun,
) -> Result<RuleRunPassResult, DomainError> {
    let slo = sync_rule_to_run(pool, run).await?;
    let by = run.props.on_behalf_of();
    let table = run.sync.table();
    let failed = |error: ou_db_pg::DbError| {
        DomainError::Internal(format!(
            "{table} {} could not be synced: {error}",
            run.rule_id
        ))
    };
    let mut result = RuleRunPassResult::default();
    match run.sync {
        SyncRule::Page(pages) => {
            let changed = pages
                .sync_rule(service, &run.rule_id.to_string(), &by)
                .await
                .map_err(failed)?;
            result.resources_updated = changed.updated.len();
            result.items_added = changed.added.len();
            result.items_removed = changed.removed.len();
        }
        SyncRule::Slo => {
            // The SLO is the rule's, read in the caller's project - never the request's.
            let slo = slo.ok_or_else(|| DomainError::BadData("Rule not found.".to_string()))?;
            let changed = slos
                .sync_slo(service, &slo.to_string(), &by)
                .await
                .map_err(failed)?;
            result.items_added = changed.attached.len();
            result.items_removed = changed.detached.len();
        }
    }
    Ok(result)
}

/// The table of a kind's privacy rules.
const fn privacy_rule_table(kind: RuleRecordKind) -> &'static str {
    match kind {
        RuleRecordKind::Incident => "IncidentPrivacyRule",
        RuleRecordKind::Alert => "AlertPrivacyRule",
        RuleRecordKind::IncidentEpisode => "IncidentEpisodePrivacyRule",
        RuleRecordKind::AlertEpisode => "AlertEpisodePrivacyRule",
        // No privacy rule is over a scheduled maintenance event ([`rule_of`]).
        RuleRecordKind::ScheduledMaintenance => "",
    }
}

/// Where a kind's feed is.
const fn feed_of(kind: RuleRecordKind) -> FeedRecordKind {
    match kind {
        RuleRecordKind::Incident => FeedRecordKind::Incident,
        RuleRecordKind::Alert => FeedRecordKind::Alert,
        RuleRecordKind::IncidentEpisode => FeedRecordKind::IncidentEpisode,
        RuleRecordKind::AlertEpisode => FeedRecordKind::AlertEpisode,
        RuleRecordKind::ScheduledMaintenance => FeedRecordKind::ScheduledMaintenance,
    }
}

/// The table of the records of a kind.
const fn record_table(kind: RuleRecordKind) -> &'static str {
    match kind {
        RuleRecordKind::Incident => "Incident",
        RuleRecordKind::Alert => "Alert",
        RuleRecordKind::IncidentEpisode => "IncidentEpisode",
        RuleRecordKind::AlertEpisode => "AlertEpisode",
        RuleRecordKind::ScheduledMaintenance => "ScheduledMaintenance",
    }
}

/// One pass of a run.
#[derive(Debug, Clone)]
pub struct RuleRunPass {
    /// The records the rule is over, and what it does to them.
    pub rule: (RuleRecordKind, RuleAction),
    /// The rule.
    pub rule_id: Uuid,
    /// The project it is run in.
    pub project_id: Uuid,
    /// Where the pass starts: what the one before it answered.
    pub cursor: Option<Uuid>,
    /// Whether the owners it adds are told, when the rule says so.
    pub notify_owners: bool,
    /// Who runs it.
    pub props: InteractionProps,
}

/// What a pass did (`RuleRunPassResult`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RuleRunPassResult {
    /// The records it evaluated.
    pub resources_evaluated: usize,
    /// Those the rule matched.
    pub resources_matched: usize,
    /// Those it changed: one that had what the rule adds is left as it was.
    pub resources_updated: usize,
    /// The labels or owners it added.
    pub items_added: usize,
    /// What a sync rule took off its page or its SLO; none for the rest, which only add, or make
    /// private.
    pub items_removed: usize,
    /// The records it could not change. The log says why.
    pub resources_failed: usize,
    /// Where the next pass starts; `None` once every record was evaluated.
    pub next_cursor: Option<Uuid>,
    /// Whether the owners it added are told.
    pub owners_notified: bool,
}

/// A rule as a run reads it: its own fields, and how many labels or owners it names.
async fn load_rule(pool: &PgPool, pass: &RuleRunPass) -> Result<Option<(Value, i64)>, sqlx::Error> {
    let (kind, action) = pass.rule;
    let count = |join: &str, key: &str| {
        format!(r#"(SELECT COUNT(*) FROM "{join}" WHERE "{key}" = r."_id")"#)
    };
    let (table, names) = match action {
        RuleAction::AddLabels => {
            let spec = LabelRuleTableSpec::for_kind(kind);
            (spec.rule_table, count(spec.label_to_add_join, spec.rule_fk))
        }
        RuleAction::AddOwners => {
            let spec = OwnerRuleTableSpec::for_kind(kind);
            let users = count(spec.owner_user_rule_join, spec.rule_fk);
            let teams = count(spec.owner_team_rule_join, spec.rule_fk);
            (spec.rule_table, format!("{users} + {teams}"))
        }
        // A privacy rule names nothing it adds: it makes what it matches private. A bigint, as
        // the counts are.
        RuleAction::MarkPrivate => (privacy_rule_table(kind), "1::bigint".to_string()),
    };
    let sql = format!(
        r#"SELECT to_jsonb(r), {names}
           FROM "{table}" r
           WHERE r."_id" = $1 AND r."projectId" = $2 AND r."deletedAt" IS NULL"#
    );
    sqlx::query_as(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(pass.rule_id)
        .bind(pass.project_id)
        .fetch_optional(pool)
        .await
}

/// Whether the rule's fields that start with `prefix` say it copies something from the records'
/// resources: a rule that names nothing itself still has plenty to add.
fn inherits(rule: &Value, prefix: &str) -> bool {
    rule.as_object().is_some_and(|fields| {
        fields
            .iter()
            .any(|(name, value)| name.starts_with(prefix) && *value == Value::Bool(true))
    })
}

/// The rule, refused when there is none, when it is turned off, and when it adds nothing.
async fn rule_to_run(pool: &PgPool, pass: &RuleRunPass) -> Result<Value, DomainError> {
    let refused = |why: &str| DomainError::BadData(why.to_string());
    let (rule, names) = load_rule(pool, pass)
        .await
        .map_err(|error| read_failed("the rule", &error))?
        .ok_or_else(|| refused("Rule not found."))?;
    // Turned off by someone: running it by hand would say otherwise than its switch.
    if rule.get("isEnabled") != Some(&Value::Bool(true)) {
        return Err(refused(
            "This rule is disabled. Enable it before running it.",
        ));
    }
    let (copied, nothing) = match pass.rule.1 {
        RuleAction::AddLabels => (
            "inheritLabelsFrom",
            "This rule has no labels to add, so running it would do nothing.",
        ),
        RuleAction::AddOwners => (
            "inheritOwnersFrom",
            "This rule has no owners to add, so running it would do nothing.",
        ),
        RuleAction::MarkPrivate => return Ok(rule),
    };
    if names == 0 && !inherits(&rule, copied) {
        return Err(refused(nothing));
    }
    Ok(rule)
}

fn read_failed(what: &str, error: &sqlx::Error) -> DomainError {
    DomainError::Internal(format!("a rule run could not read {what}: {error}"))
}

/// Makes the record private when the privacy rule matches it (`applyRules` of a privacy rule's
/// engine): written through its table as the person who ran the rule, with a feed entry that
/// names the rule. One private already is the rule applied already.
async fn mark_private(
    pool: &PgPool,
    service: &PgService,
    pass: &RuleRunPass,
    record_id: Uuid,
) -> Result<RuleOutcome, DomainError> {
    let (kind, _) = pass.rule;
    let plan = plan_privacy_rules(
        pool,
        kind,
        (pass.project_id, record_id),
        Some(pass.rule_id),
        true,
    )
    .await?;
    let Some(PrivacyRulePlan {
        is_private,
        matched,
    }) = plan.filter(|plan| !plan.matched.is_empty())
    else {
        return Ok(RuleOutcome::default());
    };
    let applied = RuleOutcome {
        matched: true,
        ..RuleOutcome::default()
    };
    let Some((table, feed_markdown)) = privacy_rule_record(kind, &matched) else {
        return Ok(applied);
    };
    let Some(descriptor) = find_table(table).filter(|_| !is_private) else {
        return Ok(applied);
    };
    let by = pass.props.on_behalf_of();
    let written = service
        .update_one_by_id(
            descriptor,
            record_id,
            PgRow::from_iter([("isPrivate".to_string(), Value::Bool(true))]),
            None,
            &by,
        )
        .await
        .map_err(|error| DomainError::Internal(format!("{table} {record_id}: {error}")))?;
    if written == 0 {
        return Ok(applied);
    }
    write_feed_entry(
        service,
        FeedEntryWrite {
            kind: feed_of(kind),
            project_id: &pass.project_id.to_string(),
            record_id: &record_id.to_string(),
            event_type: "PrivacyRuleExecuted",
            markdown: feed_markdown,
            more_info: None,
            display_color: Some(RED_500.to_string()),
        },
        &by,
    )
    .await;
    Ok(RuleOutcome {
        added: 1,
        ..applied
    })
}

/// Applies the rule to one record, and has the audit log say who added the labels.
async fn apply(
    pool: &PgPool,
    service: &PgService,
    pass: &RuleRunPass,
    record_id: Uuid,
    application: &RuleApplication,
) -> Result<RuleOutcome, DomainError> {
    let (kind, action) = pass.rule;
    let record = (pass.project_id, record_id);
    match action {
        RuleAction::AddOwners => {
            return apply_chosen_owner_rules(pool, service, kind, record, application).await;
        }
        RuleAction::MarkPrivate => return mark_private(pool, service, pass, record_id).await,
        RuleAction::AddLabels => {}
    }
    let outcome = apply_chosen_label_rules(pool, kind, record, application).await?;
    if let Some(table) = find_table(record_table(kind)).filter(|_| outcome.added > 0) {
        service
            .record_update_in_audit_log(
                table,
                record_id,
                pass.project_id,
                &pass.props.on_behalf_of(),
            )
            .await;
    }
    Ok(outcome)
}

/// Runs one pass.
pub async fn run_pass(
    pool: &PgPool,
    service: &PgService,
    pass: &RuleRunPass,
) -> Result<RuleRunPassResult, DomainError> {
    let rule = rule_to_run(pool, pass).await?;
    let (kind, action) = pass.rule;
    let sql = format!(
        r#"SELECT "_id" FROM "{}"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL AND ($2::uuid IS NULL OR "_id" > $2)
           ORDER BY "_id" ASC
           LIMIT $3"#,
        record_table(kind)
    );
    let records: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(pass.project_id)
        .bind(pass.cursor)
        .bind(i64::try_from(RECORDS_PER_PASS).unwrap_or(i64::MAX))
        .fetch_all(pool)
        .await
        .map_err(|error| read_failed("the project's records", &error))?;
    let application = RuleApplication {
        only: Some(pass.rule_id),
        may_tell_owners: pass.notify_owners,
        written_as: Some(pass.props.on_behalf_of()),
    };
    let mut result = RuleRunPassResult {
        resources_evaluated: records.len(),
        owners_notified: action == RuleAction::AddOwners
            && pass.notify_owners
            && rule.get("notifyOwners") != Some(&Value::Bool(false)),
        ..RuleRunPassResult::default()
    };
    for &record_id in &records {
        let outcome = apply(pool, service, pass, record_id, &application)
            .await
            .unwrap_or_else(|error| {
                tracing::error!(
                    rule_id = %pass.rule_id,
                    %record_id,
                    %error,
                    "a rule run failed on a record"
                );
                // Counted as matched: the run tried to change it.
                RuleOutcome {
                    matched: true,
                    has_failed: true,
                    ..RuleOutcome::default()
                }
            });
        result.resources_matched += usize::from(outcome.matched);
        result.resources_failed += usize::from(outcome.has_failed);
        result.resources_updated += usize::from(outcome.added > 0);
        result.items_added += outcome.added;
    }
    // A full page only suggests there is more: the next pass settles it by coming back empty.
    result.next_cursor = records
        .last()
        .copied()
        .filter(|_| records.len() == RECORDS_PER_PASS);
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Every rule run here is one Node ran, of a table this server has.
    #[test]
    fn the_rules_run_here_are_label_owner_and_privacy_rules_of_five_kinds_of_record() {
        let kinds = [
            "Incident",
            "Alert",
            "IncidentEpisode",
            "AlertEpisode",
            "ScheduledMaintenance",
        ];
        for kind in kinds {
            for (suffix, action) in [
                ("LabelRule", RuleAction::AddLabels),
                ("OwnerRule", RuleAction::AddOwners),
            ] {
                let rule_type = format!("{kind}{suffix}");
                let rule = rule_of(&rule_type);
                assert_eq!(rule.map(|(of, _)| record_table(of)), Some(kind));
                assert_eq!(rule.map(|(_, does)| does), Some(action));
                assert!(find_table(&rule_type).is_some(), "{rule_type}");
            }
        }
        for kind in ["Incident", "Alert", "IncidentEpisode", "AlertEpisode"] {
            let rule_type = format!("{kind}PrivacyRule");
            let rule = rule_of(&rule_type);
            assert_eq!(rule.map(|(of, _)| record_table(of)), Some(kind));
            assert_eq!(rule.map(|(_, does)| does), Some(RuleAction::MarkPrivate));
            assert_eq!(
                rule.map(|(of, _)| privacy_rule_table(of)),
                Some(rule_type.as_str())
            );
            assert!(find_table(&rule_type).is_some(), "{rule_type}");
        }
        for other in [
            "ScheduledMaintenancePrivacyRule",
            "MonitorLabelRule",
            "StatusPageMonitorRule",
            "",
        ] {
            assert_eq!(rule_of(other), None, "{other}");
        }
    }

    #[test]
    fn the_sync_rules_are_the_status_page_and_slo_monitor_rules() {
        for rule_type in [
            "StatusPageMonitorRule",
            "StatusPageMonitorGroupRule",
            "ServiceLevelObjectiveMonitorRule",
        ] {
            assert_eq!(
                sync_rule_of(rule_type).map(SyncRule::table),
                Some(rule_type)
            );
            assert!(rule_of(rule_type).is_none(), "{rule_type}");
            assert!(find_table(rule_type).is_some(), "{rule_type}");
        }
        assert!(sync_rule_of("MonitorLabelRule").is_none());
        assert!(sync_rule_of("").is_none());
    }

    #[test]
    fn a_rule_that_copies_from_a_resource_has_something_to_add() {
        let rule = json!({ "inheritLabelsFromHosts": true, "inheritLabelsFromMonitors": false });
        assert!(inherits(&rule, "inheritLabelsFrom"));
        assert!(!inherits(&rule, "inheritOwnersFrom"));
        assert!(!inherits(
            &json!({ "inheritLabelsFromHosts": null }),
            "inheritLabelsFrom"
        ));
    }
}
