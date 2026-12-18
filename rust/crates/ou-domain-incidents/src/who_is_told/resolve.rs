//! Every monitor's chain at once, for breaks only (`WhoIsToldService.resolveProject`): what the
//! project shares is read once, each monitor's criteria are resolved into what they open, and
//! each incident and alert into the policies it pages and whom they reach - with the breaks
//! worked out by the same rules as a monitor's card (`getWhoIsToldBreaks`).
//!
//! Not complete yet, so nothing reads it: an incident's or alert's privacy, label and owner
//! rules, the owners named and the owners no Created email reaches, the incident an alert
//! incident rule declares and the episode a grouping rule opens are still to be worked out
//! (#14672). Until they are, Setup Health refuses an answer a chain would change.

use super::context::{read_project_context, ProjectContext, ServerSettings};
use super::criteria::{
    monitor_criteria, pick_severity, render_text, MonitorCriteria, MonitorOfChain, Template,
};
use super::model::{get_breaks, Criteria, Event, ProjectFacts, RecordKind, WhoIsToldResult};
use super::oncall_rules::{
    matching_rules, read_enabled_rules, DraftRecord, OnCallRule, RuleMonitor,
};
use super::paging::{Paging, PagingRule};
use crate::readiness::PersonReadiness;
use crate::state::{DomainError, IncidentsDomainState};
use sqlx::{PgPool, Row};
use uuid::Uuid;

/// How many monitors one read takes (`SETUP_HEALTH_MONITOR_PAGE_SIZE`).
const MONITOR_PAGE_SIZE: i64 = 1_000;

fn failed(what: &'static str) -> impl FnOnce(sqlx::Error) -> DomainError {
    move |error| DomainError::Internal(format!("Who is told could not read {what}: {error}"))
}

/// The monitors whose chains Setup Health works out (`readMonitors`, then `chainMonitors`): the
/// project's monitors that are not archived, turned off or Manual, in the order they were made,
/// with what a resolve reads of each (`WHO_IS_TOLD_MONITOR_SELECT`).
pub async fn read_chain_monitors(
    pool: &PgPool,
    project: Uuid,
) -> Result<Vec<MonitorOfChain>, DomainError> {
    let mut monitors: Vec<MonitorOfChain> = Vec::new();
    let mut skip: i64 = 0;
    loop {
        let rows = sqlx::query(
            r#"SELECT m."_id"::text AS "id", m."name", m."description", m."slug", m."monitorType",
                      m."monitorSteps", m."disableActiveMonitoring",
                      COALESCE((SELECT array_agg(l."labelId"::text ORDER BY l."labelId")
                                FROM "MonitorLabel" l WHERE l."monitorId" = m."_id"),
                               ARRAY[]::text[]) AS "labelIds"
               FROM "Monitor" m
               WHERE m."projectId" = $1 AND m."deletedAt" IS NULL
                 AND NOT COALESCE(m."isArchived", false)
               ORDER BY m."createdAt" ASC, m."_id" ASC
               LIMIT $2 OFFSET $3"#,
        )
        .bind(project)
        .bind(MONITOR_PAGE_SIZE)
        .bind(skip)
        .fetch_all(pool)
        .await
        .map_err(failed("the monitors"))?;
        let read = i64::try_from(rows.len()).unwrap_or(i64::MAX);
        for row in &rows {
            let text = |column: &str| {
                row.try_get::<Option<String>, _>(column)
                    .ok()
                    .flatten()
                    .unwrap_or_default()
            };
            let is_turned_off = row
                .try_get::<Option<bool>, _>("disableActiveMonitoring")
                .ok()
                .flatten()
                .unwrap_or(false);
            let monitor_type = text("monitorType");
            if is_turned_off || monitor_type == "Manual" {
                continue;
            }
            monitors.push(MonitorOfChain {
                id: text("id"),
                name: text("name"),
                description: text("description"),
                slug: text("slug"),
                monitor_type,
                monitor_steps: row.try_get("monitorSteps").ok().flatten(),
                label_ids: row
                    .try_get::<Option<Vec<String>>, _>("labelIds")
                    .ok()
                    .flatten()
                    .unwrap_or_default(),
            });
        }
        if read < MONITOR_PAGE_SIZE {
            break;
        }
        skip = skip.saturating_add(read);
    }
    Ok(monitors)
}

/// What a resolve of a project reads once and hands every monitor.
struct Resolve<'a> {
    context: &'a ProjectContext,
    paging: Paging<'a>,
    incident_rules: Vec<OnCallRule>,
    alert_rules: Vec<OnCallRule>,
}

