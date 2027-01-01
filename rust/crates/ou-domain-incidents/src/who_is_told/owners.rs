//! Who an incident or alert a criteria would open is owned by (`WhoIsToldService.getEventOwners`,
//! `getOwnersNotReached`, `readOwnersReached`, `readTeamNames`, `getDeviceOwners`,
//! `getOwnerRecipients`; `OwnerRulePlanBuilder`, `getOwnerRuleAdditions`): the people and teams
//! its criteria names, the owners of the network device its monitor watches, and whom the
//! project's owner rules add - each told by the Created email when it reaches them, and said with
//! why when it does not. By id: names are read for a card alone.

use super::model::{
    OwnerAddedBy, OwnerIds, OwnerKind, OwnerNotReached, OwnerProblem, OwnersSource, Rule,
};
use super::record_rules::{InheritSource, RecordRule};
use crate::state::DomainError;
use sqlx::PgPool;
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// How many rows of a kind are read (`LIMIT_MAX`, `LIMIT_PER_PROJECT`).
const LIMIT: i64 = 10_000;

fn failed(what: &'static str) -> impl FnOnce(sqlx::Error) -> DomainError {
    move |error| DomainError::Internal(format!("Who is told could not read {what}: {error}"))
}

/// Ids as text, each once without regard to case, in their order; empty ones left out
/// (`uniqueIds`).
pub fn unique_ids<'a>(ids: impl IntoIterator<Item = &'a String>) -> Vec<String> {
    let mut unique: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for id in ids {
        let text = id.trim();
        if !text.is_empty() && seen.insert(text.to_lowercase()) {
            unique.push(text.to_string());
        }
    }
    unique
}

/// People and teams, by id.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OwnerIdLists {
    pub user_ids: Vec<String>,
    pub team_ids: Vec<String>,
}

/// One owner rule that adds anyone, with whom it adds (`OwnerRuleAddition`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OwnerRuleAddition {
    pub rule: Rule,
    pub user_ids: Vec<String>,
    pub team_ids: Vec<String>,
}

/// Who the matched owner rules add, and the rules that add anyone (`OwnerRuleAdditions`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OwnerRuleAdditions {
    pub user_ids: Vec<String>,
    pub team_ids: Vec<String>,
    pub rules: Vec<OwnerRuleAddition>,
}

/// What the matched owner rules add (`OwnerRulePlanBuilder.build`, then
/// `getOwnerRuleAdditions`): each rule that adds something - people or teams it names, teams it
/// lists for the creator's team, or what it inherits - with everyone it brings; every person
/// and team of all of them, each once. What opens on a monitor has no creator, so a rule's
/// creator's teams bring nobody.
pub fn owner_rule_additions(
    matched: &[&RecordRule],
    inherited: &HashMap<InheritSource, OwnerIdLists>,
) -> OwnerRuleAdditions {
    let mut all_users: Vec<String> = Vec::new();
    let mut all_teams: Vec<String> = Vec::new();
    let mut rules: Vec<OwnerRuleAddition> = Vec::new();
    let mut sources: HashSet<InheritSource> = HashSet::new();
    for rule in matched {
        let adds_something = !rule.owner_user_ids.is_empty()
            || !rule.owner_team_ids.is_empty()
            || !rule.creator_team_ids.is_empty()
            || !rule.inherits_from.is_empty();
        if !adds_something {
            continue;
        }
        all_users.extend(rule.owner_user_ids.iter().cloned());
        all_teams.extend(rule.owner_team_ids.iter().cloned());
        let mut users: Vec<String> = rule.owner_user_ids.clone();
        let mut teams: Vec<String> = rule.owner_team_ids.clone();
        for source in &rule.inherits_from {
            sources.insert(*source);
            if let Some(owners) = inherited.get(source) {
                users.extend(owners.user_ids.iter().cloned());
                teams.extend(owners.team_ids.iter().cloned());
            }
        }
        let users = exact_once(users);
        let teams = exact_once(teams);
        if !users.is_empty() || !teams.is_empty() {
            rules.push(OwnerRuleAddition {
                rule: Rule {
                    id: rule.id.trim().to_string(),
                    name: rule.name.clone(),
                },
                user_ids: unique_ids(&users),
                team_ids: unique_ids(&teams),
            });
        }
    }
    // Inherited owners, in the switches' order, once for every rule that inherits.
    for source in InheritSource::ALL {
        if !sources.contains(&source) {
            continue;
        }
        if let Some(owners) = inherited.get(&source) {
            all_users.extend(owners.user_ids.iter().cloned());
            all_teams.extend(owners.team_ids.iter().cloned());
        }
    }
    OwnerRuleAdditions {
        user_ids: unique_ids(&exact_once(all_users)),
        team_ids: unique_ids(&exact_once(all_teams)),
        rules,
    }
}

