//! Every monitor's chain at once, for breaks only (`WhoIsToldService.resolveProject`): what the
//! project shares is read once, each monitor's criteria are resolved into what they open, and
//! each incident and alert into the policies it pages and whom they reach - with the breaks
//! worked out by the same rules as a monitor's card (`getWhoIsToldBreaks`).
//!
//! An owner or label rule that inherits from the hosts, Kubernetes clusters, Docker and Podman
//! hosts or services what opens is about reads them as its create attaches them
//! ([`super::resources`]), once per monitor.

use super::context::{read_project_context, ProjectContext, ServerSettings};
use super::criteria::{
    monitor_criteria, pick_severity, render_text, MonitorCriteria, MonitorOfChain, Template,
};
use super::declarations::{declared_description, declared_incident_severity, declared_title};
use super::episodes::{match_episode, plan_new_episode, read_episode_rules, EpisodeRule, OpenedBy};
use super::model::{
    get_breaks, Criteria, Declaration, Episode, Event, GroupingRule, OwnerAddedBy, OwnerIds,
    ProjectFacts, RecordKind, Rule, WhoIsToldResult,
};
use super::owners::{
    device_id_for_monitor, event_owners, owner_rule_additions, NamedOwners, OwnerIdLists,
    OwnersReached,
};
use super::paging::{Paging, PagingRule};
use super::plans::{label_plan, privacy_rules_that_apply, with_added_labels, LabelPlan};
use super::record_rules::{
    first_matching_rule, matching_on_call_rules, matching_rules, read_enabled_rules, DraftRecord,
    InheritSource, RecordRule, RuleEngine, RuleMonitor,
};
use super::resources::{labels_of, RecordResources, ResourcesRead};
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
/// privacy, label, owner and grouping rules, and the rules of the episodes the grouping rules
/// open (#12124).
#[derive(Debug, Default)]
struct RulesOfKind {
    on_call: Vec<RecordRule>,
    privacy: Vec<RecordRule>,
    labels: Vec<RecordRule>,
    owners: Vec<RecordRule>,
    grouping: Vec<RecordRule>,
    episode_on_call: Vec<EpisodeRule>,
    episode_labels: Vec<EpisodeRule>,
}

impl RulesOfKind {
    async fn read(pool: &PgPool, project: Uuid, kind: RecordKind) -> Result<Self, DomainError> {
        // Grouping rules that cannot be read are none (`readAlertGroupingRules`).
        let grouping = read_enabled_rules(pool, project, kind, RuleEngine::Grouping)
            .await
            .unwrap_or_else(|error| {
                tracing::debug!("WhoIsTold: could not read grouping rules: {error}");
                Vec::new()
            });
        // The episode rules only of a kind a grouping rule opens episodes of; ones that cannot
        // be read are none, and the failure is logged (`readEpisodeRules`, `readRulesIf`).
        let (episode_on_call, episode_labels) = if grouping.is_empty() {
            (Vec::new(), Vec::new())
        } else {
            (
                episode_rules_or_none(read_episode_rules(pool, project, kind, true).await),
                episode_rules_or_none(read_episode_rules(pool, project, kind, false).await),
            )
        };
        Ok(Self {
            on_call: read_enabled_rules(pool, project, kind, RuleEngine::OnCall).await?,
            privacy: read_enabled_rules(pool, project, kind, RuleEngine::Privacy).await?,
            labels: read_enabled_rules(pool, project, kind, RuleEngine::Label).await?,
            owners: read_enabled_rules(pool, project, kind, RuleEngine::Owner).await?,
            grouping,
            episode_on_call,
            episode_labels,
        })
    }
}

/// Episode rules as read, or none when they could not be (`readRulesIf`).
fn episode_rules_or_none(read: Result<Vec<EpisodeRule>, DomainError>) -> Vec<EpisodeRule> {
    read.unwrap_or_else(|error| {
        tracing::error!("WhoIsTold: could not read episode rules: {error}");
        Vec::new()
    })
}

