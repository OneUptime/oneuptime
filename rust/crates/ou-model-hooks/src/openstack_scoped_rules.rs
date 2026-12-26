//! WHAT THE RULES ON A PROJECT OR DOMAIN ADD TO WHAT OPENS THERE (Node's
//! `Common/Server/Utils/OpenStack/OpenStackScopedRules.ts` and
//! `Common/Types/OpenStack/OpenStackScopedRule.ts`).
//!
//! "A project maps to a team, so its incidents reach the people who run it." An OpenStack cloud's
//! owner and label rules can name one project, one domain, or one project in one domain
//! (`openStackProjectId`, `openStackDomainId`), by Keystone's ID, because either can be renamed.
//! Such a rule is about what opens there and not about the cloud: it adds nothing to the cloud,
//! and what it adds goes on each alert and incident reaching what it names.
//!
//! Only a monitor's series can say what an alert reaches, and a project's budget what its own
//! alert is about, so this runs where those open one, in two steps around the create: [`read`]
//! the rules that reach the record's projects, and [`add_labels`] - their labels go on the new
//! row, so a rule further along that matches on labels sees them; then [`finish`], once it is
//! created - their owners go on, in two sets, one told and one not, and its feed says which
//! rules did it, and which project brought each rule's owners in.
//!
//! Never in the way of the record: if any of this fails, it opens without them.

use crate::alert_feed::ALERT_FEED;
use crate::feed::{columns, create_feed_item_once, FeedItem, FeedTable, INDIGO_500};
use crate::incident_feed::INCIDENT_FEED;
use crate::js;
use crate::resource_rules::{
    enabled_rules, executed_line, is_open_stack_rule_scoped, is_project_member, label_names,
    labels_of_project, list_ids, matches_rule_conditions, monitor_rule_name, owner_outcome,
    read_resource, ruled_resource, table, OwnerAdd, OwnerNotAdded, OwnersAdded, ResourceRuleAction,
    NOT_IN_PROJECT,
};
use crate::rule_evaluation::RuleEvaluation;
use ou_db_pg::relation_id::read as read_id;
use ou_db_pg::{DbError, InteractionProps, PgRow, PgService};
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_wire::LIMIT_PER_PROJECT;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

/// How many of the projects that brought owners in a feed line names (`OWNERS_PROJECTS_IN_A_FEED_LINE`):
/// enough for a feed line; the incident's description has every one.
const OWNERS_PROJECTS_IN_A_FEED_LINE: usize = 20;

/// A project something reaches, with its domain when the inventory says which that is
/// (`OpenStackReachedProject`); what people call it and what it holds on the part, for telling
/// each owner their own.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReachedProject {
    /// Keystone's ID of the project.
    pub project_id: String,
    /// Its domain's.
    pub domain_id: Option<String>,
    /// Its name.
    pub name: Option<String>,
    /// What it holds on the part: "3 instances, 2 volumes".
    pub holdings: Option<String>,
}

impl ReachedProject {
    /// The project `project_id`, in the domain `domain_id` when that is known.
    pub fn new(project_id: impl Into<String>, domain_id: Option<String>) -> Self {
        Self {
            project_id: project_id.into(),
            domain_id,
            ..Self::default()
        }
    }

    fn to_json(&self) -> Value {
        let mut project = json!({ "projectId": self.project_id });
        if let Some(domain_id) = &self.domain_id {
            project["domainId"] = json!(domain_id);
        }
        if let Some(name) = &self.name {
            project["name"] = json!(name);
        }
        if let Some(holdings) = &self.holdings {
            project["holdings"] = json!(holdings);
        }
        project
    }

    fn from_json(value: &Value) -> Option<Self> {
        let text = |key: &str| value.get(key).and_then(Value::as_str).map(str::to_string);
        Some(Self {
            project_id: text("projectId")?,
            domain_id: text("domainId"),
            name: text("name"),
            holdings: text("holdings"),
        })
    }
}