/// Each id once as written, in its order (a JavaScript `Set` of them).
fn exact_once(ids: Vec<String>) -> Vec<String> {
    let mut once: Vec<String> = Vec::new();
    for id in ids {
        if !once.contains(&id) {
            once.push(id);
        }
    }
    once
}

/// The network device a monitor's step watches (`getDeviceIdForMonitor`): the step's own, else
/// the first step's that watches one - as the server's record creation reads it.
pub use ou_workers::monitor_resources::device_id_for_monitor;

/// What a resolve has read of who the Created email reaches, by lower-cased id, read once
/// (`projectMembers`, `teamMemberIds`, `teamNames`, `projectTeams`).
#[derive(Debug, Clone, Default)]
pub struct OwnersReached {
    project_members: HashMap<String, bool>,
    /// The members of each team the email reaches, by id.
    team_members: HashMap<String, Vec<String>>,
    team_names: HashMap<String, String>,
    project_teams: HashMap<String, bool>,
    device_owners: HashMap<String, OwnerIdLists>,
    /// Each resource's owners, by its source and lower-cased id.
    resource_owners: HashMap<(InheritSource, String), OwnerIdLists>,
}

impl OwnersReached {
    fn is_user_reached(&self, id: &str) -> bool {
        self.project_members.get(&id.to_lowercase()) == Some(&true)
    }

    fn is_team_reached(&self, id: &str) -> bool {
        !self.members_of(id).is_empty()
    }

    /// The members of a team the Created email reaches, by id.
    fn members_of(&self, team: &str) -> &[String] {
        self.team_members
            .get(&team.to_lowercase())
            .map(Vec::as_slice)
            .unwrap_or_default()
    }

    /// Everyone the Created email of these owners is addressed to, each once
    /// (`getOwnerRecipients`): the people, then the members of the teams it reaches.
    fn recipients(&self, user_ids: &[String], team_ids: &[String]) -> Vec<OwnerRecipient> {
        let named: HashSet<String> = user_ids.iter().map(|id| id.to_lowercase()).collect();
        let members = team_ids.iter().flat_map(|team| self.members_of(team));
        unique_ids(user_ids.iter().chain(members))
            .into_iter()
            .map(|user_id| OwnerRecipient {
                is_named: named.contains(&user_id.to_lowercase()),
                team_ids: team_ids
                    .iter()
                    .filter(|team| {
                        self.members_of(team)
                            .iter()
                            .any(|member| member.eq_ignore_ascii_case(&user_id))
                    })
                    .cloned()
                    .collect(),
                user_id,
            })
            .collect()
    }

    fn is_project_team(&self, id: &str) -> bool {
        self.project_teams.get(&id.to_lowercase()) == Some(&true)
    }

