//! The policies a page runs, and whom each reaches (`WhoIsToldService.resolvePaging`,
//! `resolvePolicy`, `resolvePerson`, `readVerifiedChannels`, `readFallbackChannels`): those
//! named for what opens, then each matched on-call rule's, each once and only the project's own;
//! each with who its first level and its later levels reach right now, and how a page of the
//! severity reaches each of them.
//!
//! What is read once per resolve is kept here, so a policy's levels and a person's rules are
//! read once however many monitors and criteria reach them. Whether each policy pages at once,
//! and by what a person's first notifications go out (`pagesAtOnce`, `channelsAtOnce`), are
//! not worked out: only who an owner's Created email leaves out reads them, which a resolve for
//! breaks only does not say.

use super::context::{ProjectContext, ServerSettings};
use super::levels::{
    later_levels_of, read_escalation_rules, read_first_level, EscalationRuleRow, FirstLevel,
    LaterLevel, Level, LevelReader,
};
use super::model::{
    person_reach, EscalationLevel, Person, PersonReachInputs, Policy, RecordKind, Rule,
};
use super::people::{
    allows_unverified_admin_phones, page_rule_type, read_fallback_channels, read_person_preview,
    readiness_methods, FallbackChannels, PageOf, PersonPreview, ReadinessMethods,
};
use crate::readiness::{self, PersonReadiness};
use crate::state::{DomainError, IncidentsDomainState};
use chrono::{DateTime, Utc};
use sqlx::PgPool;
use std::collections::HashMap;
use uuid::Uuid;

/// An on-call rule that matched what opens and runs policies (`PagingRule`): of incidents,
/// alerts, or their episodes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PagingRule {
    /// Its id.
    pub id: String,
    /// Its name.
    pub name: String,
    /// The policies it runs, by id, in its order.
    pub policy_ids: Vec<String>,
}

/// What a page runs (`ResolvedPaging`): the matched rules, and its policies.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ResolvedPaging {
    /// The rules, in the order they were matched.
    pub rules: Vec<Rule>,
    /// The policies, each once.
    pub policies: Vec<Policy>,
}

/// Works out whom a project's pages reach, keeping what it reads for the rest of the resolve.
pub struct Paging<'a> {
    pool: &'a PgPool,
    state: &'a IncidentsDomainState,
    context: &'a ProjectContext,
    now: DateTime<Utc>,
    levels: LevelReader<'a>,
    allow_unverified_admin_phones: Option<bool>,
    server: ServerSettings,
    escalation_rules: HashMap<String, Vec<EscalationRuleRow>>,
    first_levels: HashMap<String, FirstLevel>,
    later_levels: HashMap<String, Vec<LaterLevel>>,
    people: HashMap<String, Person>,
    previews: HashMap<String, PersonPreview>,
    readiness: HashMap<String, ReadinessMethods>,
    fallback_channels: HashMap<String, FallbackChannels>,
}

impl std::fmt::Debug for Paging<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Paging")
            .field("project", &self.context.project_id)
            .field("now", &self.now)
            .finish_non_exhaustive()
    }
}

impl<'a> Paging<'a> {
    /// Works out whom `context`'s pages reach as things stand at `now`.
    pub fn new(
        pool: &'a PgPool,
        state: &'a IncidentsDomainState,
        server: &ServerSettings,
        context: &'a ProjectContext,
        now: DateTime<Utc>,
    ) -> Self {
        Self {
            pool,
            state,
            context,
            now,
            levels: LevelReader::new(pool, state, context.project_id, now),
            allow_unverified_admin_phones: None,
            server: server.clone(),
            escalation_rules: HashMap::new(),
            first_levels: HashMap::new(),
            later_levels: HashMap::new(),
            people: HashMap::new(),
            previews: HashMap::new(),
            readiness: HashMap::new(),
            fallback_channels: HashMap::new(),
        }
    }

    /// Keeps what a person's Readiness says of their methods (`keepReadiness`): the project's
    /// Readiness, read once by its caller, gives every responder's up front.
    pub fn keep_readiness(&mut self, person: &PersonReadiness) {
        self.readiness
            .insert(person.user_id.to_lowercase(), readiness_methods(person));
    }

    /// Whether this server pages numbers administrators added before they are verified, read
    /// once.
    async fn allows_unverified_admin_phones(&mut self) -> bool {
        if let Some(known) = self.allow_unverified_admin_phones {
            return known;
        }
        let read = allows_unverified_admin_phones(self.pool, self.server.is_billing_enabled).await;
        self.allow_unverified_admin_phones = Some(read);
        read
    }

    /// What Readiness says of these people's methods, read for those not known yet
    /// (`readVerifiedChannels`): somebody it says nothing of has none.
    async fn read_readiness(&mut self, user_ids: &[String]) -> Result<(), DomainError> {
        let missing: Vec<String> = user_ids
            .iter()
            .map(|id| id.to_lowercase())
            .filter(|id| !self.readiness.contains_key(id))
            .collect();
        if missing.is_empty() {
            return Ok(());
        }
        let project = self.context.project_id.to_string();
        let store = self.state.oncall_store.as_ref();
        let settings = store.get_project_readiness_settings(&project).await?;
        let facts = store.readiness_facts(&project, &missing).await?;
        for user_id in &missing {
            self.readiness
                .insert(user_id.clone(), ReadinessMethods::default());
        }
        for facts in &facts {
            let person = readiness::assess(facts, &settings, Vec::new(), Vec::new());
            self.keep_readiness(&person);
        }
        Ok(())
    }

