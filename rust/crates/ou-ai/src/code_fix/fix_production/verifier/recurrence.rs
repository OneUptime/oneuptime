//! The Recurrence check (Node's `RecurrenceFixWatch`): a merged fix of the root cause an
//! investigation found (`FixFromIncident`), watched in production.
//!
//! The investigated incident (or alert) names the monitors that raised it; how many incidents
//! (or alerts) they raised in the month before the merge is counted once, on the fix's first
//! check, and kept (`productionBaseline.recurrence`). The deploy that ships the fix is found
//! among every change of the project - an incident names no service - and from its rollout
//! grace on, every incident (or alert) the monitors raise is a recurrence.
//! [`decide_recurrence_verdict`] decides; the incidents live in PostgreSQL, so they are counted
//! on every check.
//!
//! A decided fix says so on the investigated incident's feed - fixed in production, or not - and
//! a regressed one on the first recurrence's too, so whoever responds to it knows a fix for it
//! already shipped.

use chrono::{DateTime, Duration, Utc};
use ou_markdown::escape::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_model_hooks::state_order;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sqlx::Row;
use uuid::Uuid;

use super::{
    database_error, text_column, to_iso, uuid_of, FixProductionVerifier, FollowedFix, VerifierRun,
};
use crate::code_fix::fix_production::check::FixProductionStatus;
use crate::code_fix::fix_production::feed::{
    post_note, pull_request_link, REGRESSED_NOTE_COLOR, VERIFIED_NOTE_COLOR,
};
use crate::code_fix::fix_production::recurrence_verdict::{
    decide_recurrence_verdict, RecurrenceMeasure, RecurrenceSubjectKind, RECURRENCE_FIX_THRESHOLDS,
};
use crate::code_fix::fix_production::side_effect_guard::{
    GuardedFixProductionVerdict, SideEffectGuardInput,
};
use crate::code_fix::fix_production::verdict::{quote_name, FixProductionVerdict};
use crate::AiError;

/// What a fix of an incident's or an alert's root cause counted before its merge
/// (`RecurrenceFixBaseline`).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecurrenceFixBaseline {
    /// Recurrences are counted of the investigated subject's kind.
    pub subject_kind: String,
    pub monitor_ids: Vec<String>,
    /// The incidents (or alerts) those monitors raised in the window.
    pub count: u64,
    /// ISO-8601: the window counted, before the merge.
    pub from: String,
    pub to: String,
    /// ISO-8601: the last check that found one of their incidents (or alerts) open after the
    /// deploy. A monitor raises no other while one is open, so the deployed fix's quiet time
    /// counts from then.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub open_seen_at: Option<String>,
}

/// The investigated incident or alert - or the monitors a pull request registered from outside
/// names - as the watch reads it (`RecurrenceSubject`).
#[derive(Debug, Clone)]
struct RecurrenceSubject {
    kind: RecurrenceSubjectKind,
    id: Option<Uuid>,
    /// "INC-42", "#42".
    label: String,
    monitor_ids: Vec<Uuid>,
    /// `monitor "API health"`, or "its monitors".
    monitor_label: String,
    /// The first service linked to it, when any.
    service_id: Option<Uuid>,
}

/// An incident or an alert a monitor raised since the deploy (`Recurrence`).
#[derive(Debug, Clone)]
struct Recurrence {
    id: Uuid,
    label: String,
}

/// A monitor, as a subject names it.
#[derive(Debug, Clone)]
struct NamedMonitor {
    id: Uuid,
    name: Option<String>,
}

/// "INC-42", else "#42" (`labelOf`).
fn label_of(with_prefix: Option<String>, number: Option<i32>) -> String {
    with_prefix
        .filter(|label| !label.is_empty())
        .or_else(|| {
            number
                .filter(|number| *number != 0)
                .map(|number| format!("#{number}"))
        })
        .unwrap_or_default()
}