    /// Whether the Created email reaches each of these owners, read for those not known yet
    /// (`readOwnersReached`): each team's member rows in the project, pending invitations too,
    /// then who of the owners and those members is a member of the project.
    pub async fn read_reached(
        &mut self,
        pool: &PgPool,
        project: Uuid,
        user_ids: &[String],
        team_ids: &[String],
    ) -> Result<(), DomainError> {
        let teams: Vec<String> = unique_ids(team_ids)
            .into_iter()
            .filter(|id| !self.team_members.contains_key(&id.to_lowercase()))
            .collect();
        let mut members_by_team: HashMap<String, Vec<String>> = HashMap::new();
        let team_uuids: Vec<Uuid> = teams
            .iter()
            .filter_map(|id| Uuid::parse_str(id).ok())
            .collect();
        if !team_uuids.is_empty() {
            let rows: Vec<(String, String)> = sqlx::query_as(
                r#"SELECT "teamId"::text, "userId"::text FROM "TeamMember"
                   WHERE "teamId" = ANY($1) AND "projectId" = $2 AND "deletedAt" IS NULL
                     AND "userId" IS NOT NULL
                   ORDER BY "createdAt" ASC, "_id" ASC LIMIT $3"#,
            )
            .bind(&team_uuids)
            .bind(project)
            .bind(LIMIT)
            .fetch_all(pool)
            .await
            .map_err(failed("the members of the owner teams"))?;
            for (team, user) in rows {
                members_by_team
                    .entry(team.to_lowercase())
                    .or_default()
                    .push(user);
            }
        }
        let people: Vec<String> =
            unique_ids(user_ids.iter().chain(members_by_team.values().flatten()))
                .into_iter()
                .filter(|id| !self.project_members.contains_key(&id.to_lowercase()))
                .collect();
        let people_uuids: Vec<Uuid> = people
            .iter()
            .filter_map(|id| Uuid::parse_str(id).ok())
            .collect();
        if !people.is_empty() {
            let members: HashSet<String> = if people_uuids.is_empty() {
                HashSet::new()
            } else {
                sqlx::query_scalar::<_, String>(
                    r#"SELECT DISTINCT "userId"::text FROM "TeamMember"
                       WHERE "projectId" = $1 AND "userId" = ANY($2)
                         AND "hasAcceptedInvitation" = true AND "deletedAt" IS NULL"#,
                )
                .bind(project)
                .bind(&people_uuids)
                .fetch_all(pool)
                .await
                .map_err(failed("who is a member of the project"))?
                .into_iter()
                .map(|id| id.to_lowercase())
                .collect()
            };
            for id in &people {
                self.project_members
                    .insert(id.to_lowercase(), members.contains(&id.to_lowercase()));
            }
        }
        for team in &teams {
            let reached = unique_ids(
                members_by_team
                    .get(&team.to_lowercase())
                    .into_iter()
                    .flatten(),
            )
            .into_iter()
            .filter(|user| self.is_user_reached(user))
            .collect();
            self.team_members.insert(team.to_lowercase(), reached);
        }
        Ok(())
    }

    /// Teams' names and whether each is the project's, read once (`readTeamNames`): a team of
    /// another project is not found.
    pub async fn read_team_names(
        &mut self,
        pool: &PgPool,
        project: Uuid,
        team_ids: &[String],
    ) -> Result<(), DomainError> {
        let missing: Vec<String> = team_ids
            .iter()
            .filter(|id| !self.team_names.contains_key(&id.to_lowercase()))
            .cloned()
            .collect();
        if missing.is_empty() {
            return Ok(());
        }
        let uuids: Vec<Uuid> = missing
            .iter()
            .filter_map(|id| Uuid::parse_str(id).ok())
            .collect();
        let rows: Vec<(String, Option<String>)> = if uuids.is_empty() {
            Vec::new()
        } else {
            sqlx::query_as(
                r#"SELECT "_id"::text, "name" FROM "Team"
                   WHERE "_id" = ANY($1) AND "projectId" = $2 AND "deletedAt" IS NULL LIMIT $3"#,
            )
            .bind(&uuids)
            .bind(project)
            .bind(LIMIT)
            .fetch_all(pool)
            .await
            .map_err(failed("the owner teams"))?
        };
        for id in &missing {
            self.team_names.insert(id.to_lowercase(), String::new());
            self.project_teams.insert(id.to_lowercase(), false);
        }
        for (id, name) in rows {
            self.team_names
                .insert(id.to_lowercase(), name.unwrap_or_default());
            self.project_teams.insert(id.to_lowercase(), true);
        }
        Ok(())
    }

    /// Who owns a network device in the project, read once (`getDeviceOwnersForDevices`).
    pub async fn device_owners(
        &mut self,
        pool: &PgPool,
        project: Uuid,
        device: &str,
    ) -> Result<OwnerIdLists, DomainError> {
        let key = device.trim().to_lowercase();
        if key.is_empty() {
            return Ok(OwnerIdLists::default());
        }
        if let Some(known) = self.device_owners.get(&key) {
            return Ok(known.clone());
        }
        let owners = match Uuid::parse_str(&key) {
            Ok(id) => OwnerIdLists {
                user_ids: owner_rows(
                    pool,
                    "NetworkDeviceOwnerUser",
                    "networkDeviceId",
                    "userId",
                    id,
                    project,
                )
                .await?,
                team_ids: owner_rows(
                    pool,
                    "NetworkDeviceOwnerTeam",
                    "networkDeviceId",
                    "teamId",
                    id,
                    project,
                )
                .await?,
            },
            Err(_) => OwnerIdLists::default(),
        };
        self.device_owners.insert(key, owners.clone());
        Ok(owners)
    }