/// `doesOpenStackRuleReach`: a rule naming a project reaches it, one naming a domain each of its
/// projects, and one naming both that project only while it is in that domain. A rule that names
/// neither reaches nothing here: it owns whole clouds.
pub fn does_rule_reach(
    project_id: Option<&str>,
    domain_id: Option<&str>,
    reached: &[ReachedProject],
) -> bool {
    let project_id = Some(js::trim(project_id.unwrap_or_default())).filter(|id| !id.is_empty());
    let domain_id = Some(js::trim(domain_id.unwrap_or_default())).filter(|id| !id.is_empty());
    if project_id.is_none() && domain_id.is_none() {
        return false;
    }
    reached.iter().any(|project| {
        project_id.is_none_or(|id| project.project_id == id)
            && domain_id.is_none_or(|id| project.domain_id.as_deref() == Some(id))
    })
}

/// Whether `rule` reaches one of `reached`.
fn reaches(rule: &PgRow, reached: &[ReachedProject]) -> bool {
    let text = |column: &str| rule.get(column).and_then(Value::as_str);
    does_rule_reach(
        text("openStackProjectId"),
        text("openStackDomainId"),
        reached,
    )
}

/// The owners of the rules whose Notify Owners is one way (`OpenStackScopedRuleOwners`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScopedRuleOwners {
    /// Whether they are told.
    pub notify: bool,
    /// The people.
    pub user_ids: Vec<String>,
    /// The teams.
    pub team_ids: Vec<String>,
}

/// What the rules on a record's projects add to it (`OpenStackScopedRulesMatch`), as a monitor
/// hands it over with the record's create (`monitorCreateAdditions.openStackRules`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScopedRulesMatch {
    /// The labels, the project's own only.
    pub label_ids: Vec<String>,
    /// The label rules that add them.
    pub label_rule_names: Vec<String>,
    /// The owners: the told first, so an owner two rules disagree about is told.
    pub owners: Vec<ScopedRuleOwners>,
    /// The owner rules that add them.
    pub owner_rule_names: Vec<String>,
    /// Which project brought each rule's owners in, and what it holds on the part: a hypervisor's
    /// failure reaches many projects, and each owner wants to find their own among them.
    pub owners_projects: Vec<(String, ReachedProject)>,
}

/// The ids a list holds that read as ids (`ids`).
fn ids_of(value: Option<&Value>) -> Vec<String> {
    strings_of(value)
        .into_iter()
        .filter(|id| Uuid::try_parse(id).is_ok() && id.len() == 36)
        .collect()
}

/// The texts a list holds (`strings`).
fn strings_of(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_string)
        .collect()
}

impl ScopedRulesMatch {
    /// `hasAnything`: labels to add, or owners.
    pub fn has_anything(&self) -> bool {
        !self.label_ids.is_empty() || !self.owners.is_empty()
    }

    /// As a create hands it over.
    pub fn to_json(&self) -> Value {
        json!({
            "labelIds": self.label_ids,
            "labelRuleNames": self.label_rule_names,
            "owners": self.owners.iter().map(|set| json!({
                "notify": set.notify,
                "userIds": set.user_ids,
                "teamIds": set.team_ids,
            })).collect::<Vec<Value>>(),
            "ownerRuleNames": self.owner_rule_names,
            "ownersProjects": self.owners_projects.iter().map(|(rule_name, project)| json!({
                "ruleName": rule_name,
                "project": project.to_json(),
            })).collect::<Vec<Value>>(),
        })
    }

    /// What a create handed over, read back keeping only what reads as it was written
    /// (`MonitorCreateAdditionsUtil.readOpenStackRules`): `None` when it adds nothing.
    pub fn from_json(value: &Value) -> Option<Self> {
        let value = value.as_object()?;
        let owners = value
            .get("owners")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter(|set| set.is_object())
            .map(|set| ScopedRuleOwners {
                notify: set.get("notify") == Some(&Value::Bool(true)),
                user_ids: ids_of(set.get("userIds")),
                team_ids: ids_of(set.get("teamIds")),
            })
            .collect();
        let owners_projects = value
            .get("ownersProjects")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|one| {
                let rule_name = one.get("ruleName").and_then(Value::as_str)?;
                let project = ReachedProject::from_json(one.get("project")?)?;
                Some((rule_name.to_string(), project))
            })
            .collect();
        let matched = Self {
            label_ids: ids_of(value.get("labelIds")),
            label_rule_names: strings_of(value.get("labelRuleNames")),
            owners,
            owner_rule_names: strings_of(value.get("ownerRuleNames")),
            owners_projects,
        };
        matched.has_anything().then_some(matched)
    }
}

