//! Every monitor's chain at once, for breaks only (`WhoIsToldService.resolveProject`): what the
//! project shares is read once, each monitor's criteria are resolved into what they open, and
//! each incident and alert into the policies it pages and whom they reach - with the breaks
//! worked out by the same rules as a monitor's card (`getWhoIsToldBreaks`).
//!
//! Not complete yet, so nothing reads it: what owner and label rules inherit from resources
//! other than the monitor, the incident an alert incident rule declares and the episode a
//! grouping rule opens are still to be worked out (#14672). Until they are, Setup Health
//! refuses an answer a chain would change.

use super::context::{read_project_context, ProjectContext, ServerSettings};
use super::criteria::{
    monitor_criteria, pick_severity, render_text, MonitorCriteria, MonitorOfChain, Template,
};
use super::model::{
    get_breaks, Criteria, Event, OwnerAddedBy, ProjectFacts, RecordKind, WhoIsToldResult,
};
use super::owners::{
    device_id_for_monitor, event_owners, owner_rule_additions, NamedOwners, OwnerIdLists,
    OwnersReached,
};
use super::paging::{Paging, PagingRule};
use super::plans::{label_plan, privacy_rules_that_apply, with_added_labels, LabelPlan};
use super::record_rules::{
    matching_on_call_rules, matching_rules, read_enabled_rules, DraftRecord, InheritSource,
    RecordRule, RuleEngine, RuleMonitor,
};
use crate::readiness::PersonReadiness;
use crate::state::{DomainError, IncidentsDomainState};
use sqlx::{PgPool, Row};
use std::collections::HashMap;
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

/// The rules of one kind of record a resolve reads once (`readProjectContext`): on-call,
/// privacy, label and owner rules.
#[derive(Debug, Default)]
struct RulesOfKind {
    on_call: Vec<RecordRule>,
    privacy: Vec<RecordRule>,
    labels: Vec<RecordRule>,
    owners: Vec<RecordRule>,
}

impl RulesOfKind {
    async fn read(pool: &PgPool, project: Uuid, kind: RecordKind) -> Result<Self, DomainError> {
        Ok(Self {
            on_call: read_enabled_rules(pool, project, kind, RuleEngine::OnCall).await?,
            privacy: read_enabled_rules(pool, project, kind, RuleEngine::Privacy).await?,
            labels: read_enabled_rules(pool, project, kind, RuleEngine::Label).await?,
            owners: read_enabled_rules(pool, project, kind, RuleEngine::Owner).await?,
        })
    }

    /// Whether an owner or label rule inherits from a resource other than the monitor
    /// (`inheritsFromResources`, `doLabelRulesInheritFromResources`): then what opens is about
    /// the resources its monitor names or was linked to (`attachResources`).
    fn inherits_from_resources(&self) -> bool {
        self.owners
            .iter()
            .chain(&self.labels)
            .flat_map(|rule| rule.inherits_from.iter())
            .any(|source| *source != InheritSource::Monitors)
    }
}

/// What a resolve of a project reads once and hands every monitor.
struct Resolve<'a> {
    pool: &'a PgPool,
    context: &'a ProjectContext,
    paging: Paging<'a>,
    incident_rules: RulesOfKind,
    alert_rules: RulesOfKind,
    owners: OwnersReached,
}

/// Who a matched owner rule's inherited sources are owned by, of those a resolve reads: the
/// monitor's owners (`InheritedOwnersCache`).
async fn inherited_owners(
    owners: &mut OwnersReached,
    pool: &PgPool,
    matched: &[&RecordRule],
    monitor: &MonitorOfChain,
) -> Result<HashMap<InheritSource, OwnerIdLists>, DomainError> {
    let inherits_monitor = matched
        .iter()
        .any(|rule| rule.inherits_from.contains(&InheritSource::Monitors));
    if !inherits_monitor {
        return Ok(HashMap::new());
    }
    let read = owners.monitor_owners(pool, &monitor.id).await?;
    Ok(HashMap::from([(InheritSource::Monitors, read)]))
}