    /// Who owns one resource a record of the project is about, read once
    /// (`InheritedOwnersCache`): by the rows of its owner tables in that project.
    pub async fn resource_owners(
        &mut self,
        pool: &PgPool,
        project: Uuid,
        source: InheritSource,
        resource: &str,
    ) -> Result<OwnerIdLists, DomainError> {
        let key = (source, resource.trim().to_lowercase());
        if let Some(known) = self.resource_owners.get(&key) {
            return Ok(known.clone());
        }
        let (users, teams, column) = owner_tables(source);
        let owners = match Uuid::parse_str(&key.1) {
            Ok(id) => OwnerIdLists {
                user_ids: owner_rows(pool, users, column, "userId", id, project).await?,
                team_ids: owner_rows(pool, teams, column, "teamId", id, project).await?,
            },
            Err(_) => OwnerIdLists::default(),
        };
        self.resource_owners.insert(key, owners.clone());
        Ok(owners)
    }

    /// Who owns any of a source's resources (`InheritedOwnersCache.read`): their owners
    /// together, in the resources' order, each once.
    pub async fn owners_of(
        &mut self,
        pool: &PgPool,
        project: Uuid,
        source: InheritSource,
        resources: &[String],
    ) -> Result<OwnerIdLists, DomainError> {
        let mut user_ids: Vec<String> = Vec::new();
        let mut team_ids: Vec<String> = Vec::new();
        for resource in resources {
            let owners = self
                .resource_owners(pool, project, source, resource)
                .await?;
            user_ids.extend(owners.user_ids);
            team_ids.extend(owners.team_ids);
        }
        Ok(OwnerIdLists {
            user_ids: exact_once(user_ids),
            team_ids: exact_once(team_ids),
        })
    }

    /// A team of the project's name, as read; empty for a person, and another project's team.
    fn team_name(&self, id: &str) -> String {
        self.team_names
            .get(&id.to_lowercase())
            .cloned()
            .unwrap_or_default()
    }
}

/// A source's owner tables of people and of teams, and the column they name a resource by
/// (`ownerTables`).
fn owner_tables(source: InheritSource) -> (&'static str, &'static str, &'static str) {
    match source {
        InheritSource::Monitors => ("MonitorOwnerUser", "MonitorOwnerTeam", "monitorId"),
        InheritSource::Hosts => ("HostOwnerUser", "HostOwnerTeam", "hostId"),
        InheritSource::KubernetesClusters => (
            "KubernetesClusterOwnerUser",
            "KubernetesClusterOwnerTeam",
            "kubernetesClusterId",
        ),
        InheritSource::DockerHosts => {
            ("DockerHostOwnerUser", "DockerHostOwnerTeam", "dockerHostId")
        }
        InheritSource::PodmanHosts => {
            ("PodmanHostOwnerUser", "PodmanHostOwnerTeam", "podmanHostId")
        }
        InheritSource::Services => ("ServiceOwnerUser", "ServiceOwnerTeam", "serviceId"),
    }
}

/// The owner ids of a resource's owner table, by its rows in the project.
async fn owner_rows(
    pool: &PgPool,
    table: &str,
    column: &str,
    owner_column: &str,
    resource: Uuid,
    project: Uuid,
) -> Result<Vec<String>, DomainError> {
    sqlx::query_scalar::<_, String>(sqlx::AssertSqlSafe(format!(
        r#"SELECT "{owner_column}"::text FROM "{table}"
           WHERE "{column}" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
             AND "{owner_column}" IS NOT NULL
           ORDER BY "createdAt" ASC, "_id" ASC LIMIT $3"#
    )))
    .bind(resource)
    .bind(project)
    .bind(LIMIT)
    .fetch_all(pool)
    .await
    .map_err(failed("who owns a resource"))
}