/// The subject, or the verdict that there is no monitor to watch for it (`toSubject`).
fn to_subject(
    kind: RecurrenceSubjectKind,
    id: Option<Uuid>,
    label: String,
    monitors: Vec<NamedMonitor>,
    service_id: Option<Uuid>,
) -> Result<RecurrenceSubject, FixProductionVerdict> {
    if monitors.is_empty() {
        return Err(FixProductionVerdict::new(
            FixProductionStatus::Unverifiable,
            format!(
                "No monitor raised the {} this fix was opened for, so there is no monitor to watch for it again.",
                kind.as_str()
            ),
        ));
    }
    let monitor_label = match monitors.as_slice() {
        [only] => match only.name.as_deref().filter(|name| !name.is_empty()) {
            Some(name) => format!("monitor {}", quote_name(name)),
            None => "its monitor".to_string(),
        },
        _ => "its monitors".to_string(),
    };
    Ok(RecurrenceSubject {
        kind,
        id,
        label,
        monitor_ids: monitors.iter().map(|monitor| monitor.id).collect(),
        monitor_label,
        service_id,
    })
}

/// `"Incident"` and its links, or `"Alert"`'s.
struct SubjectTables {
    record: &'static str,
    number: &'static str,
    number_with_prefix: &'static str,
    services: &'static str,
    record_key: &'static str,
}

const INCIDENT_TABLES: SubjectTables = SubjectTables {
    record: "Incident",
    number: "incidentNumber",
    number_with_prefix: "incidentNumberWithPrefix",
    services: "IncidentService",
    record_key: "incidentId",
};

const ALERT_TABLES: SubjectTables = SubjectTables {
    record: "Alert",
    number: "alertNumber",
    number_with_prefix: "alertNumberWithPrefix",
    services: "AlertService",
    record_key: "alertId",
};

fn tables_of(kind: RecurrenceSubjectKind) -> &'static SubjectTables {
    match kind {
        RecurrenceSubjectKind::Incident => &INCIDENT_TABLES,
        RecurrenceSubjectKind::Alert => &ALERT_TABLES,
    }
}

/// Which of the monitors' incidents (or alerts) a statement reads: `record` is the row's alias,
/// `$1` the project and `$2` the monitors.
fn raised_by_monitors(kind: RecurrenceSubjectKind) -> &'static str {
    match kind {
        RecurrenceSubjectKind::Incident => {
            r#"record."projectId" = $1 AND record."deletedAt" IS NULL AND EXISTS (
                   SELECT 1 FROM "IncidentMonitor" link
                   WHERE link."incidentId" = record."_id" AND link."monitorId" = ANY($2))"#
        }
        RecurrenceSubjectKind::Alert => {
            r#"record."projectId" = $1 AND record."deletedAt" IS NULL
               AND record."monitorId" = ANY($2)"#
        }
    }
}