impl Resolve<'_> {
    /// What one incident or alert a criteria would open tells, and who, as its create tells it
    /// (`resolveIncidentRecord`, `resolveAlert`): made private by its criteria or its privacy
    /// rules; owned by whom its criteria names, the network device its monitor watches and its
    /// owner rules add; labelled by its label rules; then the policies its template names and
    /// those of each on-call rule that matches it - an alert's matched on who owns it too
    /// (`makeEvent`, `resolvePaging`).
    async fn event(
        &mut self,
        kind: RecordKind,
        monitor: &MonitorOfChain,
        step_id: &str,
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
        let project = self.context.project_id;
        let had = &template.label_ids;
        // The record as its rules see it, with the labels its criteria gives it.
        let record = DraftRecord {
            kind,
            title: &title,
            description: &description,
            severity_id: &severity_id,
            label_ids: had,
            monitor: &rule_monitor,
            owner_ids: None,
        };
        let rules = match kind {
            RecordKind::Incident => &self.incident_rules,
            RecordKind::Alert => &self.alert_rules,
        };
        // 1. Privacy rules, unless it is private already.
        let is_private = template.is_private
            || !privacy_rules_that_apply(&rules.privacy, &record, template.is_private).is_empty();
        // 2. Owner rules, and who it is owned by.
        let owner_matched = matching_rules(&rules.owners, &record);
        let inherited =
            inherited_owners(&mut self.owners, self.pool, &owner_matched, monitor).await?;
        let additions = owner_rule_additions(&owner_matched, &inherited);
        let device_id = device_id_for_monitor(monitor.monitor_steps.as_ref(), step_id);
        let device_owners = self
            .owners
            .device_owners(self.pool, project, &device_id)
            .await?;
        let owners = event_owners(
            self.pool,
            project,
            &mut self.owners,
            &NamedOwners {
                user_ids: template.owner_user_ids.clone(),
                team_ids: template.owner_team_ids.clone(),
                added_by: Some(OwnerAddedBy::Criteria),
            },
            Some((device_id.as_str(), device_owners)),
            &additions,
        )
        .await?;
        // 3. Label rules: their labels are the record's when its on-call rules match.
        let label_matched = matching_rules(&rules.labels, &record);
        let inherited_labels: HashMap<InheritSource, Vec<String>> =
            HashMap::from([(InheritSource::Monitors, monitor.label_ids.clone())]);
        let plan = match label_plan(self.pool, project, &label_matched, &inherited_labels).await {
            Ok(plan) => plan,
            Err(error) => {
                // A plan that cannot be read adds nothing, as the create labels nothing.
                tracing::debug!("WhoIsTold: the label rules could not be planned: {error}");
                LabelPlan::default()
            }
        };
        let labels = with_added_labels(had, &plan);
        // 4. On-call rules, an alert's on who owns it as its owner rows will hold them.
        let owner_ids: Vec<String> = owners
            .owner_ids
            .user_ids
            .iter()
            .chain(&owners.owner_ids.team_ids)
            .cloned()
            .collect();
        let asked_owners = (kind == RecordKind::Alert).then_some(owner_ids.as_slice());
        let labelled = DraftRecord {
            label_ids: &labels,
            owner_ids: asked_owners,
            ..record
        };
        let matched: Vec<PagingRule> = matching_on_call_rules(&rules.on_call, &labelled)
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
            owners_not_reached: owners.not_reached,
            is_private,
            owner_ids: owners.owner_ids,
            ..Event::new(kind)
        })
    }

    /// An incident or alert a criteria would open (`resolveIncident`, `resolveAlert`): none
    /// when the project has no severity of its kind to give it.
    async fn open(
        &mut self,
        kind: RecordKind,
        monitor: &MonitorOfChain,
        step_id: &str,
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
        Ok(Some(
            self.event(kind, monitor, step_id, template, severity)
                .await?,
        ))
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
            events.extend(
                self.open(
                    RecordKind::Incident,
                    monitor,
                    &criteria.monitor_step_id,
                    template,
                )
                .await?,
            );
        }
        for template in &criteria.alerts {
            events.extend(
                self.open(
                    RecordKind::Alert,
                    monitor,
                    &criteria.monitor_step_id,
                    template,
                )
                .await?,
            );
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

/// Every monitor's chain at once, and whether it leaves something out (`ProjectChains`).
#[derive(Debug, Clone, Default)]
pub struct ProjectChains {
    /// Each monitor's chain, in the order they were handed.
    pub chains: Vec<WhoIsToldResult>,
    /// An owner or label rule inherits from a resource other than the monitor - a host, a
    /// Kubernetes cluster, a Docker or Podman host, a service - which this resolve does not
    /// read yet (`attachResources`): what such a rule adds is left out of the chains.
    pub leaves_out_resources: bool,
}

/// Every monitor's chain at once (`resolveProject`): what the project shares is read once -
/// its channels, severities, statuses, policies and rules - every policy's levels, every
/// person's rules and every owner's standing once however many monitors reach them, and
/// `readiness` (the project's Readiness) gives every responder's methods up front.
pub async fn resolve_project(
    pool: &PgPool,
    state: &IncidentsDomainState,
    server: &ServerSettings,
    project: Uuid,
    monitors: &[MonitorOfChain],
    readiness: Option<&[PersonReadiness]>,
) -> Result<ProjectChains, DomainError> {
    if monitors.is_empty() {
        return Ok(ProjectChains::default());
    }
    let incident_rules = RulesOfKind::read(pool, project, RecordKind::Incident).await?;
    let alert_rules = RulesOfKind::read(pool, project, RecordKind::Alert).await?;
    let leaves_out_resources =
        incident_rules.inherits_from_resources() || alert_rules.inherits_from_resources();
    let context = read_project_context(pool, state, server, project).await?;
    let now = state.clock.now();
    let mut resolve = Resolve {
        pool,
        context: &context,
        paging: Paging::new(pool, state, server, &context, now),
        incident_rules,
        alert_rules,
        owners: OwnersReached::default(),
    };
    for person in readiness.unwrap_or_default() {
        resolve.paging.keep_readiness(person);
    }
    let mut chains = Vec::with_capacity(monitors.len());
    for monitor in monitors {
        chains.push(resolve.monitor(monitor).await?);
    }
    Ok(ProjectChains {
        chains,
        leaves_out_resources,
    })
}
