//! One monitor's card (`WhoIsToldService.resolveMonitor`), and every monitor's chain at once, for
//! breaks only (`resolveProject`): what the project shares is read once, each monitor's criteria
//! are resolved into what they open, and each incident and alert into the policies it pages and
//! whom they reach - with the breaks of the chain (`getWhoIsToldBreaks`).
//!
//! An owner or label rule that inherits from the hosts, Kubernetes clusters, Docker and Podman
//! hosts or services what opens is about reads them as its create attaches them
//! ([`super::resources`]), once per monitor.

use super::context::{read_project_context, ProjectContext, ServerSettings};
use super::criteria::{
    monitor_criteria, pick_severity, render_text, MonitorCriteria, MonitorOfChain, Template,
};
use super::declarations::{declared_description, declared_incident_severity, declared_title};
use super::episodes::{
    add_rule_labels, episode_owner_additions, matching_episode_rules, plan_new_episode,
    read_episode_privacy_rules, read_episode_rules, rules_making_private, EpisodeRule,
    EpisodeRuleEngine, PlannedEpisode,
};
use super::model::{
    get_breaks, Criteria, Declaration, Episode, Event, GroupingRule, OwnerAddedBy, OwnerIds,
    OwnersSource, ProjectFacts, RecordKind, Rule, WhoIsToldResult,
};
use super::owners::{
    device_id_for_monitor, event_owners, owner_rule_additions, EmailedOwners, EventOwners,
    NamedOwners, OwnerIdLists, OwnersReached,
};
use super::paging::{Paging, PagingRule};
use super::plans::{
    are_same_rules, label_plan, privacy_rules_that_apply, with_added_labels, LabelPlan,
};
use super::reader::CardReader;
use super::record_rules::{
    first_matching_rule, matching_on_call_rules, matching_rules, owners_making_rule_match,
    read_enabled_rules, DraftRecord, InheritSource, RecordRule, RuleEngine, RuleMonitor,
};
use super::resources::{labels_of, resource_table, RecordResources, ResourcesRead};
use crate::grouping::NamedAfter;
use crate::readiness::PersonReadiness;
use crate::rules::PrivacyRules;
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
    episode_privacy: Option<PrivacyRules>,
    episode_labels: Vec<EpisodeRule>,
    episode_owners: Vec<EpisodeRule>,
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
        let opens_episodes = !grouping.is_empty();
        let episode_rules = |engine: EpisodeRuleEngine| async move {
            if opens_episodes {
                episode_rules_or_none(read_episode_rules(pool, project, kind, engine).await)
            } else {
                Vec::new()
            }
        };
        Ok(Self {
            on_call: read_enabled_rules(pool, project, kind, RuleEngine::OnCall).await?,
            privacy: read_enabled_rules(pool, project, kind, RuleEngine::Privacy).await?,
            labels: read_enabled_rules(pool, project, kind, RuleEngine::Label).await?,
            owners: read_enabled_rules(pool, project, kind, RuleEngine::Owner).await?,
            grouping,
            episode_on_call: episode_rules(EpisodeRuleEngine::OnCall).await,
            // Not none when they cannot be read: they say who may be told of an episode.
            episode_privacy: if opens_episodes {
                read_episode_privacy_rules(pool, project, kind).await?
            } else {
                None
            },
            episode_labels: episode_rules(EpisodeRuleEngine::Label).await,
            episode_owners: episode_rules(EpisodeRuleEngine::Owner).await,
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
    /// Who a monitor's card is for. A card also says who the owners are and what made a rule
    /// match: nothing asks that of a chain's breaks, which have no reader.
    reader: Option<CardReader>,
    /// Who creates the monitor, for one that is not created yet: they own it once it is.
    new_monitor_creator: Option<&'a str>,
}

/// A record about to open, as its create holds it before its rules run.
struct Opening<'a> {
    kind: RecordKind,
    /// The id of what the criteria opens it by; empty for an incident a rule declares.
    template_id: &'a str,
    /// Whether an incident is shown on the monitor's status pages, unless it is private.
    shows_on_status_pages: bool,
    title: &'a str,
    description: &'a str,
    severity: Uuid,
    /// The labels it opens with.
    label_ids: &'a [String],
    /// Private as it opens: by its criteria, or as the alert it is declared from is.
    is_private: bool,
    /// Who it names as owners, and what named them.
    named_owners: NamedOwners,
    /// Those of them that the card's reader may be told of, when that is not all of them.
    shown_owners: Option<NamedOwners>,
    /// Whether the owners of the network device its monitor's step watches own it too.
    with_device_owners: bool,
    /// The policies it names: its criteria's.
    named_policy_ids: &'a [String],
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
    /// Those of them that the card's reader may be told of, when that is not all of them.
    shown_owner_ids: Option<&'a OwnerIds>,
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

/// The resources that the matched owner rules inherit owners from, each source's together: the
/// monitor, and the hosts, Kubernetes clusters, Docker and Podman hosts and services what opens is
/// about. A source the record has no resource of is left out.
async fn inherited_from(
    resources: &mut ResourcesRead,
    pool: &PgPool,
    project: Uuid,
    matched: &[&RecordRule],
    monitor: &MonitorOfChain,
) -> Vec<(InheritSource, Vec<String>)> {
    let sources = inherit_sources(matched);
    let about = resources_for(resources, pool, project, &sources, monitor).await;
    sources
        .into_iter()
        .map(|source| match source {
            InheritSource::Monitors => (source, vec![monitor.id.clone()]),
            _ => (source, about.ids(source).to_vec()),
        })
        .filter(|(_, ids)| !ids.is_empty())
        .collect()
}

/// What gives a record its owners.
struct OwnedBy<'a> {
    /// Whom it names.
    named: &'a NamedOwners,
    /// The network device its monitor's step watches, when the device's owners own it too.
    device_id: Option<&'a str>,
    /// The owner rules that match it.
    rules: &'a [&'a RecordRule],
    /// What those inherit owners from.
    inherited: Vec<(InheritSource, Vec<String>)>,
    /// Whose the monitor will be, when it is not created yet (`getPendingOwners`).
    creator: Option<&'a str>,
}