/// What a resolve of a project reads once and hands every monitor.
struct Resolve<'a> {
    pool: &'a PgPool,
    context: &'a ProjectContext,
    paging: Paging<'a>,
    incident_rules: RulesOfKind,
    alert_rules: RulesOfKind,
    /// The alert incident rules, top of the list first: an alert that becomes an incident that
    /// pages is no break.
    alert_incident_rules: Vec<RecordRule>,
    owners: OwnersReached,
    /// What each monitor's records are about besides the monitor, read once per monitor.
    resources: ResourcesRead,
}

/// A record about to open, as its create holds it before its rules run.
struct Opening<'a> {
    kind: RecordKind,
    title: &'a str,
    description: &'a str,
    severity: Uuid,
    /// The labels it opens with.
    label_ids: &'a [String],
    /// Private as it opens: by its criteria, or as the alert it is declared from is.
    is_private: bool,
    /// Who it names as owners, and what named them.
    named_owners: NamedOwners,
    /// Whether the owners of the network device its monitor's step watches own it too.
    with_device_owners: bool,
    /// The policies it names: its criteria's.
    named_policy_ids: &'a [String],
    /// Its monitor's name as it holds its monitor, for its episode's words: none for an
    /// incident an alert incident rule declares, which holds its monitor by id only.
    monitor_name: &'a str,
}

/// The alert an alert incident rule declares an incident from, as its create leaves it.
#[derive(Clone, Copy)]
struct DeclaredFrom<'a> {
    title: &'a str,
    description: &'a str,
    severity: Uuid,
    /// Its labels, with those its label rules added.
    label_ids: &'a [String],
    /// Private by its criteria or its privacy rules.
    is_private: bool,
    /// Who owns it.
    owner_ids: &'a OwnerIds,
}

/// What a monitor's rules read of it (`MonitorRuleCriteriaCache`).
fn rule_monitor(monitor: &MonitorOfChain) -> RuleMonitor {
    RuleMonitor {
        id: monitor.id.clone(),
        name: monitor.name.clone(),
        description: monitor.description.clone(),
        monitor_type: monitor.monitor_type.clone(),
        label_ids: monitor.label_ids.clone(),
    }
}

/// The sources the matched rules inherit from, each once, in the switches' order.
fn inherit_sources(matched: &[&RecordRule]) -> Vec<InheritSource> {
    InheritSource::ALL
        .into_iter()
        .filter(|source| {
            matched
                .iter()
                .any(|rule| rule.inherits_from.contains(source))
        })
        .collect()
}

/// What a record from the monitor is about besides the monitor, when one of the sources is
/// another resource; nothing is read otherwise.
async fn resources_for(
    resources: &mut ResourcesRead,
    pool: &PgPool,
    project: Uuid,
    sources: &[InheritSource],
    monitor: &MonitorOfChain,
) -> RecordResources {
    if sources
        .iter()
        .all(|source| *source == InheritSource::Monitors)
    {
        return RecordResources::default();
    }
    resources
        .of(
            pool,
            project,
            &monitor.id,
            &monitor.monitor_type,
            monitor.monitor_steps.as_ref(),
        )
        .await
}

/// Who a matched owner rule's inherited sources are owned by (`InheritedOwnersCache.read`):
/// the monitor's owners, and the owners of the hosts, Kubernetes clusters, Docker and Podman
/// hosts and services what opens is about - each source's resources' together. A source the
/// record has no resource of is left out.
async fn inherited_owners(
    owners: &mut OwnersReached,
    resources: &mut ResourcesRead,
    pool: &PgPool,
    project: Uuid,
    matched: &[&RecordRule],
    monitor: &MonitorOfChain,
) -> Result<HashMap<InheritSource, OwnerIdLists>, DomainError> {
    let sources = inherit_sources(matched);
    let about = resources_for(resources, pool, project, &sources, monitor).await;
    let mut inherited = HashMap::new();
    for source in sources {
        let ids: Vec<String> = match source {
            InheritSource::Monitors => vec![monitor.id.clone()],
            _ => about.ids(source).to_vec(),
        };
        if ids.is_empty() {
            continue;
        }
        inherited.insert(source, owners.owners_of(pool, source, &ids).await?);
    }
    Ok(inherited)
}