impl FixProductionVerifier {
    /// A fix of an incident's or an alert's root cause's check (`RecurrenceFixWatch.verify`):
    /// its monitors' count before the merge once, then its deploy, then what they raised since.
    pub(super) async fn verify_recurrence_fix(
        &self,
        fix: &mut FollowedFix,
        run: &mut VerifierRun,
    ) -> Result<(), AiError> {
        let subject = match self.recurrence_subject(fix).await? {
            Ok(subject) => subject,
            Err(verdict) => {
                self.settle(fix, run, verdict, None).await?;
                return Ok(());
            }
        };
        let merged_at = fix.merged_at_of(run.now);
        let mut baseline: Option<RecurrenceFixBaseline> = fix.baseline("recurrence");
        if baseline.is_none() {
            let from = merged_at - Duration::days(RECURRENCE_FIX_THRESHOLDS.baseline_days);
            let measured = RecurrenceFixBaseline {
                subject_kind: subject.kind.as_str().to_string(),
                monitor_ids: subject
                    .monitor_ids
                    .iter()
                    .map(ToString::to_string)
                    .collect(),
                count: self
                    .count_raised(
                        fix.project_id,
                        subject.kind,
                        &subject.monitor_ids,
                        from,
                        merged_at,
                    )
                    .await?,
                from: to_iso(from),
                to: to_iso(merged_at),
                open_seen_at: None,
            };
            self.save_baseline(fix, "recurrence", json!(measured))
                .await?;
            baseline = Some(measured);
        }
        let Some(mut baseline) = baseline else {
            return Ok(());
        };
        let external_service_id = self
            .external_watch(fix)
            .and_then(|watch| uuid_of(watch.target_service_id.as_deref()));
        let Some(shipped) = self
            .await_deploy(fix, run, external_service_id, merged_at)
            .await?
        else {
            return Ok(());
        };
        // The monitors watched are the ones the fix's baseline counted.
        let monitor_ids: Vec<Uuid> = baseline
            .monitor_ids
            .iter()
            .filter_map(|id| uuid_of(Some(id)))
            .collect();
        let kind = RecurrenceSubjectKind::parse(&baseline.subject_kind)
            .unwrap_or(RecurrenceSubjectKind::Alert);
        let since = shipped.deployed_at
            + Duration::minutes(RECURRENCE_FIX_THRESHOLDS.rollout_grace_minutes);
        let (recurrences, has_open_subject) = tokio::join!(
            self.count_raised(fix.project_id, kind, &monitor_ids, since, run.now),
            self.has_open(fix.project_id, kind, &monitor_ids),
        );
        let (recurrences, has_open_subject) = (recurrences?, has_open_subject?);
        let first_recurrence = if recurrences > 0 {
            self.first_raised(fix.project_id, kind, &monitor_ids, since, run.now)
                .await?
        } else {
            None
        };
        // While one is open the monitor raises no other: quiet counts from after it.
        if has_open_subject && run.now >= since {
            baseline.open_seen_at = Some(to_iso(run.now));
            self.save_baseline(fix, "recurrence", json!(baseline))
                .await?;
        }
        let deploy_label = shipped.label();
        let target = decide_recurrence_verdict(&RecurrenceMeasure {
            deployed_at: shipped.deployed_at,
            now: run.now,
            subject_kind: kind,
            recurrences,
            first_recurrence_label: first_recurrence
                .as_ref()
                .map(|recurrence| recurrence.label.as_str()),
            baseline_count: baseline.count,
            has_open_subject,
            open_seen_at: baseline
                .open_seen_at
                .as_deref()
                .and_then(|at| DateTime::parse_from_rfc3339(at).ok())
                .map(|at| at.with_timezone(&Utc)),
            deploy_label: &deploy_label,
            monitor_label: &subject.monitor_label,
        });
        let deploy = shipped.deploy();
        let verdict = self
            .guard
            .guard_verdict(SideEffectGuardInput {
                verdict: target,
                project_id: fix.project_id,
                service_id: subject.service_id,
                monitor_ids: &monitor_ids,
                shipped: &deploy,
                now: run.now,
                exclude_exception_fingerprints: &[],
            })
            .await;
        self.settle(
            fix,
            run,
            verdict.verdict.clone(),
            shipped.is_new.then_some(&shipped),
        )
        .await?;
        if matches!(
            verdict.verdict.status,
            FixProductionStatus::Verified | FixProductionStatus::Regressed
        ) {
            self.post_recurrence_verdict(
                fix,
                &subject,
                &verdict,
                first_recurrence.as_ref(),
                &deploy_label,
            )
            .await;
        }
        Ok(())
    }

    /// The outside pull request's registration, when the fix is one.
    fn external_watch(&self, fix: &FollowedFix) -> Option<super::ExternalWatch> {
        fix.baseline("externalWatch")
    }