/// The ids of `ids`, each once, in order.
fn unique(ids: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut seen: Vec<String> = Vec::new();
    for id in ids {
        if !seen.contains(&id) {
            seen.push(id);
        }
    }
    seen
}

/// `<OpenStackCloud…>RuleEngineService.getScopedRulesForCloud`: the enabled rules of `action` on
/// one project or domain whose conditions on the cloud the cloud meets.
async fn scoped_rules_for_cloud(
    service: &PgService,
    action: ResourceRuleAction,
    project_id: Uuid,
    cloud_id: Uuid,
) -> Result<Vec<PgRow>, DbError> {
    let kind = ruled_resource("OpenStackCloud")
        .ok_or_else(|| DbError::Database("OpenStack clouds have no rules here.".to_string()))?;
    let rules: Vec<PgRow> = enabled_rules(service, kind, action, project_id)
        .await?
        .into_iter()
        .filter(is_open_stack_rule_scoped)
        .collect();
    if rules.is_empty() {
        return Ok(Vec::new());
    }
    let Some(cloud) = read_resource(service, kind, cloud_id).await? else {
        return Ok(Vec::new());
    };
    let rule_table = kind.rule_table(action);
    let evaluation = RuleEvaluation::of(&rule_table, Some(project_id));
    Ok(rules
        .into_iter()
        .filter(|rule| evaluation.matches(|| matches_rule_conditions(kind, rule, &cloud)))
        .collect())
}

/// `OpenStackScopedRules.read`: the rules that reach the projects a record reaches, and what
/// they add to it. Nothing when it reaches none, or what reaches cannot be read: that is logged,
/// and the record opens without them.
pub async fn read(
    service: &PgService,
    pool: &PgPool,
    project_id: Uuid,
    cloud_id: Option<Uuid>,
    reached: &[ReachedProject],
) -> ScopedRulesMatch {
    let Some(cloud_id) = cloud_id.filter(|_| !reached.is_empty()) else {
        return ScopedRulesMatch::default();
    };
    match try_read(service, pool, project_id, cloud_id, reached).await {
        Ok(matched) => matched,
        Err(error) => {
            tracing::error!(
                %project_id,
                open_stack_cloud_id = %cloud_id,
                "Could not read the rules on an OpenStack project or domain: {error}"
            );
            ScopedRulesMatch::default()
        }
    }
}