impl<'a> OwnedBy<'a> {
    /// Who owns it, each source's resources' owners read together (`InheritedOwnersCache.read`).
    async fn read(
        &self,
        pool: &PgPool,
        project: Uuid,
        owners: &mut OwnersReached,
    ) -> Result<EventOwners, DomainError> {
        let mut inherited = HashMap::new();
        for (source, ids) in &self.inherited {
            let theirs = match (source, self.creator) {
                (InheritSource::Monitors, Some(creator)) => OwnerIdLists {
                    user_ids: vec![creator.to_string()],
                    team_ids: Vec::new(),
                },
                _ => owners.owners_of(pool, *source, ids).await?,
            };
            inherited.insert(*source, theirs);
        }
        let additions = owner_rule_additions(self.rules, &inherited);
        let device = match self.device_id {
            Some(id) => Some((id, owners.device_owners(pool, project, id).await?)),
            None => None,
        };
        event_owners(pool, project, owners, self.named, device, &additions).await
    }

    /// The same without the resources that a card's reader may not read, and with `named`, whom
    /// it names that they may be told of. `None` when they may read all of it.
    async fn shown_to(
        &self,
        reader: &mut CardReader,
        named: Option<&'a NamedOwners>,
    ) -> Result<Option<Self>, DomainError> {
        let mut is_whole = named.is_none();
        let device_id = match self.device_id {
            Some(id) if !id.is_empty() => {
                let device = [id.to_string()];
                let may_read = !reader.readable("NetworkDevice", &device).await?.is_empty();
                is_whole &= may_read;
                may_read.then_some(id)
            }
            none => none,
        };
        let mut inherited = Vec::with_capacity(self.inherited.len());
        for (source, ids) in &self.inherited {
            // Who is shown a monitor's card may read the monitor.
            let readable = match resource_table(*source) {
                Some(table) => reader.readable(table, ids).await?,
                None => ids.clone(),
            };
            is_whole &= readable.len() == ids.len();
            inherited.push((*source, readable));
        }
        Ok((!is_whole).then_some(Self {
            named: named.unwrap_or(self.named),
            device_id,
            inherited,
            ..*self
        }))
    }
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

impl<'a> Resolve<'a> {
    /// What a resolve reads of the project before any monitor's (`readProjectContext`).
    async fn read(
        pool: &'a PgPool,
        state: &'a IncidentsDomainState,
        server: &ServerSettings,
        context: &'a ProjectContext,
    ) -> Result<Self, DomainError> {
        let project = context.project_id;
        Ok(Self {
            pool,
            context,
            paging: Paging::new(pool, state, server, context, state.clock.now()),
            incident_rules: RulesOfKind::read(pool, project, RecordKind::Incident).await?,
            alert_rules: RulesOfKind::read(pool, project, RecordKind::Alert).await?,
            alert_incident_rules: read_enabled_rules(
                pool,
                project,
                RecordKind::Alert,
                RuleEngine::AlertIncident,
            )
            .await?,
            owners: OwnersReached::default(),
            resources: ResourcesRead::default(),
            reader: None,
            new_monitor_creator: None,
        })
    }