    /// A policy's escalation rules, read once.
    async fn escalation_rules(
        &mut self,
        policy: Uuid,
    ) -> Result<Vec<EscalationRuleRow>, DomainError> {
        let key = policy.to_string();
        if let Some(known) = self.escalation_rules.get(&key) {
            return Ok(known.clone());
        }
        let rules = read_escalation_rules(self.pool, self.context.project_id, policy).await?;
        self.escalation_rules.insert(key, rules.clone());
        Ok(rules)
    }

    /// A policy's first level, read once (`firstLevels`).
    async fn first_level(&mut self, policy_id: &str) -> Result<FirstLevel, DomainError> {
        if let Some(known) = self.first_levels.get(policy_id) {
            return Ok(known.clone());
        }
        let level = match Uuid::parse_str(policy_id) {
            Ok(policy) => {
                let rules = self.escalation_rules(policy).await?;
                read_first_level(&mut self.levels, policy, &rules).await?
            }
            Err(_) => FirstLevel::default(),
        };
        self.first_levels
            .insert(policy_id.to_string(), level.clone());
        Ok(level)
    }

    /// A policy's levels after the first, read once (`readLaterLevels`): none, said in the log,
    /// when they cannot be read.
    async fn later_levels(&mut self, policy_id: &str) -> Vec<LaterLevel> {
        if let Some(known) = self.later_levels.get(policy_id) {
            return known.clone();
        }
        let read: Result<Vec<LaterLevel>, DomainError> = async {
            let policy = Uuid::parse_str(policy_id)
                .map_err(|error| DomainError::Internal(error.to_string()))?;
            let rules = self.escalation_rules(policy).await?;
            let mut levels = Vec::new();
            for (rule_id, order) in later_levels_of(&rules) {
                let Ok(rule) = Uuid::parse_str(&rule_id) else {
                    continue;
                };
                levels.push(LaterLevel {
                    order,
                    level: self.levels.read_level(policy, rule).await?,
                });
            }
            Ok(levels)
        }
        .await;
        let levels = read.unwrap_or_else(|error| {
            tracing::debug!(
                "WhoIsTold: could not read later escalation levels for policy {policy_id}: {error}"
            );
            Vec::new()
        });
        self.later_levels
            .insert(policy_id.to_string(), levels.clone());
        levels
    }

    /// How a page of `kind` and severity reaches one person (`resolvePerson`): by their rules
    /// for it - an episode's page by their rules for episodes - or, with none, unless they
    /// opted out or the project does not fall back, by what the fallback picks of their
    /// methods. Each is worked out once.
    pub async fn resolve_person(
        &mut self,
        user_id: &str,
        kind: RecordKind,
        severity: Uuid,
        is_episode: bool,
    ) -> Result<Person, DomainError> {
        let user_key = user_id.to_lowercase();
        let page_kind = format!(
            "{}{}",
            kind.as_str(),
            if is_episode { "Episode" } else { "" }
        );
        let key = format!("{user_key}|{page_kind}|{severity}");
        if let Some(known) = self.people.get(&key) {
            return Ok(known.clone());
        }
        let Ok(user) = Uuid::parse_str(user_id) else {
            return Ok(Person {
                user_id: user_id.to_string(),
                ..Person::default()
            });
        };
        let readiness = self.readiness.get(&user_key).cloned().unwrap_or_default();
        let preview = match self.previews.get(&key) {
            Some(known) => known.clone(),
            None => {
                let allow_unverified = self.allows_unverified_admin_phones().await;
                let preview = read_person_preview(
                    self.pool,
                    PageOf {
                        project: self.context.project_id,
                        user,
                        kind,
                        is_episode,
                        severity,
                    },
                    allow_unverified,
                    self.server.custom_channels_are_active,
                    &readiness.undelivered_method_ids,
                )
                .await?;
                self.previews.insert(key.clone(), preview.clone());
                preview
            }
        };
        let fallback =
            if preview.has_no_rule && !preview.is_opted_out && self.context.is_fallback_enabled {
                let fallback_key = format!("{user_key}|{}", page_rule_type(kind, is_episode));
                match self.fallback_channels.get(&fallback_key) {
                    Some(known) => known.clone(),
                    None => {
                        let allow_unverified = self.allows_unverified_admin_phones().await;
                        let read = read_fallback_channels(
                            self.pool,
                            self.context.project_id,
                            user,
                            allow_unverified,
                            self.server.custom_channels_are_active,
                            &readiness.undelivered_method_ids,
                        )
                        .await?;
                        self.fallback_channels.insert(fallback_key, read.clone());
                        read
                    }
                }
            } else {
                FallbackChannels::default()
            };
        let reach = person_reach(&PersonReachInputs {
            rule_methods: &preview.methods,
            has_no_rule: preview.has_no_rule,
            is_opted_out: preview.is_opted_out,
            fallback_channels: &fallback.channels,
            undelivered_fallback_channels: &fallback.undelivered,
            verified_channels: &readiness.verified_channels,
            is_fallback_enabled: self.context.is_fallback_enabled,
            channels_off: &self.context.channels_off,
        });
        let person = Person {
            user_id: user_id.to_string(),
            name: preview.user_name.clone(),
            channels: reach.channels,
            is_fallback: reach.is_fallback,
            is_reachable: reach.is_reachable,
            problem: reach.problem,
        };
        self.people.insert(key, person.clone());
        Ok(person)
    }