async fn try_read(
    service: &PgService,
    pool: &PgPool,
    project_id: Uuid,
    cloud_id: Uuid,
    reached: &[ReachedProject],
) -> Result<ScopedRulesMatch, DbError> {
    let label_rules: Vec<PgRow> =
        scoped_rules_for_cloud(service, ResourceRuleAction::AddLabels, project_id, cloud_id)
            .await?
            .into_iter()
            .filter(|rule| !list_ids(rule, "labelsToAdd").is_empty() && reaches(rule, reached))
            .collect();
    let owner_rules: Vec<PgRow> =
        scoped_rules_for_cloud(service, ResourceRuleAction::AddOwners, project_id, cloud_id)
            .await?
            .into_iter()
            .filter(|rule| {
                list_ids(rule, "ownerUsers").len() + list_ids(rule, "ownerTeams").len() > 0
                    && reaches(rule, reached)
            })
            .collect();
    let owners: Vec<ScopedRuleOwners> = [true, false]
        .into_iter()
        .map(|notify| {
            let rules: Vec<&PgRow> = owner_rules
                .iter()
                .filter(|rule| (rule.get("notifyOwners") != Some(&Value::Bool(false))) == notify)
                .collect();
            ScopedRuleOwners {
                notify,
                user_ids: unique(rules.iter().flat_map(|rule| list_ids(rule, "ownerUsers"))),
                team_ids: unique(rules.iter().flat_map(|rule| list_ids(rule, "ownerTeams"))),
            }
        })
        .filter(|set| !set.user_ids.is_empty() || !set.team_ids.is_empty())
        .collect();
    // Only the project's own labels. A rule's list is checked when it is saved, but one saved
    // before that can still name another project's, and a record with such a label would be
    // refused.
    let wanted = unique(
        label_rules
            .iter()
            .flat_map(|rule| list_ids(rule, "labelsToAdd")),
    );
    let label_ids = labels_of_project(pool, project_id, &wanted)
        .await?
        .iter()
        .map(Uuid::to_string)
        .collect();
    let owners_projects = owner_rules
        .iter()
        .flat_map(|rule| {
            let name = monitor_rule_name(rule);
            reached
                .iter()
                .filter(|project| reaches(rule, std::slice::from_ref(*project)))
                .map(move |project| (name.clone(), project.clone()))
        })
        .collect();
    Ok(ScopedRulesMatch {
        label_ids,
        label_rule_names: label_rules.iter().map(monitor_rule_name).collect(),
        owners,
        owner_rule_names: owner_rules.iter().map(monitor_rule_name).collect(),
        owners_projects,
    })
}

/// `OpenStackScopedRules.addLabels`: the rules' labels, beside what the record's create already
/// puts on it.
pub fn add_labels(data: &mut PgRow, matched: &ScopedRulesMatch) {
    if matched.label_ids.is_empty() {
        return;
    }
    let mut labels: Vec<Value> = data
        .get("labels")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let existing: Vec<String> = labels
        .iter()
        .filter_map(|label| match label {
            Value::Object(label) => label.get("_id").and_then(read_id),
            other => read_id(other),
        })
        .collect();
    for id in &matched.label_ids {
        if !existing.iter().any(|known| known.eq_ignore_ascii_case(id)) {
            labels.push(json!({ "_id": id }));
        }
    }
    data.insert("labels".to_string(), Value::Array(labels));
}

/// The record the rules add to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScopedRecord {
    /// An alert.
    Alert,
    /// An incident.
    Incident,
}

impl ScopedRecord {
    /// What its feed lines call it.
    fn noun(self) -> &'static str {
        match self {
            Self::Alert => "alert",
            Self::Incident => "incident",
        }
    }

    fn record_column(self) -> &'static str {
        match self {
            Self::Alert => "alertId",
            Self::Incident => "incidentId",
        }
    }

    fn owner_table(self, column: &str) -> &'static str {
        match (self, column) {
            (Self::Alert, "userId") => "AlertOwnerUser",
            (Self::Alert, _) => "AlertOwnerTeam",
            (Self::Incident, "userId") => "IncidentOwnerUser",
            (Self::Incident, _) => "IncidentOwnerTeam",
        }
    }

    fn feed(self) -> FeedTable {
        match self {
            Self::Alert => ALERT_FEED,
            Self::Incident => INCIDENT_FEED,
        }
    }
}

/// `finishAlert`, `finishIncident`: the rules' owners added to the record that was created, in
/// two sets, one told and one not (`AlertService.addOwners`), and its feed's lines of which rules
/// added what. Never fails: what goes wrong is logged, and what was added stays. False when some of
/// it is left, and another try may do it.
pub async fn finish(
    service: &PgService,
    pool: &PgPool,
    record: ScopedRecord,
    project_id: Uuid,
    record_id: Uuid,
    matched: &ScopedRulesMatch,
) -> bool {
    if !matched.has_anything() {
        return true;
    }
    let finished = try_finish(service, pool, record, project_id, record_id, matched).await;
    if let Err(error) = &finished {
        tracing::error!(
            %project_id,
            %record_id,
            "Could not add what the rules on an OpenStack project or domain add to an {}: {error}",
            record.noun()
        );
    }
    finished.map_or_else(|error| error.is_refusal(), |()| true)
}