impl Resolve<'_> {
    /// The policies an incident or alert pages, and whom: those its template names, then each
    /// on-call rule's that matches it (`makeEvent`, `resolvePaging`).
    async fn event(
        &mut self,
        kind: RecordKind,
        monitor: &MonitorOfChain,
        template: &Template,
        severity: Uuid,
    ) -> Result<Event, DomainError> {
        let (title, description) = render_text(monitor, template);
        let rule_monitor = RuleMonitor {
            id: monitor.id.clone(),
            name: monitor.name.clone(),
            description: monitor.description.clone(),
            label_ids: monitor.label_ids.clone(),
        };
        let severity_id = severity.to_string();
        let record = DraftRecord {
            kind,
            title: &title,
            description: &description,
            severity_id: &severity_id,
            label_ids: &template.label_ids,
            monitor: &rule_monitor,
            owner_ids: &[],
        };
        let rules = match kind {
            RecordKind::Incident => &self.incident_rules,
            RecordKind::Alert => &self.alert_rules,
        };
        let matched: Vec<PagingRule> = matching_rules(rules, &record)
            .into_iter()
            .map(|rule| PagingRule {
                id: rule.id.clone(),
                name: rule.name.clone(),
                policy_ids: rule.policy_ids.clone(),
            })
            .collect();
        let paging = self
            .paging
            .resolve_paging(
                kind,
                severity,
                &template.on_call_policy_ids,
                true,
                &matched,
                false,
            )
            .await?;
        Ok(Event {
            policies: paging.policies,
            is_private: template.is_private,
            ..Event::new(kind)
        })
    }

    /// An incident or alert a criteria would open (`resolveIncident`, `resolveAlert`): none
    /// when the project has no severity of its kind to give it.
    async fn open(
        &mut self,
        kind: RecordKind,
        monitor: &MonitorOfChain,
        template: &Template,
    ) -> Result<Option<Event>, DomainError> {
        let severities = match kind {
            RecordKind::Incident => &self.context.incident_severities,
            RecordKind::Alert => &self.context.alert_severities,
        };
        let Some(severity) = pick_severity(severities, &template.severity_id)
            .and_then(|severity| Uuid::parse_str(&severity.id).ok())
        else {
            return Ok(None);
        };
        Ok(Some(self.event(kind, monitor, template, severity).await?))
    }

    /// One criteria (`resolveCriteria`): the status it sets and what it opens; none when it is
    /// switched off, or does neither.
    async fn criteria(
        &mut self,
        monitor: &MonitorOfChain,
        criteria: &MonitorCriteria,
    ) -> Result<Option<Criteria>, DomainError> {
        if criteria.is_disabled {
            return Ok(None);
        }
        let status_name = criteria
            .monitor_status_id
            .as_ref()
            .and_then(|id| self.context.status_names.get(id))
            .cloned();
        let mut events = Vec::new();
        for template in &criteria.incidents {
            events.extend(self.open(RecordKind::Incident, monitor, template).await?);
        }
        for template in &criteria.alerts {
            events.extend(self.open(RecordKind::Alert, monitor, template).await?);
        }
        if status_name.is_none() && events.is_empty() {
            return Ok(None);
        }
        Ok(Some(Criteria {
            status_name,
            events,
        }))
    }

    /// One monitor's chain (`resolveMonitor`).
    async fn monitor(&mut self, monitor: &MonitorOfChain) -> Result<WhoIsToldResult, DomainError> {
        let mut criteria = Vec::new();
        for item in monitor_criteria(monitor.monitor_steps.as_ref()) {
            criteria.extend(self.criteria(monitor, &item).await?);
        }
        let facts = ProjectFacts {
            project_has_incident_on_call_rules: self.context.project_has_incident_on_call_rules,
            project_has_alert_on_call_rules: self.context.project_has_alert_on_call_rules,
            project_has_on_call_policies: self.context.project_has_on_call_policies,
        };
        let breaks = get_breaks(&criteria, &self.context.channels, &facts, &|_| false);
        Ok(WhoIsToldResult {
            monitor_id: monitor.id.clone(),
            monitor_name: monitor.name.clone(),
            criteria,
            channels: self.context.channels.clone(),
            breaks,
            facts,
        })
    }
}

/// Every monitor's chain at once (`resolveProject`): what the project shares is read once -
/// its channels, severities, statuses, policies and on-call rules - every policy's levels and
/// every person's rules once however many monitors reach them, and `readiness` (the project's
/// Readiness) gives every responder's methods up front.
pub async fn resolve_project(
    pool: &PgPool,
    state: &IncidentsDomainState,
    server: &ServerSettings,
    project: Uuid,
    monitors: &[MonitorOfChain],
    readiness: Option<&[PersonReadiness]>,
) -> Result<Vec<WhoIsToldResult>, DomainError> {
    if monitors.is_empty() {
        return Ok(Vec::new());
    }
    let incident_rules = read_enabled_rules(pool, project, RecordKind::Incident).await?;
    let alert_rules = read_enabled_rules(pool, project, RecordKind::Alert).await?;
    let context = read_project_context(pool, state, server, project).await?;
    let now = state.clock.now();
    let mut resolve = Resolve {
        context: &context,
        paging: Paging::new(pool, state, server, &context, now),
        incident_rules,
        alert_rules,
    };
    for person in readiness.unwrap_or_default() {
        resolve.paging.keep_readiness(person);
    }
    let mut results = Vec::with_capacity(monitors.len());
    for monitor in monitors {
        results.push(resolve.monitor(monitor).await?);
    }
    Ok(results)
}