    /// Who one level reaches, person by person.
    async fn people_of(
        &mut self,
        level: &Level,
        kind: RecordKind,
        severity: Uuid,
        is_episode: bool,
    ) -> Result<Vec<Person>, DomainError> {
        self.read_readiness(&level.targets).await?;
        let mut people = Vec::with_capacity(level.targets.len());
        for target in &level.targets {
            people.push(
                self.resolve_person(target, kind, severity, is_episode)
                    .await?,
            );
        }
        Ok(people)
    }

    /// A policy (`resolvePolicy`): its levels, and who each reaches by a page of this severity
    /// - an episode's page by their rules for episodes (#12124).
    pub async fn resolve_policy(
        &mut self,
        policy_id: &str,
        kind: RecordKind,
        severity: Uuid,
        is_named_by_criteria: bool,
        rule_ids: Vec<String>,
        is_episode: bool,
    ) -> Result<Policy, DomainError> {
        let first = self.first_level(policy_id).await?;
        let people = if first.level_count > 0 {
            self.people_of(&first.level, kind, severity, is_episode)
                .await?
        } else {
            Vec::new()
        };
        let mut later_levels = Vec::new();
        if first.level_count > 1 {
            for later in self.later_levels(policy_id).await {
                let people = self
                    .people_of(&later.level, kind, severity, is_episode)
                    .await?;
                later_levels.push(EscalationLevel {
                    order: later.order,
                    people,
                    not_paged: later.level.not_paged.clone(),
                });
            }
        }
        Ok(Policy {
            id: policy_id.to_string(),
            name: self
                .context
                .policy_names
                .get(policy_id)
                .cloned()
                .unwrap_or_default(),
            is_named_by_criteria,
            rule_ids,
            level_count: first.level_count,
            people,
            not_paged: if first.level_count > 0 {
                first.level.not_paged
            } else {
                Vec::new()
            },
            later_levels,
            repeat_policy: self.context.policy_repeat_settings.get(policy_id).copied(),
        })
    }

    /// The policies a page runs, and whom each reaches (`resolvePaging`): those named for it -
    /// by the criteria for what opens, by the grouping rule for the episode it opens - then each
    /// matched rule's, each once, and only the project's own. A policy that is gone, or another
    /// project's, is never paged.
    pub async fn resolve_paging(
        &mut self,
        kind: RecordKind,
        severity: Uuid,
        named_policy_ids: &[String],
        is_named_by_criteria: bool,
        rules: &[PagingRule],
        is_episode: bool,
    ) -> Result<ResolvedPaging, DomainError> {
        let is_projects = |id: &str| !id.is_empty() && self.context.policy_names.contains_key(id);
        let named: Vec<String> = named_policy_ids
            .iter()
            .map(|id| id.trim().to_string())
            .filter(|id| is_projects(id))
            .collect();
        let mut order: Vec<String> = Vec::new();
        for id in &named {
            if !order.contains(id) {
                order.push(id.clone());
            }
        }
        let mut matched: Vec<Rule> = Vec::new();
        let mut rule_ids_by_policy: HashMap<String, Vec<String>> = HashMap::new();
        for rule in rules {
            let rule_id = rule.id.trim().to_string();
            matched.push(Rule {
                id: rule_id.clone(),
                name: rule.name.clone(),
            });
            for policy_id in &rule.policy_ids {
                let policy_id = policy_id.trim().to_string();
                // Only the project's own policies are ever paged (OnCallRulePolicyScope).
                if !is_projects(&policy_id) {
                    continue;
                }
                if !order.contains(&policy_id) {
                    order.push(policy_id.clone());
                }
                rule_ids_by_policy
                    .entry(policy_id)
                    .or_default()
                    .push(rule_id.clone());
            }
        }
        let mut policies = Vec::with_capacity(order.len());
        for policy_id in &order {
            let is_named = named.contains(policy_id);
            policies.push(
                self.resolve_policy(
                    policy_id,
                    kind,
                    severity,
                    is_named && is_named_by_criteria,
                    rule_ids_by_policy.remove(policy_id).unwrap_or_default(),
                    is_episode,
                )
                .await?,
            );
        }
        Ok(ResolvedPaging {
            rules: matched,
            policies,
        })
    }
}