async fn try_finish(
    service: &PgService,
    pool: &PgPool,
    record: ScopedRecord,
    project_id: Uuid,
    record_id: Uuid,
    matched: &ScopedRulesMatch,
) -> Result<(), DbError> {
    // What adding them did, set by set: the owners written, and the ones skipped and why. One
    // the record has already is in neither.
    let mut outcome = OwnersAdded::default();
    for set in &matched.owners {
        let added = add_owners(service, pool, record, project_id, record_id, set).await?;
        add_up(&mut outcome, added);
    }
    log_outcome(record, project_id, record_id, &outcome);
    let labels = labels_line(pool, record, matched).await?;
    let owners = owners_line(service, record, project_id, matched, &outcome).await?;
    for (event_type, said) in [("LabelRuleExecuted", labels), ("OwnerRuleExecuted", owners)] {
        let Some(said) = said else {
            continue;
        };
        create_feed_item_once(
            service,
            record.feed(),
            FeedItem {
                record_id: record_id.to_string(),
                project_id: project_id.to_string(),
                event_type: event_type.to_string(),
                feed_info_in_markdown: said.into_string(),
                display_color: Some(INDIGO_500.to_string()),
                ..FeedItem::default()
            },
        )
        .await;
    }
    Ok(())
}

/// `OwnerRuleAssignment.addUp`: what one set added, beside what the sets before it added; an
/// owner both skipped is listed once.
fn add_up(into: &mut OwnersAdded, from: OwnersAdded) {
    into.user_ids.extend(from.user_ids);
    into.team_ids.extend(from.team_ids);
    for owner in from.not_added {
        let is_listed = into.not_added.iter().any(|listed| {
            listed.column == owner.column && listed.id.eq_ignore_ascii_case(&owner.id)
        });
        if !is_listed {
            into.not_added.push(owner);
        }
    }
}

/// `OwnerRuleFeed.log`: how many owners the rules added, and - a warning, since whoever keeps the
/// rule can act on it - which they skipped and why. Ids only.
fn log_outcome(record: ScopedRecord, project_id: Uuid, record_id: Uuid, outcome: &OwnersAdded) {
    let noun = record.noun();
    if outcome.added() > 0 {
        tracing::debug!(
            %project_id,
            "OpenStackScopedRules: added {} owner(s) to {noun} {record_id}",
            outcome.added()
        );
    }
    if !outcome.not_added.is_empty() {
        let skipped: Vec<String> = outcome
            .not_added
            .iter()
            .map(|owner| {
                let (kind, reason) = if owner.column == "userId" {
                    ("user", "NotProjectMember")
                } else {
                    ("team", "NotProjectRecord")
                };
                format!("{kind} {} ({reason})", owner.id)
            })
            .collect();
        tracing::warn!(
            %project_id,
            "OpenStackScopedRules: did not add these owners to {noun} {record_id}: {}",
            skipped.join(", ")
        );
    }
}

/// `<Record>Service.addOwners` (`OwnerRuleAssignment.addOwners`) of one set: teams first, then
/// people, each the record does not have yet, written as OneUptime and told as the set says; a
/// person who is not a member of the project, and a team that is not one of its teams, skipped.
async fn add_owners(
    service: &PgService,
    pool: &PgPool,
    record: ScopedRecord,
    project_id: Uuid,
    record_id: Uuid,
    set: &ScopedRuleOwners,
) -> Result<OwnersAdded, DbError> {
    let mut added = OwnersAdded::default();
    for (column, ids) in [("teamId", &set.team_ids), ("userId", &set.user_ids)] {
        let new = owners_not_yet_assigned(service, record, record_id, column, ids).await?;
        for owner_id in new {
            let outcome = create_owner(
                service,
                pool,
                record,
                (project_id, record_id),
                (column, &owner_id),
                set.notify,
            )
            .await?;
            match outcome {
                OwnerAdd::Added if column == "userId" => added.user_ids.push(owner_id),
                OwnerAdd::Added => added.team_ids.push(owner_id),
                OwnerAdd::AlreadyOwner => {}
                OwnerAdd::NotProjectMember | OwnerAdd::NotProjectRecord => {
                    added.not_added.push(OwnerNotAdded {
                        column,
                        id: owner_id,
                        refusal: None,
                    });
                }
            }
        }
    }
    Ok(added)
}