/// The labels a matched label rule's inherited sources hold (`readInheritedLabels`): the
/// monitor's, and those of the hosts, Kubernetes clusters, Docker and Podman hosts and
/// services what opens is about, each resource's in turn.
async fn inherited_labels(
    resources: &mut ResourcesRead,
    pool: &PgPool,
    project: Uuid,
    matched: &[&RecordRule],
    monitor: &MonitorOfChain,
) -> Result<HashMap<InheritSource, Vec<String>>, DomainError> {
    let sources = inherit_sources(matched);
    let about = resources_for(resources, pool, project, &sources, monitor).await;
    let mut inherited = HashMap::from([(InheritSource::Monitors, monitor.label_ids.clone())]);
    for source in sources {
        let ids = about.ids(source);
        if source == InheritSource::Monitors || ids.is_empty() {
            continue;
        }
        inherited.insert(source, labels_of(pool, source, ids).await?);
    }
    Ok(inherited)
}

impl Resolve<'_> {
    /// What one new incident or alert tells, and who, as its create tells it
    /// (`resolveIncidentRecord`, `resolveAlert`), with the labels it holds once its rules have
    /// run: made private by its privacy rules unless it is already; owned by whom it names, the
    /// network device its monitor watches and its owner rules add; labelled by its label rules;
    /// then the policies it names and those of each on-call rule that matches it - an alert's
    /// matched on who owns it too (`makeEvent`, `resolvePaging`); and last the episode the
    /// grouping rule that matches it opens (#12124).
    async fn told(
        &mut self,
        monitor: &MonitorOfChain,
        step_id: &str,
        opening: Opening<'_>,
    ) -> Result<(Event, Vec<String>), DomainError> {
        let (card, labels) = self.told_full(monitor, step_id, opening).await?;
        Ok((card.event, labels))
    }

    async fn told_full(
        &mut self,
        monitor: &MonitorOfChain,
        step_id: &str,
        opening: Opening<'_>,
    ) -> Result<(ResolvedCardEvent, Vec<String>), DomainError> {
        let kind = opening.kind;
        let rule_monitor = rule_monitor(monitor);
        let severity_id = opening.severity.to_string();
        let project = self.context.project_id;
        let had = opening.label_ids;
        // The record as its rules see it, with the labels it opens with.
        let record = DraftRecord {
            kind,
            title: opening.title,
            description: opening.description,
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
        let matched_privacy =
            privacy_rules_that_apply(self.pool, &rules.privacy, &record, opening.is_private)
                .await?;
        let privacy_rules: Vec<Rule> = matched_privacy
            .iter()
            .map(|r| Rule {
                id: r.id.clone(),
                name: r.name.clone(),
            })
            .collect();
        let is_private = opening.is_private || !privacy_rules.is_empty();
        // 2. Owner rules, and who it is owned by.
        let owner_matched = matching_rules(self.pool, &rules.owners, &record).await?;
        let inherited = inherited_owners(
            &mut self.owners,
            &mut self.resources,
            self.pool,
            project,
            &owner_matched,
            monitor,
        )
        .await?;
        let additions = owner_rule_additions(&owner_matched, &inherited);
        let owner_rules: Vec<Rule> = additions.rules.iter().map(|a| a.rule.clone()).collect();
        let device_id = device_id_for_monitor(monitor.monitor_steps.as_ref(), step_id);
        let device = if opening.with_device_owners {
            let device_owners = self
                .owners
                .device_owners(self.pool, project, &device_id)
                .await?;
            Some((device_id.as_str(), device_owners))
        } else {
            None
        };
        let has_named_owners = !opening.named_owners.user_ids.is_empty()
            || !opening.named_owners.team_ids.is_empty()
            || device
                .as_ref()
                .is_some_and(|(_, d)| !d.user_ids.is_empty() || !d.team_ids.is_empty());
        let has_rule_owners = !additions.user_ids.is_empty() || !additions.team_ids.is_empty();
        let owners = event_owners(
            self.pool,
            project,
            &mut self.owners,
            &opening.named_owners,
            device,
            &additions,
        )
        .await?;
        let owners_source =
            if owners.owner_ids.user_ids.is_empty() && owners.owner_ids.team_ids.is_empty() {
                "ProjectOwners"
            } else if has_named_owners {
                "Named"
            } else if has_rule_owners {
                "OwnerRules"
            } else {
                "ProjectOwners"
            };
        // 3. Label rules: their labels are the record's when its on-call rules match.
        let label_matched = matching_rules(self.pool, &rules.labels, &record).await?;
        let planned = match inherited_labels(
            &mut self.resources,
            self.pool,
            project,
            &label_matched,
            monitor,
        )
        .await
        {
            Ok(inherited) => label_plan(self.pool, project, &label_matched, &inherited).await,
            Err(error) => Err(error),
        };
        let plan = match planned {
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
        let matched: Vec<PagingRule> = matching_on_call_rules(self.pool, &rules.on_call, &labelled)
            .await?
            .into_iter()
            .map(|rule| PagingRule {
                id: rule.id.clone(),
                name: rule.name.clone(),
                policy_ids: rule.policy_ids.clone(),
            })
            .collect();
        let on_call_rules: Vec<Rule> = matched
            .iter()
            .map(|r| Rule {
                id: r.id.clone(),
                name: r.name.clone(),
            })
            .collect();
        let paging = self
            .paging
            .resolve_paging(
                kind,
                opening.severity,
                opening.named_policy_ids,
                true,
                &matched,
                false,
            )
            .await?;
        // 5. The grouping rule, for breaks only too: the episode it opens pages its own
        //    policies.
        let grouped = DraftRecord {
            owner_ids: None,
            ..labelled
        };
        let opened_by = OpenedBy {
            kind,
            title: opening.title,
            description: opening.description,
            is_private,
            monitor_name: opening.monitor_name,
            severity_id: &severity_id,
        };
        let (grouping_rule, grouping_rule_meta) = self
            .grouping_rule_full(&grouped, opened_by, opening.severity)
            .await?;
        let event = Event {
            policies: paging.policies,
            owners_not_reached: owners.not_reached,
            is_private,
            owner_ids: owners.owner_ids,
            grouping_rule,
            ..Event::new(kind)
        };
        let severity_name = match kind {
            RecordKind::Incident => &self.context.incident_severities,
            RecordKind::Alert => &self.context.alert_severities,
        }
        .iter()
        .find(|s| s.id.eq_ignore_ascii_case(&severity_id))
        .map(|s| s.name.clone())
        .unwrap_or_default();
        Ok((
            ResolvedCardEvent {
                template_id: String::new(),
                title: opening.title.to_string(),
                severity_id,
                severity_name,
                shows_on_status_pages: kind == RecordKind::Incident,
                label_ids: labels.clone(),
                owners_source,
                owner_rules,
                on_call_rules,
                privacy_rules,
                grouping_rule_meta,
                declares: None,
                event,
            },
            labels,
        ))
    }

    async fn grouping_rule_full(
        &mut self,
        record: &DraftRecord<'_>,
        opened_by: OpenedBy<'_>,
        severity: Uuid,
    ) -> Result<(Option<GroupingRule>, Option<ResolvedCardGroupingMeta>), DomainError> {
        let kind = record.kind;
        let rules = match kind {
            RecordKind::Incident => &self.incident_rules,
            RecordKind::Alert => &self.alert_rules,
        };
        let Some(rule) = first_matching_rule(self.pool, &rules.grouping, record).await? else {
            return Ok((None, None));
        };
        let episode = plan_new_episode(rule, &opened_by);
        let matched: Vec<PagingRule> =
            match_episode(kind, episode, &rules.episode_labels, &rules.episode_on_call)
                .into_iter()
                .map(|rule| PagingRule {
                    id: rule.id.clone(),
                    name: rule.name.clone(),
                    policy_ids: rule.policy_ids.clone(),
                })
                .collect();
        let rule_id = rule.id.clone();
        let rule_name = rule.name.clone();
        let named_policy_ids = rule.policy_ids.clone();
        let episode_rules: Vec<Rule> = matched
            .iter()
            .map(|r| Rule {
                id: r.id.clone(),
                name: r.name.clone(),
            })
            .collect();
        let episode_named_policies: Vec<Rule> = named_policy_ids
            .iter()
            .map(|pid| Rule {
                id: pid.clone(),
                name: self
                    .context
                    .policy_names
                    .get(pid)
                    .cloned()
                    .unwrap_or_default(),
            })
            .collect();
        let paging = self
            .paging
            .resolve_paging(kind, severity, &named_policy_ids, false, &matched, true)
            .await?;
        Ok((
            Some(GroupingRule {
                id: rule_id,
                episode: Some(Episode {
                    policies: paging.policies,
                }),
            }),
            Some(ResolvedCardGroupingMeta {
                name: rule_name,
                episode_policies: episode_named_policies,
                episode_rules,
            }),
        ))
    }

    /// The incident an alert incident rule declares from the alert (#7216), by the engine's
    /// own plan of the alert as its create leaves it - its labels and privacy as its rules set
    /// them (`planDeclaration`, `planIncident`) - then told as any new incident is. It names no
    /// policy of the alert's, and a private one has the alert's owners as its own, said for the
    /// alert already (`copyAlertOwnersToIncident`). None when no rule matches, or the project
    /// has no incident severity to give it (`resolveDeclaration`).
    async fn declaration(
        &mut self,
        monitor: &MonitorOfChain,
        step_id: &str,
        alert: DeclaredFrom<'_>,
    ) -> Result<Option<Declaration>, DomainError> {
        if self.alert_incident_rules.is_empty() {
            return Ok(None);
        }
        let rule_monitor = rule_monitor(monitor);
        let alert_severity_id = alert.severity.to_string();
        let record = DraftRecord {
            kind: RecordKind::Alert,
            title: alert.title,
            description: alert.description,
            severity_id: &alert_severity_id,
            label_ids: alert.label_ids,
            monitor: &rule_monitor,
            owner_ids: None,
        };
        let Some(rule) =
            first_matching_rule(self.pool, &self.alert_incident_rules, &record).await?
        else {
            return Ok(None);
        };
        let Some(severity) = declared_incident_severity(
            rule.incident_severity_id.as_deref(),
            &alert_severity_id,
            &self.context.incident_severities,
            &self.context.alert_severities,
        )
        .and_then(|id| Uuid::parse_str(&id).ok()) else {
            return Ok(None);
        };
        let declaring = Rule {
            id: rule.id.clone(),
            name: rule.name.clone(),
        };
        let copied = if alert.is_private {
            alert.owner_ids.clone()
        } else {
            OwnerIds::default()
        };
        let title = declared_title(alert.title);
        let (incident, _) = self
            .told(
                monitor,
                step_id,
                Opening {
                    kind: RecordKind::Incident,
                    title: &title,
                    description: declared_description(alert.description),
                    severity,
                    label_ids: alert.label_ids,
                    is_private: alert.is_private,
                    named_owners: NamedOwners {
                        user_ids: copied.user_ids,
                        team_ids: copied.team_ids,
                        added_by: None,
                    },
                    with_device_owners: false,
                    named_policy_ids: &[],
                    monitor_name: "",
                },
            )
            .await?;
        Ok(Some(Declaration {
            rule: declaring,
            incident: Box::new(incident),
        }))
    }

    /// An incident or alert a criteria would open (`resolveIncident`, `resolveAlert`) - and
    /// for an alert, the incident an alert incident rule declares from it - none when the
    /// project has no severity of its kind to give it.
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
        let (title, description) = render_text(monitor, template);
        let opening = Opening {
            kind,
            title: &title,
            description: &description,
            severity,
            label_ids: &template.label_ids,
            is_private: template.is_private,
            named_owners: NamedOwners {
                user_ids: template.owner_user_ids.clone(),
                team_ids: template.owner_team_ids.clone(),
                added_by: Some(OwnerAddedBy::Criteria),
            },
            with_device_owners: true,
            named_policy_ids: &template.on_call_policy_ids,
            monitor_name: &monitor.name,
        };
        let (mut event, labels) = self.told(monitor, step_id, opening).await?;
        if kind == RecordKind::Alert {
            let alert = DeclaredFrom {
                title: &title,
                description: &description,
                severity,
                label_ids: &labels,
                is_private: event.is_private,
                owner_ids: &event.owner_ids,
            };
            let declares = self.declaration(monitor, step_id, alert).await?;
            event.declares = declares;
        }
        Ok(Some(event))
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
    async fn monitor_card(
        &mut self,
        monitor: &MonitorOfChain,
    ) -> Result<ResolvedMonitorCard, DomainError> {
        let mut criteria_cards = Vec::new();
        let mut plain_criteria = Vec::new();
        for item in monitor_criteria(monitor.monitor_steps.as_ref()) {
            if item.is_disabled {
                continue;
            }
            let status_id = item.monitor_status_id.clone();
            let status_name = status_id
                .as_ref()
                .and_then(|id| self.context.status_names.get(id))
                .cloned();
            let mut card_events = Vec::new();
            let mut plain_events = Vec::new();
            for (kind, templates) in [
                (RecordKind::Incident, &item.incidents),
                (RecordKind::Alert, &item.alerts),
            ] {
                for template in templates {
                    let severities = match kind {
                        RecordKind::Incident => &self.context.incident_severities,
                        RecordKind::Alert => &self.context.alert_severities,
                    };
                    let Some(severity) = pick_severity(severities, &template.severity_id)
                        .and_then(|s| Uuid::parse_str(&s.id).ok())
                    else {
                        continue;
                    };
                    let (title, description) = render_text(monitor, template);
                    let opening = Opening {
                        kind,
                        title: &title,
                        description: &description,
                        severity,
                        label_ids: &template.label_ids,
                        is_private: template.is_private,
                        named_owners: NamedOwners {
                            user_ids: template.owner_user_ids.clone(),
                            team_ids: template.owner_team_ids.clone(),
                            added_by: Some(OwnerAddedBy::Criteria),
                        },
                        with_device_owners: true,
                        named_policy_ids: &template.on_call_policy_ids,
                        monitor_name: &monitor.name,
                    };
                    let (mut card_ev, labels) = self
                        .told_full(monitor, &item.monitor_step_id, opening)
                        .await?;
                    card_ev.template_id = template.id.clone();
                    card_ev.shows_on_status_pages =
                        kind == RecordKind::Incident && template.shows_on_status_pages;
                    if kind == RecordKind::Alert {
                        let alert = DeclaredFrom {
                            title: &title,
                            description: &description,
                            severity,
                            label_ids: &labels,
                            is_private: card_ev.event.is_private,
                            owner_ids: &card_ev.event.owner_ids,
                        };
                        if let Some((decl, decl_card)) = self
                            .declaration_full(monitor, &item.monitor_step_id, alert)
                            .await?
                        {
                            card_ev.event.declares = Some(decl);
                            card_ev.declares = Some(Box::new(decl_card));
                        }
                    }
                    plain_events.push(card_ev.event.clone());
                    card_events.push(card_ev);
                }
            }
            if status_name.is_none() && card_events.is_empty() {
                continue;
            }
            plain_criteria.push(Criteria {
                status_name: status_name.clone(),
                events: plain_events,
            });
            criteria_cards.push(ResolvedCardCriteria {
                id: item.id,
                name: item.name,
                status_id,
                status_name,
                events: card_events,
            });
        }
        let facts = ProjectFacts {
            project_has_incident_on_call_rules: self.context.project_has_incident_on_call_rules,
            project_has_alert_on_call_rules: self.context.project_has_alert_on_call_rules,
            project_has_on_call_policies: self.context.project_has_on_call_policies,
        };
        let breaks = get_breaks(&plain_criteria, &self.context.channels, &facts, &|_| false);
        let chain = WhoIsToldResult {
            monitor_id: monitor.id.clone(),
            monitor_name: monitor.name.clone(),
            criteria: plain_criteria,
            channels: self.context.channels.clone(),
            breaks,
            facts,
        };
        Ok(ResolvedMonitorCard {
            criteria: criteria_cards,
            chain,
        })
    }

    async fn declaration_full(
        &mut self,
        monitor: &MonitorOfChain,
        step_id: &str,
        alert: DeclaredFrom<'_>,
    ) -> Result<Option<(Declaration, ResolvedCardDeclaration)>, DomainError> {
        if self.alert_incident_rules.is_empty() {
            return Ok(None);
        }
        let rule_monitor = rule_monitor(monitor);
        let alert_severity_id = alert.severity.to_string();
        let record = DraftRecord {
            kind: RecordKind::Alert,
            title: alert.title,
            description: alert.description,
            severity_id: &alert_severity_id,
            label_ids: alert.label_ids,
            monitor: &rule_monitor,
            owner_ids: None,
        };
        let Some(rule) =
            first_matching_rule(self.pool, &self.alert_incident_rules, &record).await?
        else {
            return Ok(None);
        };
        let Some(severity) = declared_incident_severity(
            rule.incident_severity_id.as_deref(),
            &alert_severity_id,
            &self.context.incident_severities,
            &self.context.alert_severities,
        )
        .and_then(|id| Uuid::parse_str(&id).ok()) else {
            return Ok(None);
        };
        let declaring = Rule {
            id: rule.id.clone(),
            name: rule.name.clone(),
        };
        let copied = if alert.is_private {
            alert.owner_ids.clone()
        } else {
            OwnerIds::default()
        };
        let title = declared_title(alert.title);
        let (incident_card, _) = self
            .told_full(
                monitor,
                step_id,
                Opening {
                    kind: RecordKind::Incident,
                    title: &title,
                    description: declared_description(alert.description),
                    severity,
                    label_ids: alert.label_ids,
                    is_private: alert.is_private,
                    named_owners: NamedOwners {
                        user_ids: copied.user_ids,
                        team_ids: copied.team_ids,
                        added_by: None,
                    },
                    with_device_owners: false,
                    named_policy_ids: &[],
                    monitor_name: "",
                },
            )
            .await?;
        let decl = Declaration {
            rule: declaring.clone(),
            incident: Box::new(incident_card.event.clone()),
        };
        let decl_card = ResolvedCardDeclaration {
            rule: declaring,
            wait_in_minutes: 0,
            incident: incident_card,
        };
        Ok(Some((decl, decl_card)))
    }
}

/// Extra grouping-rule card metadata kept alongside [`GroupingRule`].
#[derive(Debug, Clone)]
pub(crate) struct ResolvedCardGroupingMeta {
    pub(crate) name: String,
    pub(crate) episode_policies: Vec<Rule>,
    pub(crate) episode_rules: Vec<Rule>,
}

/// Full alert-incident declaration card metadata.
#[derive(Debug, Clone)]
pub(crate) struct ResolvedCardDeclaration {
    pub(crate) rule: Rule,
    pub(crate) wait_in_minutes: i64,
    pub(crate) incident: ResolvedCardEvent,
}

/// Full card metadata for one resolved incident or alert event.
#[derive(Debug, Clone)]
pub(crate) struct ResolvedCardEvent {
    pub(crate) template_id: String,
    pub(crate) title: String,
    pub(crate) severity_id: String,
    pub(crate) severity_name: String,
    pub(crate) shows_on_status_pages: bool,
    pub(crate) label_ids: Vec<String>,
    pub(crate) owners_source: &'static str,
    pub(crate) owner_rules: Vec<Rule>,
    pub(crate) on_call_rules: Vec<Rule>,
    pub(crate) privacy_rules: Vec<Rule>,
    pub(crate) grouping_rule_meta: Option<ResolvedCardGroupingMeta>,
    pub(crate) declares: Option<Box<ResolvedCardDeclaration>>,
    pub(crate) event: Event,
}

/// Full card metadata for one resolved monitor criteria.
#[derive(Debug, Clone)]
pub(crate) struct ResolvedCardCriteria {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) status_id: Option<String>,
    pub(crate) status_name: Option<String>,
    pub(crate) events: Vec<ResolvedCardEvent>,
}