    /// The investigated incident or alert and its monitors, or the verdict that there is nothing
    /// to watch: no subject any more, or one no monitor raised (`readSubject`).
    async fn recurrence_subject(
        &self,
        fix: &FollowedFix,
    ) -> Result<Result<RecurrenceSubject, FixProductionVerdict>, AiError> {
        let run = self.read_run(fix).await?;
        let external = self.external_watch(fix);
        // What a pull request registered from outside names, read only when no run opened it.
        let outside = |pick: fn(&super::ExternalWatch) -> Option<&str>| {
            if run.is_some() {
                return None;
            }
            external.as_ref().and_then(|watch| uuid_of(pick(watch)))
        };
        let incident_id = run
            .as_ref()
            .and_then(|run| run.incident_id)
            .or_else(|| outside(|watch| watch.target_incident_id.as_deref()));
        let alert_id = run
            .as_ref()
            .and_then(|run| run.alert_id)
            .or_else(|| outside(|watch| watch.target_alert_id.as_deref()));
        let external_service_id = outside(|watch| watch.target_service_id.as_deref());
        for (kind, id) in [
            (RecurrenceSubjectKind::Incident, incident_id),
            (RecurrenceSubjectKind::Alert, alert_id),
        ] {
            let Some(id) = id else {
                continue;
            };
            if let Some(subject) = self
                .read_raised_subject(fix.project_id, kind, id, external_service_id)
                .await?
            {
                return Ok(subject);
            }
        }
        let monitor_ids: Vec<Uuid> = match (&run, &external) {
            (None, Some(watch)) => watch
                .target_monitor_ids
                .iter()
                .flatten()
                .filter_map(Value::as_str)
                .filter(|id| id.len() == 36)
                .filter_map(|id| Uuid::parse_str(id).ok())
                .collect(),
            _ => Vec::new(),
        };
        if !monitor_ids.is_empty() {
            let kind = external
                .as_ref()
                .and_then(|watch| watch.target_subject_kind.as_deref())
                .and_then(RecurrenceSubjectKind::parse)
                .unwrap_or(RecurrenceSubjectKind::Incident);
            let monitors = self.monitors_named(fix.project_id, &monitor_ids).await?;
            return Ok(to_subject(
                kind,
                None,
                String::new(),
                monitors,
                external_service_id,
            ));
        }
        Ok(Err(FixProductionVerdict::new(
            FixProductionStatus::Unverifiable,
            "The incident or alert this fix was opened for no longer exists, so whether it happens again cannot be watched.",
        )))
    }