/// Of `ids`, each once, the owners of `column` the record has not yet (`getOwnersNotYetAssigned`).
async fn owners_not_yet_assigned(
    service: &PgService,
    record: ScopedRecord,
    record_id: Uuid,
    column: &'static str,
    ids: &[String],
) -> Result<Vec<String>, DbError> {
    let ids = unique(ids.iter().cloned());
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let query = Map::from_iter([
        (
            record.record_column().to_string(),
            json!(record_id.to_string()),
        ),
        (
            column.to_string(),
            json!({ "_type": "Includes", "value": ids }),
        ),
    ]);
    let found = service
        .find_by(
            table(record.owner_table(column))?,
            query,
            Some(&columns(&[column])),
            None,
            0,
            LIMIT_PER_PROJECT,
            &InteractionProps::root(),
            false,
        )
        .await?;
    let there: Vec<String> = found
        .rows
        .iter()
        .filter_map(|row| row.get(column).and_then(read_id))
        .collect();
    Ok(ids
        .into_iter()
        .filter(|id| !there.iter().any(|known| known.eq_ignore_ascii_case(id)))
        .collect())
}

/// `OwnerRuleAssignment.createOwnerWithOutcome`: the owner's row, written as OneUptime through its
/// table, so its own hooks tell the owner and write the record's feed as for any owner.
async fn create_owner(
    service: &PgService,
    pool: &PgPool,
    record: ScopedRecord,
    (project_id, record_id): (Uuid, Uuid),
    (column, owner_id): (&str, &str),
    notify: bool,
) -> Result<OwnerAdd, DbError> {
    if column == "userId" && !is_project_member(pool, project_id, owner_id).await? {
        return Ok(OwnerAdd::NotProjectMember);
    }
    let owner = Map::from_iter([
        (
            record.record_column().to_string(),
            json!(record_id.to_string()),
        ),
        ("projectId".to_string(), json!(project_id.to_string())),
        (column.to_string(), json!(owner_id)),
        ("isOwnerNotified".to_string(), json!(!notify)),
    ]);
    match service
        .create(
            table(record.owner_table(column))?,
            owner,
            &InteractionProps::root(),
            Vec::new(),
        )
        .await
    {
        Ok(_) => Ok(OwnerAdd::Added),
        Err(DbError::ValueTaken { .. } | DbError::NameTaken { .. }) => Ok(OwnerAdd::AlreadyOwner),
        Err(DbError::BadData(message)) if message.contains(NOT_IN_PROJECT) => {
            Ok(OwnerAdd::NotProjectRecord)
        }
        Err(error) => Err(error),
    }
}

/// The feed's line of the labels the rules added: "🏷️ **OpenStack Label Rule executed:** …" and
/// the labels. None when they added none.
async fn labels_line(
    pool: &PgPool,
    record: ScopedRecord,
    matched: &ScopedRulesMatch,
) -> Result<Option<MarkdownText>, DbError> {
    let ids: Vec<Uuid> = matched
        .label_ids
        .iter()
        .filter_map(|id| Uuid::try_parse(id).ok())
        .collect();
    if ids.is_empty() {
        return Ok(None);
    }
    let names = label_names(pool, &ids).await?;
    if names.is_empty() {
        return Ok(None);
    }
    let line = executed_line("🏷️", "OpenStack Label Rule", &matched.label_rule_names);
    let names: Vec<MarkdownArg<'_>> = names.iter().map(|name| MarkdownArg::Text(name)).collect();
    let list = FeedMarkdown::bullet_list(&names, None);
    let plural = if names.len() == 1 { "" } else { "s" };
    let middle = format!(
        "\n\nAdded the following label{plural} to the {}:\n",
        record.noun()
    );
    Ok(Some(FeedMarkdown::template(
        &["", middle.as_str(), ""],
        &[MarkdownArg::Markdown(&line), MarkdownArg::Markdown(&list)],
    )))
}