/// The owners a record is given as it opens, and what named them (`NamedOwners`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NamedOwners {
    pub user_ids: Vec<String>,
    pub team_ids: Vec<String>,
    /// What named them, for those no email reaches. `None` where they are not said: the alert's
    /// owners an incident takes are said on the alert.
    pub added_by: Option<OwnerAddedBy>,
    /// The grouping rule that names them, for an episode's.
    pub rule: Option<Rule>,
}

/// Somebody the Created email of a record is addressed to (`WhoIsToldOwnerRecipient`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OwnerRecipient {
    pub user_id: String,
    /// An owner themselves, rather than only as a member of an owner team.
    pub is_named: bool,
    /// The owner teams the email reaches them through, by id.
    pub team_ids: Vec<String>,
}

/// Whom the Created email of a record goes to (`WhoIsToldOwners`): the owners it reaches, and
/// everyone it is addressed to. Nobody when it reaches none of them: the project's owners are
/// emailed instead.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmailedOwners {
    pub source: OwnersSource,
    pub user_ids: Vec<String>,
    pub team_ids: Vec<String>,
    pub recipients: Vec<OwnerRecipient>,
    /// Who else it goes to, by id: they own the record through a resource that a card's reader
    /// may not read. That others are told is said, and not who they are.
    pub hidden_recipients: Vec<String>,
}

/// Who an incident or alert is owned by (`EventOwners`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventOwners {
    /// Its owners as the record will have them, whether an email reaches them or not.
    pub owner_ids: OwnerIds,
    /// Those of them that a card's reader may be told of, when that is not all of them.
    pub shown_ids: Option<OwnerIds>,
    /// Whom its Created email goes to.
    pub emailed: EmailedOwners,
    /// The owner rules that add somebody the email reaches.
    pub owner_rules: Vec<Rule>,
    /// The owners the Created email never reaches.
    pub not_reached: Vec<OwnerNotReached>,
}

impl EventOwners {
    /// These owners for a reader who may not read every resource that they come from: `shown` is
    /// who owns the record without those resources. The reader is told of nobody else by name;
    /// what a resolve goes by - who owns it, and which rules add somebody - stays.
    pub fn shown_as(self, shown: Self) -> Self {
        let named = &shown.emailed.recipients;
        let everybody = self.emailed.recipients.into_iter();
        let hidden_recipients = everybody
            .map(|owner| owner.user_id)
            .filter(|id| {
                let mut named = named.iter();
                !named.any(|owner| owner.user_id.eq_ignore_ascii_case(id))
            })
            .collect();
        Self {
            owner_ids: self.owner_ids,
            shown_ids: Some(shown.owner_ids),
            emailed: EmailedOwners {
                source: self.emailed.source,
                hidden_recipients,
                ..shown.emailed
            },
            owner_rules: self.owner_rules,
            not_reached: shown.not_reached,
        }
    }

    /// Of these owners of the record, the ones that the reader may be told of.
    pub fn shown_among(&self, mut ids: Vec<String>) -> Vec<String> {
        if let Some(shown) = &self.shown_ids {
            ids.retain(|id| {
                let mut told = shown.user_ids.iter().chain(&shown.team_ids);
                told.any(|shown| shown.eq_ignore_ascii_case(id))
            });
        }
        ids
    }
}