/// Full resolved monitor card (`WhoIsToldAPI` & OneUptime AI `who_is_told`, `#16606`).
#[derive(Debug, Clone)]
pub(crate) struct ResolvedMonitorCard {
    pub(crate) criteria: Vec<ResolvedCardCriteria>,
    pub(crate) chain: WhoIsToldResult,
}

/// Resolves one monitor's full Who-Is-Told card through the shared [`Resolve`] engine
/// (`WhoIsToldService.getForMonitor` / `getDraftMonitor`, `#16606`).
pub(crate) async fn resolve_monitor_card(
    pool: &PgPool,
    state: &IncidentsDomainState,
    server: &ServerSettings,
    project: Uuid,
    monitor: &MonitorOfChain,
) -> Result<ResolvedMonitorCard, DomainError> {
    let incident_rules = RulesOfKind::read(pool, project, RecordKind::Incident).await?;
    let alert_rules = RulesOfKind::read(pool, project, RecordKind::Alert).await?;
    let alert_incident_rules =
        read_enabled_rules(pool, project, RecordKind::Alert, RuleEngine::AlertIncident).await?;
    let context = read_project_context(pool, state, server, project).await?;
    let now = state.clock.now();
    let mut resolve = Resolve {
        pool,
        context: &context,
        paging: Paging::new(pool, state, server, &context, now),
        incident_rules,
        alert_rules,
        alert_incident_rules,
        owners: OwnersReached::default(),
        resources: ResourcesRead::default(),
    };
    resolve.monitor_card(monitor).await
}

/// Every monitor's chain at once (`ProjectChains`).
#[derive(Debug, Clone, Default)]
pub struct ProjectChains {
    /// Each monitor's chain, in the order they were handed.
    pub chains: Vec<WhoIsToldResult>,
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
    let alert_incident_rules =
        read_enabled_rules(pool, project, RecordKind::Alert, RuleEngine::AlertIncident).await?;
    let context = read_project_context(pool, state, server, project).await?;
    let now = state.clock.now();
    let mut resolve = Resolve {
        pool,
        context: &context,
        paging: Paging::new(pool, state, server, &context, now),
        incident_rules,
        alert_rules,
        alert_incident_rules,
        owners: OwnersReached::default(),
        resources: ResourcesRead::default(),
    };
    for person in readiness.unwrap_or_default() {
        resolve.paging.keep_readiness(person);
    }
    let mut chains = Vec::with_capacity(monitors.len());
    for monitor in monitors {
        chains.push(resolve.monitor(monitor).await?);
    }
    Ok(ProjectChains { chains })
}