    /// What one new incident or alert tells, and who, as its create tells it
    /// (`resolveIncidentRecord`, `resolveAlert`): made private by its privacy rules unless it is
    /// already; owned by whom it names, the network device its monitor watches and its owner
    /// rules add; labelled by its label rules; then the policies it names and those of each
    /// on-call rule that matches it - an alert's matched on who owns it too (`makeEvent`,
    /// `resolvePaging`); and last the episode the grouping rule that matches it opens (#12124),
    /// to which an alert is left when the rule notifies on the episode instead (#18921).
    async fn told(
        &mut self,
        monitor: &MonitorOfChain,
        step_id: &str,
        opening: Opening<'_>,
    ) -> Result<ResolvedCardEvent, DomainError> {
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
        let privacy_rules: Vec<Rule> =
            privacy_rules_that_apply(&rules.privacy, &record, opening.is_private)
                .into_iter()
                .map(Rule::from)
                .collect();
        let is_private = opening.is_private || !privacy_rules.is_empty();
        // 2. Owner rules, and who it is owned by.
        let owner_matched = matching_rules(&rules.owners, &record);
        let device_id = device_id_for_monitor(monitor.monitor_steps.as_ref(), step_id);
        let owned_by = OwnedBy {
            named: &opening.named_owners,
            device_id: opening.with_device_owners.then_some(device_id.as_str()),
            rules: &owner_matched,
            inherited: inherited_from(
                &mut self.resources,
                self.pool,
                project,
                &owner_matched,
                monitor,
            )
            .await,
            creator: self.new_monitor_creator,
        };
        let mut owners = owned_by.read(self.pool, project, &mut self.owners).await?;
        if let Some(reader) = self.reader.as_mut() {
            let shown = owned_by.shown_to(reader, opening.shown_owners.as_ref());
            if let Some(shown) = shown.await? {
                let shown = shown.read(self.pool, project, &mut self.owners).await?;
                owners = owners.shown_as(shown);
            }
        }
        // 3. Label rules: their labels are the record's when its on-call rules match.
        let label_matched = matching_rules(&rules.labels, &record);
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
        let matched = matching_on_call_rules(&rules.on_call, &labelled);
        let (mut label_rules, mut owner_matches) = (Vec::new(), Vec::new());
        if self.reader.is_some() {
            if labels.len() > had.len() {
                let unlabelled = DraftRecord {
                    label_ids: had,
                    ..labelled
                };
                let before = matching_on_call_rules(&rules.on_call, &unlabelled);
                if !are_same_rules(
                    before.iter().map(|rule| &rule.id),
                    matched.iter().map(|rule| &rule.id),
                ) {
                    label_rules = plan.rules_adding_to(had);
                }
            }
            for rule in &matched {
                let owner_ids = owners.shown_among(owners_making_rule_match(
                    rule,
                    asked_owners.unwrap_or_default(),
                ));
                if !owner_ids.is_empty() {
                    owner_matches.push(OwnerMatch {
                        rule_id: rule.id.clone(),
                        owner_ids,
                    });
                }
            }
        }
        let matched: Vec<PagingRule> = matched.into_iter().map(PagingRule::from).collect();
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
        let severity_name = match kind {
            RecordKind::Incident => &self.context.incident_severities,
            RecordKind::Alert => &self.context.alert_severities,
        }
        .iter()
        .find(|severity| severity.id.eq_ignore_ascii_case(&severity_id))
        .map(|severity| severity.name.clone())
        .unwrap_or_default();
        let opened_by = NamedAfter {
            kind: kind.into(),
            title: opening.title,
            description: opening.description,
            is_private,
            monitor_name: &monitor.name,
            severity_name: &severity_name,
        };
        let (grouping_rule, grouping_rule_meta) = self
            .grouping_rule(&grouped, opened_by, opening.severity)
            .await?
            .unzip();
        let mut told = ResolvedCardEvent {
            template_id: opening.template_id.to_string(),
            title: opening.title.to_string(),
            description: opening.description.to_string(),
            severity_id,
            severity_name,
            shows_on_status_pages: opening.shows_on_status_pages,
            label_ids: labels,
            shown_owner_ids: owners.shown_ids,
            emailed: owners.emailed,
            owner_rules: owners.owner_rules,
            on_call_rules: paging.rules,
            owner_matches,
            privacy_rules,
            label_rules,
            grouping_rule_meta,
            declares: None,
            event: Event {
                policies: paging.policies,
                owners_not_reached: owners.not_reached,
                is_private,
                owner_ids: owners.owner_ids,
                grouping_rule,
                ..Event::new(kind)
            },
        };
        if told.event.is_left_to_episode() {
            told.leave_to_episode();
        }
        Ok(told)
    }