/// Who an incident or alert is owned by (`getEventOwners`): its named owners and its device's -
/// kept when the Created email reaches them - and those its owner rules add that it reaches; the
/// project's teams named, emailed or not; and everyone it never reaches, with why and what named
/// them (`getOwnersNotReached`).
pub async fn event_owners(
    pool: &PgPool,
    project: Uuid,
    reached: &mut OwnersReached,
    named: &NamedOwners,
    device: Option<(&str, OwnerIdLists)>,
    additions: &OwnerRuleAdditions,
) -> Result<EventOwners, DomainError> {
    let device_owners = device
        .as_ref()
        .map(|(_, owners)| owners.clone())
        .unwrap_or_default();
    let named_users = unique_ids(named.user_ids.iter().chain(&device_owners.user_ids));
    let named_teams = unique_ids(named.team_ids.iter().chain(&device_owners.team_ids));
    let users_to_read: Vec<String> = named_users
        .iter()
        .chain(&additions.user_ids)
        .cloned()
        .collect();
    let teams_to_read: Vec<String> = named_teams
        .iter()
        .chain(&additions.team_ids)
        .cloned()
        .collect();
    reached
        .read_reached(pool, project, &users_to_read, &teams_to_read)
        .await?;
    let is_user_reached = |id: &&String| reached.is_user_reached(id);
    let is_team_reached = |id: &&String| reached.is_team_reached(id);
    let is_named_reached = named_users.iter().any(|id| is_user_reached(&id))
        || named_teams.iter().any(|id| is_team_reached(&id));
    let user_ids = unique_ids(
        named_users
            .iter()
            .chain(&additions.user_ids)
            .filter(is_user_reached),
    );
    let team_ids = unique_ids(
        named_teams
            .iter()
            .chain(&additions.team_ids)
            .filter(is_team_reached),
    );
    let owner_rules = additions
        .rules
        .iter()
        .filter(|addition| {
            addition.user_ids.iter().any(|id| is_user_reached(&id))
                || addition.team_ids.iter().any(|id| is_team_reached(&id))
        })
        .map(|addition| addition.rule.clone())
        .collect();
    let emailed = EmailedOwners {
        source: if is_named_reached {
            OwnersSource::Named
        } else if user_ids.is_empty() && team_ids.is_empty() {
            OwnersSource::ProjectOwners
        } else {
            OwnersSource::OwnerRules
        },
        recipients: reached.recipients(&user_ids, &team_ids),
        user_ids: user_ids.clone(),
        team_ids,
        hidden_recipients: Vec::new(),
    };
    let all_teams = unique_ids(named_teams.iter().chain(&additions.team_ids));
    reached.read_team_names(pool, project, &all_teams).await?;
    let not_reached = owners_not_reached(
        reached,
        named,
        device.as_ref().map(|(id, owners)| (*id, owners)),
        additions,
    );
    Ok(EventOwners {
        owner_ids: OwnerIds {
            user_ids,
            team_ids: all_teams
                .into_iter()
                .filter(|id| reached.is_project_team(id))
                .collect(),
        },
        shown_ids: None,
        emailed,
        owner_rules,
        not_reached,
    })
}