    /// The incident (or alert) `id` of the project, with its monitors and its first service -
    /// none when it is gone.
    async fn read_raised_subject(
        &self,
        project_id: Uuid,
        kind: RecurrenceSubjectKind,
        id: Uuid,
        fallback_service_id: Option<Uuid>,
    ) -> Result<Option<Result<RecurrenceSubject, FixProductionVerdict>>, AiError> {
        let tables = tables_of(kind);
        let row = sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"SELECT "_id", "{number}" AS "number", "{with_prefix}" AS "withPrefix"
               FROM "{record}" WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
            number = tables.number,
            with_prefix = tables.number_with_prefix,
            record = tables.record,
        )))
        .bind(id)
        .bind(project_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(database_error)?;
        let Some(row) = row else {
            return Ok(None);
        };
        let label = label_of(
            text_column(&row, "withPrefix"),
            row.try_get("number").map_err(database_error)?,
        );
        let monitors_sql = match kind {
            RecurrenceSubjectKind::Incident => {
                r#"SELECT monitor."_id", monitor."name"
                   FROM "IncidentMonitor" link
                   INNER JOIN "Monitor" monitor
                     ON monitor."_id" = link."monitorId" AND monitor."deletedAt" IS NULL
                   WHERE link."incidentId" = $1
                   ORDER BY monitor."_id""#
            }
            RecurrenceSubjectKind::Alert => {
                r#"SELECT monitor."_id", monitor."name"
                   FROM "Alert" record
                   INNER JOIN "Monitor" monitor
                     ON monitor."_id" = record."monitorId" AND monitor."deletedAt" IS NULL
                   WHERE record."_id" = $1"#
            }
        };
        let monitors = sqlx::query(monitors_sql)
            .bind(id)
            .fetch_all(&self.pool)
            .await
            .map_err(database_error)?
            .iter()
            .map(|row| {
                Ok(NamedMonitor {
                    id: row.try_get("_id")?,
                    name: text_column(row, "name"),
                })
            })
            .collect::<Result<Vec<_>, sqlx::Error>>()
            .map_err(database_error)?;
        let service_id: Option<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT service."_id" FROM "{services}" link
               INNER JOIN "Service" service
                 ON service."_id" = link."serviceId" AND service."deletedAt" IS NULL
               WHERE link."{record_key}" = $1
               ORDER BY service."_id" LIMIT 1"#,
            services = tables.services,
            record_key = tables.record_key,
        )))
        .bind(id)
        .fetch_optional(&self.pool)
        .await
        .map_err(database_error)?;
        Ok(Some(to_subject(
            kind,
            Some(id),
            label,
            monitors,
            service_id.or(fallback_service_id),
        )))
    }

    /// The monitors of `ids` in the project, with their names.
    async fn monitors_named(
        &self,
        project_id: Uuid,
        ids: &[Uuid],
    ) -> Result<Vec<NamedMonitor>, AiError> {
        sqlx::query(
            r#"SELECT "_id", "name" FROM "Monitor"
               WHERE "_id" = ANY($1) AND "projectId" = $2 AND "deletedAt" IS NULL
               ORDER BY "_id""#,
        )
        .bind(ids)
        .bind(project_id)
        .fetch_all(&self.pool)
        .await
        .map_err(database_error)?
        .iter()
        .map(|row| {
            Ok(NamedMonitor {
                id: row.try_get("_id")?,
                name: text_column(row, "name"),
            })
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()
        .map_err(database_error)
    }

    /// The incidents (or alerts) the monitors raised between `from` and `to` (`countRaised`).
    async fn count_raised(
        &self,
        project_id: Uuid,
        kind: RecurrenceSubjectKind,
        monitor_ids: &[Uuid],
        from: DateTime<Utc>,
        to: DateTime<Utc>,
    ) -> Result<u64, AiError> {
        if to <= from {
            return Ok(0);
        }
        let count: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT COUNT(*)::bigint FROM "{record}" record
               WHERE {raised} AND record."createdAt" >= $3 AND record."createdAt" <= $4"#,
            record = tables_of(kind).record,
            raised = raised_by_monitors(kind),
        )))
        .bind(project_id)
        .bind(monitor_ids)
        .bind(from)
        .bind(to)
        .fetch_one(&self.pool)
        .await
        .map_err(database_error)?;
        Ok(u64::try_from(count).unwrap_or(0))
    }

    /// The first incident (or alert) the monitors raised between `from` and `to`
    /// (`firstRaised`).
    async fn first_raised(
        &self,
        project_id: Uuid,
        kind: RecurrenceSubjectKind,
        monitor_ids: &[Uuid],
        from: DateTime<Utc>,
        to: DateTime<Utc>,
    ) -> Result<Option<Recurrence>, AiError> {
        let tables = tables_of(kind);
        let row = sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"SELECT record."_id", record."{number}" AS "number",
                      record."{with_prefix}" AS "withPrefix"
               FROM "{record}" record
               WHERE {raised} AND record."createdAt" >= $3 AND record."createdAt" <= $4
               ORDER BY record."createdAt" ASC LIMIT 1"#,
            number = tables.number,
            with_prefix = tables.number_with_prefix,
            record = tables.record,
            raised = raised_by_monitors(kind),
        )))
        .bind(project_id)
        .bind(monitor_ids)
        .bind(from)
        .bind(to)
        .fetch_optional(&self.pool)
        .await
        .map_err(database_error)?;
        let Some(row) = row else {
            return Ok(None);
        };
        Ok(Some(Recurrence {
            id: row.try_get("_id").map_err(database_error)?,
            label: label_of(
                text_column(&row, "withPrefix"),
                row.try_get("number").map_err(database_error)?,
            ),
        }))
    }

    /// Whether one of the monitors' incidents (or alerts) is still open (`hasOpen`): in a state
    /// of the project's that does not count as resolved.
    async fn has_open(
        &self,
        project_id: Uuid,
        kind: RecurrenceSubjectKind,
        monitor_ids: &[Uuid],
    ) -> Result<bool, AiError> {
        let (state_table, current_state) = match kind {
            RecurrenceSubjectKind::Incident => ("IncidentState", "currentIncidentStateId"),
            RecurrenceSubjectKind::Alert => ("AlertState", "currentAlertStateId"),
        };
        let unresolved = self.unresolved_state_ids(project_id, state_table).await?;
        sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT EXISTS (SELECT 1 FROM "{record}" record
               WHERE {raised} AND record."{current_state}" = ANY($3))"#,
            record = tables_of(kind).record,
            raised = raised_by_monitors(kind),
        )))
        .bind(project_id)
        .bind(monitor_ids)
        .bind(&unresolved)
        .fetch_one(&self.pool)
        .await
        .map_err(database_error)
    }

    /// The project's states in `state_table` that do not count as resolved: above its resolved
    /// state (`getUnresolvedIncidentStateIds`, `getUnresolvedAlertStateIds`).
    async fn unresolved_state_ids(
        &self,
        project_id: Uuid,
        state_table: &str,
    ) -> Result<Vec<Uuid>, AiError> {
        let definition = state_order::state_list_of_table(state_table).ok_or_else(|| {
            AiError::Internal(format!("No state list is defined for {state_table}."))
        })?;
        let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"SELECT "_id"::text AS "_id", "name", "order"::integer AS "order", "createdAt",
                      "isCreatedState", "isAcknowledgedState", "isResolvedState", "isArchived"
               FROM "{state_table}" WHERE "projectId" = $1 AND "deletedAt" IS NULL"#
        )))
        .bind(project_id)
        .fetch_all(&self.pool)
        .await
        .map_err(database_error)?;
        let states: Vec<state_order::StateListRow> = rows
            .iter()
            .map(|row| {
                let mut state = Map::new();
                state.insert(
                    "_id".to_string(),
                    json!(row.try_get::<String, _>("_id").unwrap_or_default()),
                );
                state.insert("name".to_string(), json!(text_column(row, "name")));
                state.insert(
                    "order".to_string(),
                    json!(row.try_get::<Option<i32>, _>("order").ok().flatten()),
                );
                state.insert(
                    "createdAt".to_string(),
                    json!(row
                        .try_get::<Option<DateTime<Utc>>, _>("createdAt")
                        .ok()
                        .flatten()
                        .map(to_iso)),
                );
                for flag in [
                    "isCreatedState",
                    "isAcknowledgedState",
                    "isResolvedState",
                    "isArchived",
                ] {
                    state.insert(
                        flag.to_string(),
                        json!(row.try_get::<Option<bool>, _>(flag).ok().flatten()),
                    );
                }
                state_order::to_state_list_row(definition, &state)
            })
            .collect();
        Ok(state_order::sort_rows(&states)
            .into_iter()
            .filter(|row| {
                !row.id.is_empty()
                    && !row.has("isResolvedState")
                    && state_order::reached_built_in(definition, &states, row)
                        != Some("isResolvedState")
            })
            .filter_map(|row| Uuid::parse_str(&row.id).ok())
            .collect())
    }

    /// The verdict on the investigated incident's (or alert's) feed and - for a fix that did not
    /// stop it - on the first recurrence's (`postVerdict`). Best-effort: a note that cannot be
    /// written is logged, and the verdict stands.
    async fn post_recurrence_verdict(
        &self,
        fix: &FollowedFix,
        subject: &RecurrenceSubject,
        verdict: &GuardedFixProductionVerdict,
        first_recurrence: Option<&Recurrence>,
        deploy_label: &str,
    ) {
        let is_verified = verdict.verdict.status == FixProductionStatus::Verified;
        let pull_request =
            pull_request_link(fix.pull_request_number, fix.pull_request_url.as_deref());
        let summary = verdict.verdict.summary.as_str();
        if let Some(subject_id) = subject.id {
            let lead = if is_verified {
                "✅ **OneUptime AI's fix worked in production:** "
            } else if verdict.side_effect_regressed {
                "⚠️ **OneUptime AI's fix caused collateral regressions in production:** "
            } else {
                "⚠️ **OneUptime AI's fix did not stop this:** "
            };
            let markdown = note(
                &[lead, " ", ""],
                &[
                    MarkdownArg::Text(summary),
                    MarkdownArg::Markdown(&pull_request),
                ],
            );
            post_note(
                &self.db,
                fix.id,
                fix.project_id,
                subject.kind,
                subject_id,
                if is_verified {
                    VERIFIED_NOTE_COLOR
                } else {
                    REGRESSED_NOTE_COLOR
                },
                markdown,
            )
            .await;
        }
        let Some(first_recurrence) = first_recurrence.filter(|_| !is_verified) else {
            return;
        };
        if subject.label.is_empty() {
            return;
        }
        let kind = subject.kind.as_str();
        let markdown = note(
            &[
                "⚠️ **This happened again after an AI fix shipped:** OneUptime AI's fix for ",
                " ",
                " shipped in ",
                ", and ",
                " raised this ",
                " since, so its root cause may not be fixed. ",
                "",
            ],
            &[
                MarkdownArg::Text(kind),
                MarkdownArg::Text(&subject.label),
                MarkdownArg::Text(deploy_label),
                MarkdownArg::Text(&subject.monitor_label),
                MarkdownArg::Text(kind),
                MarkdownArg::Markdown(&pull_request),
            ],
        );
        post_note(
            &self.db,
            fix.id,
            fix.project_id,
            subject.kind,
            first_recurrence.id,
            REGRESSED_NOTE_COLOR,
            markdown,
        )
        .await;
    }
}