    /// The grouping rule that matches the record, and the episode it opens for it, as its create
    /// opens it (`matchAlertGroupingRule`, `resolveEpisode`): made private by the episode privacy
    /// rules, owned by the rule's Episode Owners and whom its episode owner rules add, then labelled
    /// by its episode label rules, it pages the rule's own policies and those of the episode on-call
    /// rules that match it.
    async fn grouping_rule(
        &mut self,
        record: &DraftRecord<'_>,
        opened_by: NamedAfter<'_>,
        severity: Uuid,
    ) -> Result<Option<(GroupingRule, ResolvedCardGroupingMeta)>, DomainError> {
        let kind = record.kind;
        let rules = match kind {
            RecordKind::Incident => &self.incident_rules,
            RecordKind::Alert => &self.alert_rules,
        };
        let Some(rule) = first_matching_rule(&rules.grouping, record) else {
            return Ok(None);
        };
        let unlabelled = plan_new_episode(rule, opened_by, record.severity_id);
        let mut owners = event_owners(
            self.pool,
            self.context.project_id,
            &mut self.owners,
            &NamedOwners {
                user_ids: rule.episode_owner_user_ids.clone(),
                team_ids: rule.episode_owner_team_ids.clone(),
                added_by: Some(OwnerAddedBy::GroupingRule),
                rule: Some(Rule::from(rule)),
            },
            None,
            &episode_owner_additions(kind, &unlabelled, &rules.episode_owners),
        )
        .await?;
        let mut episode = unlabelled.clone();
        let adding = add_rule_labels(kind, &mut episode, &rules.episode_labels);
        let matched = matching_episode_rules(kind, &episode, &rules.episode_on_call);
        let label_rules = if self.reader.is_some() && !adding.is_empty() {
            let before = matching_episode_rules(kind, &unlabelled, &rules.episode_on_call);
            let changes_nothing = are_same_rules(
                before.iter().map(|rule| &rule.id),
                matched.iter().map(|rule| &rule.id),
            );
            if changes_nothing {
                Vec::new()
            } else {
                adding
            }
        } else {
            Vec::new()
        };
        let privacy_rules = rules_making_private(
            self.pool,
            self.context.project_id,
            rules.episode_privacy.as_ref(),
            &unlabelled,
        )
        .await?;
        let matched: Vec<PagingRule> = matched.into_iter().map(PagingRule::from).collect();
        let grouping = Rule::from(rule);
        let shows_on_status_pages = rule.shows_episode_on_status_pages;
        let named_policy_ids = rule.policy_ids.clone();
        let records_to_open = rule.records_to_open_episode;
        let notifies_on_episode_only = rule.notifies_on_episode_only;
        let episode_policies: Vec<Rule> = named_policy_ids
            .iter()
            .map(|id| Rule {
                id: id.clone(),
                name: self
                    .context
                    .policy_names
                    .get(id)
                    .cloned()
                    .unwrap_or_default(),
            })
            .collect();
        let paging = self
            .paging
            .resolve_paging(kind, severity, &named_policy_ids, false, &matched, true)
            .await?;
        Ok(Some((
            GroupingRule {
                id: grouping.id,
                records_to_open,
                notifies_on_episode_only,
                episode: Some(Episode {
                    policies: paging.policies,
                    owners_not_reached: std::mem::take(&mut owners.not_reached),
                    is_private: !privacy_rules.is_empty(),
                    owner_ids: owners.owner_ids.clone(),
                    is_hidden: false,
                }),
            },
            ResolvedCardGroupingMeta {
                name: grouping.name,
                episode_policies,
                episode_rules: paging.rules,
                label_rules,
                privacy_rules,
                episode,
                owners,
                shows_on_status_pages,
            },
        )))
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
    ) -> Result<Option<ResolvedCardDeclaration>, DomainError> {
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
        let Some(rule) = first_matching_rule(&self.alert_incident_rules, &record) else {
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
        let declaring = Rule::from(rule);
        let wait_in_minutes = rule.declare_after_in_minutes;
        let copied = |owners: &OwnerIds| NamedOwners {
            user_ids: owners.user_ids.clone(),
            team_ids: owners.team_ids.clone(),
            ..NamedOwners::default()
        };
        let title = declared_title(alert.title);
        let opening = Opening {
            kind: RecordKind::Incident,
            template_id: "",
            shows_on_status_pages: true,
            title: &title,
            description: declared_description(alert.description),
            severity,
            label_ids: alert.label_ids,
            is_private: alert.is_private,
            named_owners: if alert.is_private {
                copied(alert.owner_ids)
            } else {
                NamedOwners::default()
            },
            shown_owners: if alert.is_private {
                alert.shown_owner_ids.map(copied)
            } else {
                None
            },
            with_device_owners: false,
            named_policy_ids: &[],
        };
        Ok(Some(ResolvedCardDeclaration {
            rule: declaring,
            wait_in_minutes,
            incident: self.told(monitor, step_id, opening).await?,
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
    ) -> Result<Option<ResolvedCardEvent>, DomainError> {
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
            template_id: &template.id,
            shows_on_status_pages: kind == RecordKind::Incident && template.shows_on_status_pages,
            title: &title,
            description: &description,
            severity,
            label_ids: &template.label_ids,
            is_private: template.is_private,
            named_owners: NamedOwners {
                user_ids: template.owner_user_ids.clone(),
                team_ids: template.owner_team_ids.clone(),
                added_by: Some(OwnerAddedBy::Criteria),
                rule: None,
            },
            shown_owners: None,
            with_device_owners: true,
            named_policy_ids: &template.on_call_policy_ids,
        };
        let mut opened = self.told(monitor, step_id, opening).await?;
        if kind == RecordKind::Alert {
            let alert = DeclaredFrom {
                title: &title,
                description: &description,
                severity,
                label_ids: &opened.label_ids,
                is_private: opened.event.is_private,
                owner_ids: &opened.event.owner_ids,
                shown_owner_ids: opened.shown_owner_ids.as_ref(),
            };
            if let Some(declared) = self.declaration(monitor, step_id, alert).await? {
                opened.event.declares = Some(Declaration {
                    rule: declared.rule.clone(),
                    incident: Box::new(declared.incident.event.clone()),
                });
                opened.declares = Some(Box::new(declared));
            }
        }
        Ok(Some(opened))
    }

    /// One criteria (`resolveCriteria`): the status it sets and what it opens; none when it is
    /// switched off, or does neither.
    async fn criteria(
        &mut self,
        monitor: &MonitorOfChain,
        criteria: MonitorCriteria,
    ) -> Result<Option<ResolvedCardCriteria>, DomainError> {
        if criteria.is_disabled {
            return Ok(None);
        }
        let status_name = criteria
            .monitor_status_id
            .as_ref()
            .and_then(|id| self.context.status_names.get(id))
            .cloned();
        let step_id = &criteria.monitor_step_id;
        let mut events = Vec::new();
        for (kind, templates) in [
            (RecordKind::Incident, &criteria.incidents),
            (RecordKind::Alert, &criteria.alerts),
        ] {
            for template in templates {
                events.extend(self.open(kind, monitor, step_id, template).await?);
            }
        }
        if status_name.is_none() && events.is_empty() {
            return Ok(None);
        }
        Ok(Some(ResolvedCardCriteria {
            id: criteria.id,
            name: criteria.name,
            status_id: criteria.monitor_status_id,
            status_name,
            events,
        }))
    }

    /// One monitor's chain, with what its card says of it (`resolveMonitor`).
    async fn monitor(
        &mut self,
        monitor: &MonitorOfChain,
    ) -> Result<ResolvedMonitorCard, DomainError> {
        let mut criteria = Vec::new();
        for item in monitor_criteria(monitor.monitor_steps.as_ref()) {
            criteria.extend(self.criteria(monitor, item).await?);
        }
        let chain_criteria: Vec<Criteria> = criteria
            .iter()
            .map(|item| Criteria {
                status_name: item.status_name.clone(),
                events: item
                    .events
                    .iter()
                    .map(|event| event.event.clone())
                    .collect(),
            })
            .collect();
        let facts = ProjectFacts {
            project_has_incident_on_call_rules: self.context.project_has_incident_on_call_rules,
            project_has_alert_on_call_rules: self.context.project_has_alert_on_call_rules,
            project_has_on_call_policies: self.context.project_has_on_call_policies,
        };
        let breaks = get_breaks(&chain_criteria, &self.context.channels, &facts, &|_| false);
        Ok(ResolvedMonitorCard {
            criteria,
            chain: WhoIsToldResult {
                monitor_id: monitor.id.clone(),
                monitor_name: monitor.name.clone(),
                criteria: chain_criteria,
                channels: self.context.channels.clone(),
                breaks,
                facts,
            },
        })
    }
}

/// What a card says of a grouping rule and the episode it opens, besides the policies the episode
/// pages ([`GroupingRule`]).
#[derive(Debug, Clone)]
pub(crate) struct ResolvedCardGroupingMeta {
    pub(crate) name: String,
    /// The policies the rule names for its episodes.
    pub(crate) episode_policies: Vec<Rule>,
    /// The episode on-call rules that match the episode.
    pub(crate) episode_rules: Vec<Rule>,
    /// The episode label rules whose labels change which of those match.
    pub(crate) label_rules: Vec<Rule>,
    /// The episode privacy rules that make it private.
    pub(crate) privacy_rules: Vec<Rule>,
    /// The episode, with the labels its label rules add.
    pub(crate) episode: PlannedEpisode,
    /// Who owns the episode, and whom its Created email goes to.
    pub(crate) owners: EventOwners,
    /// Whether the rule shows its episodes on status pages.
    pub(crate) shows_on_status_pages: bool,
}

/// The incident an alert incident rule declares from an alert.
#[derive(Debug, Clone)]
pub(crate) struct ResolvedCardDeclaration {
    pub(crate) rule: Rule,
    /// How many minutes the rule waits for the alert to be resolved.
    pub(crate) wait_in_minutes: i64,
    pub(crate) incident: ResolvedCardEvent,
}

/// The owners of an alert that make an on-call rule match (`WhoIsToldOwnerMatch`), by id: people
/// and teams alike.
#[derive(Debug, Clone)]
pub(crate) struct OwnerMatch {
    pub(crate) rule_id: String,
    pub(crate) owner_ids: Vec<String>,
}

/// An incident or alert a criteria would open, and whom it tells (`WhoIsToldEvent`).
#[derive(Debug, Clone)]
pub(crate) struct ResolvedCardEvent {
    pub(crate) template_id: String,
    pub(crate) title: String,
    pub(crate) description: String,
    pub(crate) severity_id: String,
    pub(crate) severity_name: String,
    pub(crate) shows_on_status_pages: bool,
    pub(crate) label_ids: Vec<String>,
    /// Its owners that the reader may be told of, when that is not all of them.
    pub(crate) shown_owner_ids: Option<OwnerIds>,
    /// Whom its Created email goes to.
    pub(crate) emailed: EmailedOwners,
    /// The owner rules that add somebody the email reaches.
    pub(crate) owner_rules: Vec<Rule>,
    /// The on-call rules that match it.
    pub(crate) on_call_rules: Vec<Rule>,
    /// The owners that make one of those match.
    pub(crate) owner_matches: Vec<OwnerMatch>,
    pub(crate) privacy_rules: Vec<Rule>,
    /// The label rules whose labels change which on-call rules match it.
    pub(crate) label_rules: Vec<Rule>,
    pub(crate) grouping_rule_meta: Option<ResolvedCardGroupingMeta>,
    pub(crate) declares: Option<Box<ResolvedCardDeclaration>>,
    pub(crate) event: Event,
}

impl ResolvedCardEvent {
    /// Leaves out whom the alert would page and email itself, with the rules that say so: its
    /// episode notifies instead ([`Event::is_left_to_episode`]). Who will own it, its labels and
    /// whether it is private stay: they say who may read it, and which incident an alert
    /// incident rule declares from it.
    fn leave_to_episode(&mut self) {
        self.emailed = EmailedOwners {
            source: OwnersSource::Named,
            user_ids: Vec::new(),
            team_ids: Vec::new(),
            recipients: Vec::new(),
            hidden_recipients: Vec::new(),
        };
        self.owner_rules.clear();
        self.on_call_rules.clear();
        self.owner_matches.clear();
        self.label_rules.clear();
        self.event.policies.clear();
        self.event.owners_not_reached.clear();
    }
}

/// A criteria of a monitor, and what it does (`WhoIsToldCriteria`).
#[derive(Debug, Clone)]
pub(crate) struct ResolvedCardCriteria {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) status_id: Option<String>,
    pub(crate) status_name: Option<String>,
    pub(crate) events: Vec<ResolvedCardEvent>,
}

/// A monitor's card (`WhoIsToldResult`): what each of its criteria does, and the chain its breaks
/// are worked out of.
#[derive(Debug, Clone)]
pub(crate) struct ResolvedMonitorCard {
    pub(crate) criteria: Vec<ResolvedCardCriteria>,
    pub(crate) chain: WhoIsToldResult,
}

/// Resolves one monitor's card for its reader (`WhoIsToldService.getForMonitor`, `getForDraft`): a
/// saved monitor, or one that `new_monitor_creator` is about to create.
pub(crate) async fn resolve_monitor_card(
    pool: &PgPool,
    state: &IncidentsDomainState,
    server: &ServerSettings,
    project: Uuid,
    monitor: &MonitorOfChain,
    new_monitor_creator: Option<&str>,
    reader: CardReader,
) -> Result<ResolvedMonitorCard, DomainError> {
    let context = read_project_context(pool, state, server, project).await?;
    let mut resolve = Resolve::read(pool, state, server, &context).await?;
    resolve.paging = resolve.paging.telling_when();
    resolve.reader = Some(reader);
    resolve.new_monitor_creator = new_monitor_creator;
    resolve.monitor(monitor).await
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
    let context = read_project_context(pool, state, server, project).await?;
    let mut resolve = Resolve::read(pool, state, server, &context).await?;
    for person in readiness.unwrap_or_default() {
        resolve.paging.keep_readiness(person);
    }
    let mut chains = Vec::with_capacity(monitors.len());
    for monitor in monitors {
        chains.push(resolve.monitor(monitor).await?.chain);
    }
    Ok(ProjectChains { chains })
}