/// The owners no Created email reaches (`getOwnersNotReached`), each with why and what named
/// it: the criteria, the network device the monitor watches, or an owner rule; an episode's, the
/// grouping rule that opens it, or an owner rule for episodes. One named in two places is said in
/// each.
fn owners_not_reached(
    reached: &OwnersReached,
    named: &NamedOwners,
    device: Option<(&str, &OwnerIdLists)>,
    additions: &OwnerRuleAdditions,
) -> Vec<OwnerNotReached> {
    let mut not_reached: Vec<OwnerNotReached> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut add = |kind: OwnerKind,
                   id: &str,
                   added_by: OwnerAddedBy,
                   rule: Option<&Rule>,
                   device_id: Option<&str>| {
        let is_user = kind == OwnerKind::User;
        if (is_user && reached.is_user_reached(id)) || (!is_user && reached.is_team_reached(id)) {
            return;
        }
        let key = [
            kind.as_str(),
            &id.to_lowercase(),
            added_by.as_str(),
            rule.map(|rule| rule.id.as_str()).unwrap_or_default(),
        ]
        .join("|");
        if !seen.insert(key) {
            return;
        }
        let is_project_team = !is_user && reached.is_project_team(id);
        not_reached.push(OwnerNotReached {
            kind,
            id: id.to_string(),
            name: if is_project_team {
                reached.team_name(id)
            } else {
                String::new()
            },
            problem: if is_user {
                OwnerProblem::NotInProject
            } else if is_project_team {
                OwnerProblem::TeamHasNobodyInProject
            } else {
                OwnerProblem::TeamOfAnotherProject
            },
            added_by,
            rule: rule.cloned(),
            network_device_id: device_id.filter(|id| !id.is_empty()).map(str::to_string),
        });
    };
    let rule = named.rule.as_ref();
    if let Some(added_by) = named.added_by {
        for id in unique_ids(&named.user_ids) {
            add(OwnerKind::User, &id, added_by, rule, None);
        }
        for id in unique_ids(&named.team_ids) {
            add(OwnerKind::Team, &id, added_by, rule, None);
        }
    }
    if let Some((device_id, owners)) = device {
        for id in unique_ids(&owners.user_ids) {
            add(
                OwnerKind::User,
                &id,
                OwnerAddedBy::NetworkDevice,
                None,
                Some(device_id),
            );
        }
        for id in unique_ids(&owners.team_ids) {
            add(
                OwnerKind::Team,
                &id,
                OwnerAddedBy::NetworkDevice,
                None,
                Some(device_id),
            );
        }
    }
    // Beside the owners that a grouping rule names stand those that owner rules for episodes add.
    let added_by = match named.added_by {
        Some(OwnerAddedBy::GroupingRule) => OwnerAddedBy::EpisodeOwnerRule,
        _ => OwnerAddedBy::OwnerRule,
    };
    for addition in &additions.rules {
        let rule = Some(&addition.rule);
        for id in &addition.user_ids {
            add(OwnerKind::User, id, added_by, rule, None);
        }
        for id in &addition.team_ids {
            add(OwnerKind::Team, id, added_by, rule, None);
        }
    }
    not_reached
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(
        id: &str,
        users: &[&str],
        teams: &[&str],
        creator_teams: &[&str],
        inherits: &[InheritSource],
    ) -> RecordRule {
        let ids = |list: &[&str]| list.iter().map(|id| id.to_string()).collect::<Vec<_>>();
        RecordRule {
            id: id.to_string(),
            name: format!("Rule {id}"),
            owner_user_ids: ids(users),
            owner_team_ids: ids(teams),
            creator_team_ids: ids(creator_teams),
            inherits_from: inherits.to_vec(),
            ..RecordRule::default()
        }
    }

    #[test]
    fn ids_are_each_kept_once_whatever_their_case_and_empty_ones_left_out() {
        let ids = [
            "A".to_string(),
            " a ".to_string(),
            String::new(),
            "b".to_string(),
        ];
        assert_eq!(unique_ids(&ids), vec!["A".to_string(), "b".to_string()]);
    }

    #[test]
    fn owner_rules_add_whom_they_name_and_inherit_and_a_rule_adding_nobody_is_not_listed() {
        let named = rule("named", &["ana", "bob"], &["team-1"], &[], &[]);
        // Lists teams for the creator's team: what a monitor opens has no creator.
        let creator = rule("creator", &[], &[], &["team-2"], &[]);
        let inherits = rule("inherits", &["bob"], &[], &[], &[InheritSource::Monitors]);
        let empty = rule("empty", &[], &[], &[], &[]);
        let inherited = HashMap::from([(
            InheritSource::Monitors,
            OwnerIdLists {
                user_ids: vec!["cid".to_string()],
                team_ids: vec!["team-3".to_string()],
            },
        )]);
        let additions = owner_rule_additions(&[&named, &creator, &inherits, &empty], &inherited);
        assert_eq!(additions.user_ids, vec!["ana", "bob", "cid"]);
        assert_eq!(additions.team_ids, vec!["team-1", "team-3"]);
        assert_eq!(
            additions
                .rules
                .iter()
                .map(|addition| (
                    addition.rule.id.as_str(),
                    addition.user_ids.clone(),
                    addition.team_ids.clone()
                ))
                .collect::<Vec<_>>(),
            vec![
                (
                    "named",
                    vec!["ana".to_string(), "bob".to_string()],
                    vec!["team-1".to_string()]
                ),
                (
                    "inherits",
                    vec!["bob".to_string(), "cid".to_string()],
                    vec!["team-3".to_string()]
                ),
            ]
        );
        // Nobody owns what is inherited from: the rule adds only whom it names.
        let none = owner_rule_additions(&[&inherits], &HashMap::new());
        assert_eq!(none.user_ids, vec!["bob"]);
    }

    #[test]
    fn the_created_email_is_addressed_to_each_person_once_with_the_teams_that_reach_them() {
        let ids = |list: &[&str]| list.iter().map(|id| id.to_string()).collect::<Vec<_>>();
        let mut reached = OwnersReached::default();
        reached
            .team_members
            .insert("ops".to_string(), ids(&["Cat", "ben"]));
        reached
            .team_members
            .insert("web".to_string(), ids(&["cat"]));
        let recipient = |user_id: &str, is_named: bool, teams: &[&str]| OwnerRecipient {
            user_id: user_id.to_string(),
            is_named,
            team_ids: ids(teams),
        };
        assert_eq!(
            reached.recipients(&ids(&["ana", "BEN"]), &ids(&["ops", "Web", "gone"])),
            vec![
                recipient("ana", true, &[]),
                recipient("BEN", true, &["ops"]),
                recipient("Cat", false, &["ops", "Web"]),
            ]
        );
    }

    #[test]
    fn an_owner_no_created_email_reaches_is_said_once_per_place_that_names_them() {
        let mut reached = OwnersReached::default();
        reached.project_members.insert("ana".to_string(), true);
        reached.project_members.insert("eve".to_string(), false);
        reached.team_members.insert("ghost".to_string(), Vec::new());
        reached.team_members.insert("other".to_string(), Vec::new());
        reached
            .team_names
            .insert("ghost".to_string(), "Ghost".to_string());
        reached.project_teams.insert("ghost".to_string(), true);
        reached.project_teams.insert("other".to_string(), false);
        let named = NamedOwners {
            user_ids: vec!["ana".to_string(), "eve".to_string(), "EVE".to_string()],
            team_ids: vec!["ghost".to_string()],
            added_by: Some(OwnerAddedBy::Criteria),
            rule: None,
        };
        let device = OwnerIdLists {
            user_ids: vec!["eve".to_string()],
            team_ids: Vec::new(),
        };
        let additions = OwnerRuleAdditions {
            user_ids: vec!["eve".to_string()],
            team_ids: vec!["other".to_string()],
            rules: vec![OwnerRuleAddition {
                rule: Rule {
                    id: "r1".to_string(),
                    name: "Payments".to_string(),
                },
                user_ids: vec!["eve".to_string()],
                team_ids: vec!["other".to_string()],
            }],
        };
        let said = owners_not_reached(&reached, &named, Some(("device-1", &device)), &additions);
        assert_eq!(
            said.iter()
                .map(|owner| (
                    owner.kind,
                    owner.id.as_str(),
                    owner.problem,
                    owner.added_by,
                    owner.name.as_str()
                ))
                .collect::<Vec<_>>(),
            vec![
                (
                    OwnerKind::User,
                    "eve",
                    OwnerProblem::NotInProject,
                    OwnerAddedBy::Criteria,
                    ""
                ),
                (
                    OwnerKind::Team,
                    "ghost",
                    OwnerProblem::TeamHasNobodyInProject,
                    OwnerAddedBy::Criteria,
                    "Ghost"
                ),
                (
                    OwnerKind::User,
                    "eve",
                    OwnerProblem::NotInProject,
                    OwnerAddedBy::NetworkDevice,
                    ""
                ),
                (
                    OwnerKind::User,
                    "eve",
                    OwnerProblem::NotInProject,
                    OwnerAddedBy::OwnerRule,
                    ""
                ),
                (
                    OwnerKind::Team,
                    "other",
                    OwnerProblem::TeamOfAnotherProject,
                    OwnerAddedBy::OwnerRule,
                    ""
                ),
            ]
        );
        assert_eq!(said[2].network_device_id.as_deref(), Some("device-1"));
        assert_eq!(
            said[3].rule.as_ref().map(|rule| rule.name.as_str()),
            Some("Payments")
        );
        // The alert's owners an incident takes are said on the alert.
        let taken = NamedOwners {
            added_by: None,
            ..named.clone()
        };
        assert_eq!(
            owners_not_reached(&reached, &taken, None, &OwnerRuleAdditions::default()),
            Vec::new()
        );
        // An episode's, with the grouping rule that names them or the episode owner rule that adds
        // them.
        let of_episode = NamedOwners {
            added_by: Some(OwnerAddedBy::GroupingRule),
            rule: Some(Rule {
                id: "g1".to_string(),
                name: "Database alerts".to_string(),
            }),
            ..named
        };
        let said = owners_not_reached(&reached, &of_episode, None, &additions);
        assert_eq!(
            said.iter()
                .map(|owner| {
                    let rule = owner.rule.as_ref().map(|rule| rule.name.as_str());
                    (owner.id.as_str(), owner.added_by, rule)
                })
                .collect::<Vec<_>>(),
            vec![
                ("eve", OwnerAddedBy::GroupingRule, Some("Database alerts")),
                ("ghost", OwnerAddedBy::GroupingRule, Some("Database alerts")),
                ("eve", OwnerAddedBy::EpisodeOwnerRule, Some("Payments")),
                ("other", OwnerAddedBy::EpisodeOwnerRule, Some("Payments")),
            ]
        );
    }
}