/// `mdText` of a template: its values escaped where they stand.
fn note(literals: &[&str], values: &[MarkdownArg<'_>]) -> MarkdownText {
    FeedMarkdown::template(literals, values)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn monitor(name: Option<&str>) -> NamedMonitor {
        NamedMonitor {
            id: Uuid::new_v4(),
            name: name.map(str::to_string),
        }
    }

    #[test]
    fn a_subject_is_labelled_by_its_number_and_its_monitors_by_their_name() {
        assert_eq!(label_of(Some("INC-42".to_string()), Some(42)), "INC-42");
        assert_eq!(label_of(Some(String::new()), Some(42)), "#42");
        assert_eq!(label_of(None, None), "");
        let one = to_subject(
            RecurrenceSubjectKind::Incident,
            None,
            "INC-42".to_string(),
            vec![monitor(Some("API health"))],
            None,
        );
        assert_eq!(
            one.map(|subject| subject.monitor_label).ok().as_deref(),
            Some("monitor \"API health\"")
        );
        let nameless = to_subject(
            RecurrenceSubjectKind::Alert,
            None,
            String::new(),
            vec![monitor(None)],
            None,
        );
        assert_eq!(
            nameless
                .map(|subject| subject.monitor_label)
                .ok()
                .as_deref(),
            Some("its monitor")
        );
        let two = to_subject(
            RecurrenceSubjectKind::Incident,
            None,
            String::new(),
            vec![monitor(Some("a")), monitor(Some("b"))],
            None,
        );
        assert_eq!(
            two.map(|subject| subject.monitor_label).ok().as_deref(),
            Some("its monitors")
        );
        assert_eq!(
            to_subject(
                RecurrenceSubjectKind::Alert,
                None,
                String::new(),
                Vec::new(),
                None
            )
            .err(),
            Some(FixProductionVerdict::new(
                FixProductionStatus::Unverifiable,
                "No monitor raised the alert this fix was opened for, so there is no monitor to watch for it again."
            ))
        );
    }
}

#[cfg(test)]
#[path = "recurrence_tests.rs"]
mod coverage_tests;