/// The feed's line of the owners: "🛡️ **OpenStack Owner Rule executed:** …", the owners added and
/// those skipped and why, and which of it is each rule's own. None when the rules added and
/// skipped nobody.
async fn owners_line(
    service: &PgService,
    record: ScopedRecord,
    project_id: Uuid,
    matched: &ScopedRulesMatch,
    outcome: &OwnersAdded,
) -> Result<Option<MarkdownText>, DbError> {
    if outcome.is_empty() {
        return Ok(None);
    }
    let line = executed_line("🛡️", "OpenStack Owner Rule", &matched.owner_rule_names);
    let what = owner_outcome(
        service,
        &project_id.to_string(),
        record.noun(),
        outcome,
        &MarkdownText::default(),
    )
    .await?;
    let mut their_own: Vec<MarkdownText> = matched
        .owners_projects
        .iter()
        .take(OWNERS_PROJECTS_IN_A_FEED_LINE)
        .map(|(rule_name, project)| {
            let name = project
                .name
                .as_deref()
                .filter(|name| !name.is_empty())
                .unwrap_or(&project.project_id);
            match project.holdings.as_deref().filter(|held| !held.is_empty()) {
                Some(holdings) => FeedMarkdown::template(
                    &["", ": ", ", ", ""],
                    &[
                        MarkdownArg::Text(rule_name),
                        MarkdownArg::Text(name),
                        MarkdownArg::Text(holdings),
                    ],
                ),
                None => FeedMarkdown::template(
                    &["", ": ", ""],
                    &[MarkdownArg::Text(rule_name), MarkdownArg::Text(name)],
                ),
            }
        })
        .collect();
    let left = matched
        .owners_projects
        .len()
        .saturating_sub(OWNERS_PROJECTS_IN_A_FEED_LINE);
    if left > 0 {
        let more = left.to_string();
        their_own.push(FeedMarkdown::template(
            &["and ", " more"],
            &[MarkdownArg::Text(&more)],
        ));
    }
    let said = if their_own.is_empty() {
        FeedMarkdown::template(
            &["", "\n\n", ""],
            &[MarkdownArg::Markdown(&line), MarkdownArg::Markdown(&what)],
        )
    } else {
        let their_own: Vec<MarkdownArg<'_>> = their_own.iter().map(MarkdownArg::Markdown).collect();
        let list = FeedMarkdown::bullet_list(&their_own, None);
        FeedMarkdown::template(
            &["", "\n\n", "\n\nWhich of this is each rule's own:\n", ""],
            &[
                MarkdownArg::Markdown(&line),
                MarkdownArg::Markdown(&what),
                MarkdownArg::Markdown(&list),
            ],
        )
    };
    Ok(Some(said))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project(id: &str, domain: Option<&str>) -> ReachedProject {
        ReachedProject::new(id, domain.map(str::to_string))
    }

    #[test]
    fn a_rule_reaches_its_project_its_domain_or_its_project_in_its_domain() {
        let reached = [project("p1", Some("d1")), project("p2", None)];
        assert!(does_rule_reach(Some("p1"), None, &reached));
        assert!(does_rule_reach(Some(" p2 "), None, &reached));
        assert!(does_rule_reach(None, Some("d1"), &reached));
        assert!(does_rule_reach(Some("p1"), Some("d1"), &reached));
        assert!(!does_rule_reach(Some("p2"), Some("d1"), &reached));
        assert!(!does_rule_reach(Some("p3"), None, &reached));
        // A rule naming neither owns whole clouds, and reaches nothing here.
        assert!(!does_rule_reach(None, Some("  "), &reached));
        assert!(!does_rule_reach(Some("p1"), None, &[]));
    }

    #[test]
    fn what_a_create_hands_over_reads_back_as_it_was_written() {
        let id = |n: u8| format!("00000000-0000-4000-8000-0000000000{n:02}");
        let matched = ScopedRulesMatch {
            label_ids: vec![id(1)],
            label_rule_names: vec!["Shop".to_string()],
            owners: vec![ScopedRuleOwners {
                notify: true,
                user_ids: vec![id(2)],
                team_ids: vec![id(3)],
            }],
            owner_rule_names: vec!["Shop owners".to_string()],
            owners_projects: vec![(
                "Shop owners".to_string(),
                ReachedProject {
                    project_id: "p1".to_string(),
                    domain_id: Some("d1".to_string()),
                    name: Some("shop".to_string()),
                    holdings: Some("2 instances".to_string()),
                },
            )],
        };
        assert_eq!(
            ScopedRulesMatch::from_json(&matched.to_json()),
            Some(matched.clone())
        );
        // What does not read as it was written is left out; nothing to add is nothing.
        let mut sent = matched.to_json();
        sent["labelIds"] = json!(["not an id", id(1)]);
        sent["owners"] = json!([{ "notify": "yes", "userIds": [id(2)] }, 7]);
        sent["ownersProjects"] = json!([{ "ruleName": 1, "project": { "projectId": "p" } }]);
        let read = ScopedRulesMatch::from_json(&sent).unwrap_or_default();
        assert_eq!(read.label_ids, vec![id(1)]);
        assert_eq!(
            read.owners,
            vec![ScopedRuleOwners {
                notify: false,
                user_ids: vec![id(2)],
                team_ids: Vec::new(),
            }]
        );
        assert!(read.owners_projects.is_empty());
        assert_eq!(
            ScopedRulesMatch::from_json(&json!({ "labelIds": [], "owners": [] })),
            None
        );
        assert_eq!(ScopedRulesMatch::from_json(&json!("x")), None);
    }

    #[test]
    fn the_rules_labels_go_beside_the_records_own() {
        let mut data = Map::new();
        data.insert("labels".to_string(), json!([{ "_id": "a" }, "B"]));
        let matched = ScopedRulesMatch {
            label_ids: vec!["b".to_string(), "c".to_string()],
            ..ScopedRulesMatch::default()
        };
        add_labels(&mut data, &matched);
        assert_eq!(data["labels"], json!([{ "_id": "a" }, "B", { "_id": "c" }]));
        let mut none = Map::new();
        add_labels(&mut none, &ScopedRulesMatch::default());
        assert!(none.is_empty());

        // Cover ScopedRecord::Alert helpers, add_up dedup, and log_outcome branches.
        assert_eq!(ScopedRecord::Alert.noun(), "alert");
        assert_eq!(ScopedRecord::Alert.record_column(), "alertId");
        assert_eq!(ScopedRecord::Alert.owner_table("userId"), "AlertOwnerUser");
        assert_eq!(ScopedRecord::Alert.owner_table("teamId"), "AlertOwnerTeam");
        assert_eq!(ScopedRecord::Alert.feed().table, ALERT_FEED.table);

        let mut acc = OwnersAdded {
            user_ids: vec!["u1".to_string()],
            team_ids: vec![],
            not_added: vec![OwnerNotAdded {
                column: "userId",
                id: "u-skip".to_string(),
                refusal: None,
            }],
        };
        add_up(
            &mut acc,
            OwnersAdded {
                user_ids: vec![],
                team_ids: vec!["t1".to_string()],
                not_added: vec![
                    OwnerNotAdded {
                        column: "userId",
                        id: "U-SKIP".to_string(),
                        refusal: None,
                    },
                    OwnerNotAdded {
                        column: "teamId",
                        id: "t-skip".to_string(),
                        refusal: None,
                    },
                ],
            },
        );
        assert_eq!(acc.not_added.len(), 2);
        log_outcome(ScopedRecord::Alert, Uuid::new_v4(), Uuid::new_v4(), &acc);
    }
}
