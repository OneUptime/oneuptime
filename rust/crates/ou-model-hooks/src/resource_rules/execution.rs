use super::queued::{end_job, RulesJobHooks};
use super::*;
use crate::rule_evaluation::RuleEvaluation;
use ou_db_pg::hooks::and_failed;

// ============================================================================
// What a run writes
// ============================================================================

/// The resource as its rules read it: what they match, and its labels; `None` when it is gone.
pub(crate) async fn read_resource(
    service: &PgService,
    kind: &RuledResource,
    id: Uuid,
) -> Result<Option<PgRow>, DbError> {
    let mut select = columns(&kind.record_columns());
    if kind.labels.is_some() {
        select.insert("labels".to_string(), json!({ "_id": true }));
    }
    let query = Map::from_iter([("_id".to_string(), json!(id.to_string()))]);
    let found = service
        .find_by(
            table(kind.table)?,
            query,
            Some(&select),
            None,
            0,
            1,
            &InteractionProps::root(),
            false,
        )
        .await?;
    Ok(found.rows.into_iter().next())
}

/// Of `ids`, the labels of the project, in the order they are named
/// (`RuleRecordScope.keepIdsInProject`): a rule saved before its labels were checked may name
/// another project's.
pub(crate) async fn labels_of_project(
    pool: &PgPool,
    project_id: Uuid,
    ids: &[String],
) -> Result<Vec<Uuid>, DbError> {
    let wanted: Vec<Uuid> = ids
        .iter()
        .filter_map(|id| Uuid::try_parse(id).ok())
        .collect();
    if wanted.is_empty() {
        return Ok(Vec::new());
    }
    let kept: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id" FROM "Label"
           WHERE "projectId" = $1 AND "_id" = ANY($2) AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(&wanted)
    .fetch_all(pool)
    .await
    .map_err(|error| database(&error))?;
    let (kept, dropped): (Vec<Uuid>, Vec<Uuid>) =
        wanted.into_iter().partition(|id| kept.contains(id));
    if !dropped.is_empty() {
        tracing::warn!(
            %project_id,
            "Some labels of a label rule are not in this project and were not added: {dropped:?}"
        );
    }
    Ok(kept)
}

/// Adds `labels` to the resource, which `had` other ones, with the one statement of the relation's
/// join table, and has the audit log say who added them, with its labels before and after
/// (`RuleAddedLabels.add`). Answers how many it added.
pub(super) async fn add_labels(
    pool: &PgPool,
    service: &PgService,
    scope: &Scope<'_>,
    id: Uuid,
    had: &[String],
    labels: &[Uuid],
) -> Result<usize, DbError> {
    let resources = table(scope.kind.table)?;
    let relation = find_relation(resources, "labels").ok_or_else(|| {
        DbError::Database(format!("{} has no labels to add to.", scope.kind.table))
    })?;
    let join_table = relation.join_table.ok_or_else(|| {
        DbError::Database(format!(
            "{}'s labels are kept in no table.",
            scope.kind.table
        ))
    })?;
    let (record_column, label_column) = join_table_columns(resources, relation);
    // The names are the schema's own, never the caller's.
    let sql = format!(
        r#"INSERT INTO "{join_table}" ("{record_column}", "{label_column}")
           SELECT $1::uuid, label FROM UNNEST($2::uuid[]) AS label
           ON CONFLICT DO NOTHING"#
    );
    let written = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(id)
        .bind(labels)
        .execute(pool)
        .await
        .map_err(|error| database(&error))?;
    let added = usize::try_from(written.rows_affected()).unwrap_or(0);
    if added > 0 {
        let mut now = had.to_vec();
        now.extend(labels.iter().map(Uuid::to_string));
        let list = |labels: &[String]| Map::from_iter([("labels".to_string(), json!(labels))]);
        let change = RecordChange::new(id, Some(scope.project_id), Some(list(had)), list(&now));
        service
            .record_update_in_audit_log(resources, change, &scope.by)
            .await;
    }
    Ok(added)
}

/// Adds `id` to `ids` unless it is there already.
pub(super) fn push_once(ids: &mut Vec<String>, id: &str) {
    if !ids.iter().any(|known| known == id) {
        ids.push(id.to_string());
    }
}

/// Applies label `rules` to one resource (`applyRules` of a label rule engine): the labels of
/// every rule that matches it, each once, that are the project's and that it has not, in one
/// statement, with one feed item naming the rules - those that add a label, or on a monitor
/// every rule that matched. Every rule is matched against the resource as it was before any of
/// them added a label.
pub(super) async fn apply_label_rules(
    pool: &PgPool,
    service: &PgService,
    scope: &Scope<'_>,
    rules: &[PgRow],
    id: Uuid,
) -> Result<Applied, DbError> {
    let kind = scope.kind;
    if rules.is_empty() {
        return Ok(Applied::NO_MATCH);
    }
    let Some(resource) = read_resource(service, kind, id).await? else {
        return Ok(Applied::NO_MATCH);
    };
    let mut wanted: Vec<String> = Vec::new();
    let mut credited: Vec<String> = Vec::new();
    let mut matched_any = false;
    let rule_table = kind.rule_table(ResourceRuleAction::AddLabels);
    let evaluation = RuleEvaluation::of(&rule_table, Some(scope.project_id));
    for rule in rules {
        if !evaluation.matches(|| matches_rule(kind, rule, &resource)) {
            continue;
        }
        matched_any = true;
        let labels = list_ids(rule, "labelsToAdd");
        if kind.feed == Feed::Monitor {
            credited.push(monitor_rule_name(rule));
        } else if !labels.is_empty() {
            credited.push(rule_name(rule));
        }
        for label in &labels {
            push_once(&mut wanted, label);
        }
    }
    if !matched_any {
        return Ok(Applied::NO_MATCH);
    }
    let has = list_ids(&resource, "labels");
    let new: Vec<String> = wanted
        .into_iter()
        .filter(|label| !holds(&has, label))
        .collect();
    let new = labels_of_project(pool, scope.project_id, &new).await?;
    if new.is_empty() {
        return Ok(Applied::ALREADY_APPLIED);
    }
    let added = add_labels(pool, service, scope, id, &has, &new).await?;
    if added == 0 {
        return Ok(Applied::ALREADY_APPLIED);
    }
    if kind.records_assignments {
        let ids: Vec<String> = new.iter().map(Uuid::to_string).collect();
        record_automatic_assignments(service, kind.table, &id.to_string(), "labelIds", &ids).await;
    }
    write_rule_feed(pool, service, scope, id, &credited, RuleDid::Labelled(&new)).await;
    Ok(Applied::updated(added))
}

/// What became of one owner a rule names (`OwnerAddOutcome`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OwnerAdd {
    Added,
    AlreadyOwner,
    NotProjectMember,
    NotProjectRecord,
}

/// What the project-reference check of an owner row answers for a team or a person that is not
/// the project's (`ProjectScopedReferenceException`).
pub(crate) const NOT_IN_PROJECT: &str = " references records that are not in this project: ";

/// `TeamMemberService.isUserMemberOfProject`: the person accepted a membership of the project.
pub(crate) async fn is_project_member(
    pool: &PgPool,
    project_id: Uuid,
    user_id: &str,
) -> Result<bool, DbError> {
    let Ok(user_id) = Uuid::try_parse(user_id) else {
        return Ok(false);
    };
    sqlx::query_scalar(
        r#"SELECT EXISTS (SELECT 1 FROM "TeamMember"
           WHERE "projectId" = $1 AND "userId" = $2 AND "hasAcceptedInvitation" = TRUE
             AND "deletedAt" IS NULL)"#,
    )
    .bind(project_id)
    .bind(user_id)
    .fetch_one(pool)
    .await
    .map_err(|error| database(&error))
}

/// `OwnerRuleAssignment.createOwnerWithOutcome`: the owner row, written through its table as
/// the rules write - a person who is not a member of the project skipped, a row there already
/// answered as such, and a team that is not the project's too.
pub(super) async fn create_owner(
    pool: &PgPool,
    service: &PgService,
    scope: &Scope<'_>,
    id: Uuid,
    (column, owner_id): (&str, &str),
    notify: bool,
) -> Result<OwnerAdd, DbError> {
    let kind = scope.kind;
    if column == "userId" && !is_project_member(pool, scope.project_id, owner_id).await? {
        return Ok(OwnerAdd::NotProjectMember);
    }
    let owner = Map::from_iter([
        (kind.record_column.to_string(), json!(id.to_string())),
        ("projectId".to_string(), json!(scope.project())),
        (column.to_string(), json!(owner_id)),
        ("isOwnerNotified".to_string(), json!(!notify)),
    ]);
    match service
        .create(
            table(&kind.owner_table(column))?,
            owner,
            &scope.by,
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

/// Of `ids`, the owners of `column` the resource has not yet (`getOwnersNotYetAssigned`).
pub(super) async fn owners_not_yet_assigned(
    service: &PgService,
    scope: &Scope<'_>,
    id: Uuid,
    column: &str,
    ids: &[String],
) -> Result<Vec<String>, DbError> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let kind = scope.kind;
    let query = Map::from_iter([
        (kind.record_column.to_string(), json!(id.to_string())),
        (
            column.to_string(),
            json!({ "_type": "Includes", "value": ids }),
        ),
    ]);
    let found = service
        .find_by(
            table(&kind.owner_table(column))?,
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
        .iter()
        .filter(|owner| !holds(&there, owner))
        .cloned()
        .collect())
}

/// An owner a rule named that was not added, and why (`OwnerNotAdded`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnerNotAdded {
    /// The column of the owner's row: `userId` or `teamId`.
    pub column: &'static str,
    /// The person's or the team's id.
    pub id: String,
    /// Refused by the owner's table, rather than skipped as not the project's: an SLO's owner
    /// rule counts it as one it could not add, and its log says so.
    pub refusal: Option<String>,
}

/// What a run added to one resource, and what it skipped (`OwnersAdded`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OwnersAdded {
    /// The people added.
    pub user_ids: Vec<String>,
    /// The teams added.
    pub team_ids: Vec<String>,
    /// The people and teams skipped.
    pub not_added: Vec<OwnerNotAdded>,
}

impl OwnersAdded {
    /// How many owners were added.
    pub fn added(&self) -> usize {
        self.user_ids.len() + self.team_ids.len()
    }

    /// Whether nobody was added and nobody skipped.
    pub fn is_empty(&self) -> bool {
        self.added() == 0 && self.not_added.is_empty()
    }

    /// `OwnerRuleFeed.getResult`: updated by the owners added; failed when every owner it had
    /// to add was skipped; applied already when the resource had them all.
    pub(super) fn result(&self) -> Applied {
        match (self.added(), self.not_added.is_empty()) {
            (0, true) => Applied::ALREADY_APPLIED,
            (0, false) => Applied::FAILED,
            (added, _) => Applied::updated(added),
        }
    }
}

/// The owners the matching rules of one resource name, each once, apart by whether their rule
/// tells them (`usersByNotify`, `teamsByNotify`).
#[derive(Debug, Default)]
pub(super) struct OwnersNamed {
    /// The people and teams of the rules that tell their owners.
    pub(super) told: (Vec<String>, Vec<String>),
    /// Those of the rules that add them without a word.
    pub(super) untold: (Vec<String>, Vec<String>),
    /// Every person named, each once.
    pub(super) users: Vec<String>,
    /// Every team named, each once.
    pub(super) teams: Vec<String>,
}

/// Takes `id` out of `left`, answering whether it was there (`Set.delete`).
pub(super) fn take(left: &mut Vec<String>, id: &str) -> bool {
    match left.iter().position(|known| known.eq_ignore_ascii_case(id)) {
        Some(at) => {
            left.remove(at);
            true
        }
        None => false,
    }
}

/// `OwnerRuleFeed.getRulesThatAdded`: of the rules that matched, those that name an owner the
/// rules added - each of several rules naming one owner who was added.
pub(super) fn rules_that_added<'a>(rules: &[&'a PgRow], outcome: &OwnersAdded) -> Vec<&'a PgRow> {
    rules
        .iter()
        .copied()
        .filter(|rule| {
            list_ids(rule, "ownerUsers")
                .iter()
                .any(|user| holds(&outcome.user_ids, user))
                || list_ids(rule, "ownerTeams")
                    .iter()
                    .any(|team| holds(&outcome.team_ids, team))
        })
        .collect()
}

/// Applies owner `rules` to one resource (`applyRules` of an owner rule engine): the people and
/// teams of every rule that matches it, each once, that it has not yet - those of a rule that
/// tells its owners first, so an owner two rules disagree about is added once, and told.
pub(super) async fn apply_owner_rules(
    pool: &PgPool,
    service: &PgService,
    scope: &Scope<'_>,
    rules: &[PgRow],
    id: Uuid,
) -> Result<Applied, DbError> {
    let kind = scope.kind;
    if rules.is_empty() {
        return Ok(Applied::NO_MATCH);
    }
    let Some(resource) = read_resource(service, kind, id).await? else {
        return Ok(Applied::NO_MATCH);
    };
    let mut named = OwnersNamed::default();
    // The rules that matched and name an owner.
    let mut matched: Vec<&PgRow> = Vec::new();
    let mut matched_any = false;
    let rule_table = kind.rule_table(ResourceRuleAction::AddOwners);
    let evaluation = RuleEvaluation::of(&rule_table, Some(scope.project_id));
    for rule in rules {
        if !evaluation.matches(|| matches_rule(kind, rule, &resource)) {
            continue;
        }
        matched_any = true;
        let tells = rule.get("notifyOwners") != Some(&Value::Bool(false)) && scope.notify_owners;
        let (users, teams) = if tells {
            &mut named.told
        } else {
            &mut named.untold
        };
        let rule_users = list_ids(rule, "ownerUsers");
        let rule_teams = list_ids(rule, "ownerTeams");
        for user in &rule_users {
            push_once(users, user);
            push_once(&mut named.users, user);
        }
        for team in &rule_teams {
            push_once(teams, team);
            push_once(&mut named.teams, team);
        }
        if !rule_users.is_empty() || !rule_teams.is_empty() {
            matched.push(rule);
        }
    }
    if !matched_any {
        return Ok(Applied::NO_MATCH);
    }
    // The rules that matched name no owners, so there is nothing to add.
    if matched.is_empty() {
        return Ok(Applied::ALREADY_APPLIED);
    }
    let mut users_left =
        owners_not_yet_assigned(service, scope, id, "userId", &named.users).await?;
    let mut teams_left =
        owners_not_yet_assigned(service, scope, id, "teamId", &named.teams).await?;
    let mut outcome = OwnersAdded::default();
    for (notify, (users, teams)) in [(true, &named.told), (false, &named.untold)] {
        let users: Vec<String> = users
            .iter()
            .filter(|user| take(&mut users_left, user))
            .cloned()
            .collect();
        let teams: Vec<String> = teams
            .iter()
            .filter(|team| take(&mut teams_left, team))
            .cloned()
            .collect();
        // `addOwners` adds a resource's teams first; the engines of the others add its people
        // first.
        let order: [(&'static str, &[String]); 2] = if kind.owner_writes == OwnerWrites::AddOwners {
            [("teamId", teams.as_slice()), ("userId", users.as_slice())]
        } else {
            [("userId", users.as_slice()), ("teamId", teams.as_slice())]
        };
        for (column, ids) in order {
            for owner_id in ids {
                let owner = (column, owner_id.as_str());
                let added = create_owner(pool, service, scope, id, owner, notify).await;
                let added = match added {
                    Ok(added) => added,
                    // An SLO's owner rule counts an owner its table refuses as one it could not
                    // add, and goes on.
                    Err(DbError::BadData(why)) if kind.owner_writes == OwnerWrites::Slo => {
                        outcome.not_added.push(OwnerNotAdded {
                            column,
                            id: owner_id.clone(),
                            refusal: Some(why),
                        });
                        continue;
                    }
                    Err(error) => return Err(error),
                };
                match added {
                    OwnerAdd::Added if column == "userId" => {
                        outcome.user_ids.push(owner_id.clone());
                    }
                    OwnerAdd::Added => outcome.team_ids.push(owner_id.clone()),
                    OwnerAdd::AlreadyOwner => {}
                    OwnerAdd::NotProjectMember | OwnerAdd::NotProjectRecord => {
                        outcome.not_added.push(OwnerNotAdded {
                            column,
                            id: owner_id.clone(),
                            refusal: None,
                        });
                    }
                }
            }
        }
    }
    if !outcome.not_added.is_empty() {
        let skipped: Vec<String> = outcome
            .not_added
            .iter()
            .map(|owner| {
                let what = if owner.column == "userId" {
                    "user"
                } else {
                    "team"
                };
                match &owner.refusal {
                    Some(why) => format!("{what} {} ({why})", owner.id),
                    None => format!("{what} {}", owner.id),
                }
            })
            .collect();
        tracing::warn!(
            project_id = %scope.project_id,
            "{}OwnerRuleEngine did not add {} of the owners its rules name to {} {id}: {}",
            kind.table,
            outcome.not_added.len(),
            kind.noun,
            skipped.join(", ")
        );
    }
    if kind.owner_writes == OwnerWrites::AddOwners && outcome.is_empty() {
        return Ok(Applied::ALREADY_APPLIED);
    }
    if outcome.added() == 0 && kind.owner_writes != OwnerWrites::AddOwners {
        return Ok(outcome.result());
    }
    if kind.records_assignments {
        let record = id.to_string();
        for (assigned, ids) in [
            ("ownerUserIds", &outcome.user_ids),
            ("ownerTeamIds", &outcome.team_ids),
        ] {
            record_automatic_assignments(service, kind.table, &record, assigned, ids).await;
        }
    }
    // An SLO's and a monitor's feed credit every rule that matched and names an owner; the
    // others' the rules that brought an owner who was added.
    let credited: Vec<String> = match kind.feed {
        Feed::Nothing => Vec::new(),
        Feed::Monitor => matched.iter().map(|rule| monitor_rule_name(rule)).collect(),
        Feed::Slo => matched.iter().map(|rule| rule_name(rule)).collect(),
        Feed::Owned => rules_that_added(&matched, &outcome)
            .into_iter()
            .map(rule_name)
            .collect(),
    };
    write_rule_feed(
        pool,
        service,
        scope,
        id,
        &credited,
        RuleDid::Owned(&outcome),
    )
    .await;
    Ok(outcome.result())
}

// ============================================================================
// Feed items
// ============================================================================

/// What a rule did to a resource, for its feed.
pub(super) enum RuleDid<'a> {
    /// Added these labels.
    Labelled(&'a [Uuid]),
    /// Added, or skipped, these owners.
    Owned(&'a OwnersAdded),
}

/// `RuleFeedMarkdown.matchedRulesLine`: `**<kind> rules that matched**: `a`, `b`` - in bold
/// rather than as code for an SLO.
pub(super) fn matched_rules_line(
    rule_kind: &str,
    rule_names: &[String],
    in_bold: bool,
) -> MarkdownText {
    let names: Vec<MarkdownText> = rule_names
        .iter()
        .map(|name| {
            if in_bold {
                FeedMarkdown::template(&["**", "**"], &[MarkdownArg::Text(name)])
            } else {
                FeedMarkdown::code(name)
            }
        })
        .collect();
    let names: Vec<MarkdownArg<'_>> = names.iter().map(MarkdownArg::Markdown).collect();
    let opening = format!("**{rule_kind} rules that matched**: ");
    let joined = FeedMarkdown::join(&names, ", ");
    FeedMarkdown::template(&[opening.as_str(), ""], &[MarkdownArg::Markdown(&joined)])
}

/// `RuleFeedMarkdown.executedLine`: `🏷️ **Monitor Label Rule executed:** **Prod**`, or "Rules"
/// and every rule's name.
pub fn executed_line(emoji: &str, rule_kind: &str, rule_names: &[String]) -> MarkdownText {
    let names: Vec<MarkdownText> = rule_names
        .iter()
        .map(|name| FeedMarkdown::template(&["**", "**"], &[MarkdownArg::Text(name)]))
        .collect();
    let names: Vec<MarkdownArg<'_>> = names.iter().map(MarkdownArg::Markdown).collect();
    let joined = FeedMarkdown::join(&names, ", ");
    let plural = if rule_names.len() > 1 { "s" } else { "" };
    let opening = format!("{emoji} **{rule_kind}{plural} executed:** ");
    FeedMarkdown::template(&[opening.as_str(), ""], &[MarkdownArg::Markdown(&joined)])
}

/// "🏷️ 2 label(s) were attached to [Host web-1](…) by label rule." or "👥 Owners were added to
/// [Host web-1](…) by 1 owner rule.", and the rules beside it.
pub(super) fn resource_feed_lines(
    did: &RuleDid<'_>,
    link: &MarkdownText,
    rule_names: &[String],
    in_bold: bool,
) -> (MarkdownText, MarkdownText) {
    let rules = if rule_names.len() == 1 {
        "rule"
    } else {
        "rules"
    };
    match did {
        RuleDid::Labelled(labels) => {
            let opening = format!("🏷️ {} label(s) were attached to ", labels.len());
            let closing = format!(" by label {rules}.");
            let info = FeedMarkdown::template(
                &[opening.as_str(), closing.as_str()],
                &[MarkdownArg::Markdown(link)],
            );
            (info, matched_rules_line("Label", rule_names, in_bold))
        }
        RuleDid::Owned(_) => {
            let closing = format!(" by {} owner {rules}.", rule_names.len());
            let info = FeedMarkdown::template(
                &["👥 Owners were added to ", closing.as_str()],
                &[MarkdownArg::Markdown(link)],
            );
            (info, matched_rules_line("Owner", rule_names, in_bold))
        }
    }
}

/// The names of `labels` that have one, in their order (`LabelService.findBy`).
pub async fn label_names(pool: &PgPool, labels: &[Uuid]) -> Result<Vec<String>, DbError> {
    let rows: Vec<(Uuid, Option<String>)> =
        sqlx::query_as(r#"SELECT "_id", "name" FROM "Label" WHERE "_id" = ANY($1)"#)
            .bind(labels)
            .fetch_all(pool)
            .await
            .map_err(|error| database(&error))?;
    Ok(labels
        .iter()
        .filter_map(|label| rows.iter().find(|(id, _)| id == label))
        .filter_map(|(_, name)| name.clone().filter(|name| !name.is_empty()))
        .collect())
}

/// A person as a rule's feed names them (`FeedPersonNameRule.getName`): someone only invited to
/// the project by the name typed for them; a member by their name, else their address's.
pub(super) async fn person_name(
    service: &PgService,
    project_id: &str,
    user: &PgRow,
) -> Result<String, DbError> {
    let user_id = user.get("_id").and_then(read_id).unwrap_or_default();
    Ok(
        match pending_invitee_name(service, &user_id, project_id).await? {
            Some(typed) => invitee_name(typed.as_deref()),
            None => member_name(text_of(user, "name"), text_of(user, "email")),
        },
    )
}

/// The people `ids`, as the feed reads them, in their order.
pub(super) async fn read_people(
    service: &PgService,
    ids: &[String],
) -> Result<Vec<PgRow>, DbError> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let query = Map::from_iter([(
        "_id".to_string(),
        json!({ "_type": "Includes", "value": ids }),
    )]);
    let found = service
        .find_by(
            table("User")?,
            query,
            Some(&columns(&["_id", "name", "email"])),
            None,
            0,
            LIMIT_PER_PROJECT,
            &InteractionProps::root(),
            false,
        )
        .await?;
    Ok(ids
        .iter()
        .filter_map(|id| {
            found
                .rows
                .iter()
                .find(|user| {
                    user.get("_id")
                        .and_then(read_id)
                        .is_some_and(|known| known.eq_ignore_ascii_case(id))
                })
                .cloned()
        })
        .collect())
}

/// The names of the teams `ids` that are there, in their order.
pub(super) async fn read_team_names(
    service: &PgService,
    ids: &[String],
) -> Result<Vec<String>, DbError> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let query = Map::from_iter([(
        "_id".to_string(),
        json!({ "_type": "Includes", "value": ids }),
    )]);
    let found = service
        .find_by(
            table("Team")?,
            query,
            Some(&columns(&["_id", "name"])),
            None,
            0,
            LIMIT_PER_PROJECT,
            &InteractionProps::root(),
            false,
        )
        .await?;
    Ok(ids
        .iter()
        .filter_map(|id| {
            found.rows.iter().find(|team| {
                team.get("_id")
                    .and_then(read_id)
                    .is_some_and(|known| known.eq_ignore_ascii_case(id))
            })
        })
        .map(|team| {
            text_of(team, "name")
                .filter(|name| !name.is_empty())
                .unwrap_or("Unnamed Team")
                .to_string()
        })
        .collect())
}

/// `OwnerRuleFeed.readOutcome`: "Assigned the following owners to the monitor:" with the owners
/// added and `notes_on_added` right after them, and "Did not assign the following owners to the
/// monitor:" with each owner skipped and why - a part with no owner in it left out.
pub async fn owner_outcome(
    service: &PgService,
    project_id: &str,
    record_noun: &str,
    outcome: &OwnersAdded,
    notes_on_added: &MarkdownText,
) -> Result<MarkdownText, DbError> {
    let skipped_users: Vec<String> = outcome
        .not_added
        .iter()
        .filter(|owner| owner.column == "userId")
        .map(|owner| owner.id.clone())
        .collect();
    let added_users = read_people(service, &outcome.user_ids).await?;
    let skipped_people = read_people(service, &skipped_users).await?;
    let team_names = read_team_names(service, &outcome.team_ids).await?;

    let mut parts: Vec<MarkdownText> = Vec::new();
    if outcome.added() > 0 {
        let mut owners: Vec<MarkdownText> = Vec::new();
        for user in &added_users {
            let name = person_name(service, project_id, user).await?;
            let name = if name.is_empty() {
                "Unknown User".to_string()
            } else {
                name
            };
            owners.push(FeedMarkdown::template(
                &["👤 ", ""],
                &[MarkdownArg::Text(&name)],
            ));
        }
        for team in &team_names {
            owners.push(FeedMarkdown::template(
                &["👥 ", ""],
                &[MarkdownArg::Text(team)],
            ));
        }
        let named = owners.len();
        let owners: Vec<MarkdownArg<'_>> = owners.iter().map(MarkdownArg::Markdown).collect();
        let list = FeedMarkdown::bullet_list(&owners, Some("(no named owners)"));
        let plural = if named == 1 { "" } else { "s" };
        let opening = format!("Assigned the following owner{plural} to the {record_noun}:\n");
        parts.push(FeedMarkdown::template(
            &[opening.as_str(), "", ""],
            &[
                MarkdownArg::Markdown(&list),
                MarkdownArg::Markdown(notes_on_added),
            ],
        ));
    }
    if !outcome.not_added.is_empty() {
        let mut owners: Vec<MarkdownText> = Vec::new();
        // People first, then teams, as the owners added are listed.
        for owner in outcome
            .not_added
            .iter()
            .filter(|owner| owner.column == "userId")
        {
            let user = skipped_people.iter().find(|user| {
                user.get("_id")
                    .and_then(read_id)
                    .is_some_and(|known| known.eq_ignore_ascii_case(&owner.id))
            });
            let invited = pending_invitee_name(service, &owner.id, project_id).await?;
            owners.push(match invited {
                Some(typed) => {
                    let typed = display_name(typed.as_deref());
                    if typed.is_empty() {
                        FeedMarkdown::template(
                            &["👤 Someone who has not accepted the invitation to this project yet"],
                            &[],
                        )
                    } else {
                        FeedMarkdown::template(
                            &[
                                "👤 ",
                                ", who has not accepted the invitation to this project yet",
                            ],
                            &[MarkdownArg::Text(&typed)],
                        )
                    }
                }
                None => {
                    let name = user
                        .map(|user| member_name(text_of(user, "name"), text_of(user, "email")))
                        .filter(|name| !name.is_empty())
                        .unwrap_or_else(|| "Unknown User".to_string());
                    FeedMarkdown::template(
                        &["👤 ", ", who is not a member of this project"],
                        &[MarkdownArg::Text(&name)],
                    )
                }
            });
        }
        for owner in outcome
            .not_added
            .iter()
            .filter(|owner| owner.column == "teamId")
        {
            let code = FeedMarkdown::code(&owner.id);
            owners.push(FeedMarkdown::template(
                &["👥 A team that is not one of this project's teams (", ")"],
                &[MarkdownArg::Markdown(&code)],
            ));
        }
        let owners: Vec<MarkdownArg<'_>> = owners.iter().map(MarkdownArg::Markdown).collect();
        let list = FeedMarkdown::bullet_list(&owners, None);
        let plural = if outcome.not_added.len() == 1 {
            ""
        } else {
            "s"
        };
        let opening = format!("Did not assign the following owner{plural} to the {record_noun}:\n");
        parts.push(FeedMarkdown::template(
            &[opening.as_str(), ""],
            &[MarkdownArg::Markdown(&list)],
        ));
    }
    let parts: Vec<MarkdownArg<'_>> = parts.iter().map(MarkdownArg::Markdown).collect();
    Ok(FeedMarkdown::join(&parts, "\n\n"))
}

/// A monitor's feed item: the rules that ran, and what they added (`createRuleExecutedFeedItem`).
pub(super) async fn monitor_feed_item(
    pool: &PgPool,
    service: &PgService,
    scope: &Scope<'_>,
    names: &[String],
    did: &RuleDid<'_>,
) -> Result<(String, MarkdownText), DbError> {
    Ok(match did {
        RuleDid::Labelled(labels) => {
            let label_names = label_names(pool, labels).await?;
            let names_list: Vec<MarkdownArg<'_>> = label_names
                .iter()
                .map(|name| MarkdownArg::Text(name.as_str()))
                .collect();
            let list = FeedMarkdown::bullet_list(&names_list, Some("(no named labels)"));
            let line = executed_line("🏷️", "Monitor Label Rule", names);
            let plural = if label_names.len() == 1 { "" } else { "s" };
            let middle = format!("\n\nAdded the following label{plural} to the monitor:\n");
            (
                "LabelRuleExecuted".to_string(),
                FeedMarkdown::template(
                    &["", middle.as_str(), ""],
                    &[MarkdownArg::Markdown(&line), MarkdownArg::Markdown(&list)],
                ),
            )
        }
        RuleDid::Owned(outcome) => {
            let line = executed_line("🛡️", "Monitor Owner Rule", names);
            let no_notes = MarkdownText::default();
            let project = scope.project();
            let what = owner_outcome(service, &project, "monitor", outcome, &no_notes).await?;
            (
                "OwnerRuleExecuted".to_string(),
                FeedMarkdown::template(
                    &["", "\n\n", ""],
                    &[MarkdownArg::Markdown(&line), MarkdownArg::Markdown(&what)],
                ),
            )
        }
    })
}

/// The feed item that says which rules did it, `names`, on a resource that keeps a feed its
/// engines write: labels or owners arriving from a rule rather than from a person is what its
/// page cannot explain. A feed item that cannot be written is logged: what the rules added stays.
pub(super) async fn write_rule_feed(
    pool: &PgPool,
    service: &PgService,
    scope: &Scope<'_>,
    id: Uuid,
    names: &[String],
    did: RuleDid<'_>,
) {
    let kind = scope.kind;
    let project = scope.project();
    let record = id.to_string();
    let item = match kind.feed {
        Feed::Nothing => return,
        Feed::Monitor => monitor_feed_item(pool, service, scope, names, &did)
            .await
            .map(|(event, info)| (MONITOR_FEED, event, info, None, INDIGO_500)),
        Feed::Owned | Feed::Slo => {
            let link = match kind.feed {
                Feed::Slo => slo_markdown_link(service, scope.dashboard_url, &project, &record)
                    .await
                    .map(|link| (SLO_FEED, link)),
                _ => match kind.owned() {
                    Some(owned) => owned
                        .link
                        .markdown_link(kind.table, service, scope.dashboard_url, &project, &record)
                        .await
                        .map(|link| (owned.feed, link)),
                    None => Err(DbError::Database(format!(
                        "{} keeps no feed for its rules to write in.",
                        kind.table
                    ))),
                },
            };
            link.map(|(feed, link)| {
                let (info, more) = resource_feed_lines(&did, &link, names, kind.feed == Feed::Slo);
                let event = match &did {
                    RuleDid::Labelled(_) => "LabelRuleExecuted",
                    RuleDid::Owned(_) => "OwnerRuleExecuted",
                };
                (feed, event.to_string(), info, Some(more), PURPLE_500)
            })
        }
    };
    match item {
        Ok((feed, event_type, info, more, color)) => {
            create_feed_item(
                service,
                feed,
                FeedItem {
                    record_id: record,
                    project_id: project,
                    event_type,
                    feed_info_in_markdown: info.as_str().to_string(),
                    more_information_in_markdown: more.map(|more| more.as_str().to_string()),
                    display_color: Some(color.to_string()),
                    ..FeedItem::default()
                },
            )
            .await;
        }
        Err(error) => tracing::error!(
            project_id = %project,
            "Error writing the rule feed item of {} {record}: {error}",
            kind.noun,
        ),
    }
}

// ============================================================================
// A pass
// ============================================================================

/// Runs one pass of Run now on a resource rule (`RuleRunner.runPass`): the rule, refused when it
/// cannot run, applied to the next of the project's resources of its kind, on behalf of whoever
/// ran it. A resource the rule could not be applied to is counted as failed, and logged.
pub async fn run_resource_pass(
    pool: &PgPool,
    service: &PgService,
    dashboard_url: &DashboardUrl,
    asked: &ResourceRulePass,
) -> Result<ResourcePassResult, DbError> {
    let rule = rule_to_run(service, asked).await?;
    let resources = resources_of_pass(pool, asked, &rule).await?;
    let scope = Scope {
        kind: asked.kind,
        project_id: asked.project_id,
        by: asked.props.on_behalf_of(),
        notify_owners: asked.notify_owners,
        dashboard_url,
    };
    let mut result = ResourcePassResult {
        resources_evaluated: resources.len(),
        owners_notified: asked.action == ResourceRuleAction::AddOwners
            && asked.notify_owners
            && rule.get("notifyOwners") != Some(&Value::Bool(false)),
        ..ResourcePassResult::default()
    };
    let rules = std::slice::from_ref(&rule);
    for &id in &resources {
        let applied = match asked.action {
            ResourceRuleAction::AddLabels => {
                apply_label_rules(pool, service, &scope, rules, id).await
            }
            ResourceRuleAction::AddOwners => {
                apply_owner_rules(pool, service, &scope, rules, id).await
            }
        };
        let applied = applied.unwrap_or_else(|error| {
            tracing::error!(
                project_id = %asked.project_id,
                rule_id = %asked.rule_id,
                "Error running {} rules on {} {id}: {error}",
                asked.kind.noun,
                asked.kind.noun,
            );
            Applied::FAILED
        });
        result.resources_matched += usize::from(applied.matched);
        if applied.failed {
            result.resources_failed += 1;
            continue;
        }
        if applied.added > 0 {
            result.resources_updated += 1;
            result.items_added += applied.added;
        }
    }
    // A full page only suggests there is more: the next pass settles it by coming back empty.
    result.next_cursor = resources
        .last()
        .copied()
        .filter(|_| resources.len() == RESOURCES_PER_PASS);
    Ok(result)
}

// ============================================================================
// A resource just created
// ============================================================================

/// The kinds whose own hooks apply their rules as one is created, each calling
/// [`apply_rules_to_new_resource`] from its own `on_create_success`:
/// - `DataAsset` and `DataStore` (`ou-domain-platform`'s `security_data_hooks`), where a data
///   store writes its `DataStoreCreated` timeline entry before its rules run;
/// - `Monitor` (`ou-model-hooks`'s `resource_defaults`) and `OnCallDutyPolicy`
///   (`ou-domain-core`), between holding their announcement and writing their Created entry, which
///   names the labels they add: the owners they add wait for it, and their notification rules
///   match on them, as `MonitorService.onCreateSuccess` and
///   `OnCallDutyPolicyService.onCreateSuccess` ran them. A monitor's run before its SLOs' and
///   status pages' monitor rules place it ([`crate::monitor_rules`]), so a monitor given labels
///   only by a rule still lands where they say.
pub const RULES_APPLIED_BY_THEIR_OWN_HOOKS: [&str; 4] =
    ["DataAsset", "DataStore", "Monitor", "OnCallDutyPolicy"];

/// The kind of resource kept in `table`, when this engine applies its rules.
pub fn ruled_resource(table: &str) -> Option<&'static RuledResource> {
    RULED_RESOURCES.iter().find(|kind| kind.table == table)
}

/// The kinds of resource whose rules [`NewResourceRuleHooks`] apply as one is created.
pub fn kinds_ruled_on_create() -> impl Iterator<Item = &'static RuledResource> {
    RULED_RESOURCES
        .iter()
        .filter(|kind| !RULES_APPLIED_BY_THEIR_OWN_HOOKS.contains(&kind.table))
}

/// Applies its project's enabled label rules, then its owner rules, to the resource `id` of
/// `kind` just created (Node's `<Resource>LabelRuleEngineService.applyRulesTo<Resource>` and
/// its owner twin, run by `<Resource>Service.onCreateSuccess`, and by what ingest and discovery
/// create): as OneUptime itself, the owners they add told when their rule says so. The labels
/// come first, and the owner rules read the resource again, so an owner rule matches the labels
/// a label rule added. They add what the resource does not have yet, so they can be applied again.
///
/// # Errors
///
/// The first thing that goes wrong, which is logged too: what was added before it stays, and the
/// other rules are applied all the same. The job queued with the resource tries again.
pub async fn apply_rules_to_new_resource(
    pool: &PgPool,
    service: &PgService,
    dashboard_url: &DashboardUrl,
    kind: &'static RuledResource,
    project_id: Uuid,
    id: Uuid,
) -> Result<(), DbError> {
    let scope = Scope {
        kind,
        project_id,
        by: InteractionProps::root(),
        notify_owners: true,
        dashboard_url,
    };
    let mut all_applied = Ok(());
    for action in [ResourceRuleAction::AddLabels, ResourceRuleAction::AddOwners] {
        if action == ResourceRuleAction::AddLabels && !kind.has_label_rules {
            continue;
        }
        let applied = match enabled_rules(service, kind, action, project_id).await {
            Ok(rules) => match action {
                ResourceRuleAction::AddLabels => {
                    apply_label_rules(pool, service, &scope, &rules, id).await
                }
                ResourceRuleAction::AddOwners => {
                    apply_owner_rules(pool, service, &scope, &rules, id).await
                }
            },
            Err(error) => Err(error),
        };
        if let Err(error) = applied {
            let rules = match action {
                ResourceRuleAction::AddLabels => "label",
                ResourceRuleAction::AddOwners => "owner",
            };
            tracing::error!(
                %project_id,
                resource_id = %id,
                "Error applying {} {rules} rules: {error}",
                kind.noun,
            );
            all_applied = and_failed(all_applied, error);
        }
    }
    end_job(pool, kind, (project_id, id), &all_applied).await;
    all_applied
}

/// The rules of a kind of resource, applied as one is created through its table
/// ([`apply_rules_to_new_resource`]): after the table's own hooks, which add the owners its
/// create form picked, so a rule does not add one of them again.
#[derive(Debug)]
pub struct NewResourceRuleHooks {
    pub(super) kind: &'static RuledResource,
    pub(super) dashboard_url: DashboardUrl,
    pub(super) postgres: Option<PgPool>,
}

#[async_trait]
impl ModelHooks for NewResourceRuleHooks {
    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        let read = |column: &str| {
            created
                .get(column)
                .and_then(read_id)
                .and_then(|id| Uuid::try_parse(&id).ok())
        };
        let (Some(project_id), Some(id)) = (read("projectId"), read("_id")) else {
            return Ok(created);
        };
        match self
            .postgres
            .as_ref()
            .or_else(|| ctx.service.primary_pool())
        {
            Some(pool) => {
                let applied = apply_rules_to_new_resource(
                    pool,
                    ctx.service,
                    &self.dashboard_url,
                    self.kind,
                    project_id,
                    id,
                )
                .await;
                if let Err(error) = applied {
                    on_create.steps_left.leave_unless_refused(&error);
                }
            }
            None => tracing::error!(
                %project_id,
                resource_id = %id,
                "Error applying {} rules: the database is not reachable from this process",
                self.kind.noun,
            ),
        }
        Ok(created)
    }
}

/// What applies its project's rules to a resource ingest or discovery creates with SQL of its
/// own, where no hook runs - where Node created it through its service, whose `onCreateSuccess`
/// applied them, or created it without hooks and then ran its `runCreatedSideEffects`
/// ([`apply_rules_to_new_resource`]). The owners the rules add are written through the tables
/// of `service`: the server's own service, whose hooks every crate registers and whose writes
/// the audit log records; or, where a process has none, one with this crate's hooks
/// ([`NewResourceRules::over`]), the owners' feed entries among them.
#[derive(Clone)]
pub struct NewResourceRules {
    pub(super) service: Arc<PgService>,
    pub(super) dashboard_url: DashboardUrl,
}

impl std::fmt::Debug for NewResourceRules {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NewResourceRules").finish_non_exhaustive()
    }
}

impl NewResourceRules {
    /// The rules, written through `service`, their feed items linking to `dashboard_url`.
    pub fn new(service: Arc<PgService>, dashboard_url: DashboardUrl) -> Self {
        Self {
            service,
            dashboard_url,
        }
    }

    /// The rules over `pool`, written through a service with this crate's model hooks, for a
    /// process that has no service of the server's to hand: what they add is applied the same,
    /// and the owners' own feed entries are written, but not the hooks of other crates nor the
    /// audit log.
    pub fn over(pool: PgPool, dashboard_url: DashboardUrl) -> Self {
        let mut hooks = PgHookRegistry::new();
        let deps = ModelHookDeps::new()
            .with_postgres(pool.clone())
            .with_dashboard_url(dashboard_url.clone());
        if let Err(error) = crate::register_model_hooks(&mut hooks, &deps) {
            tracing::error!("The model hooks the rules write through were not registered: {error}");
        }
        let service = PgService::new(
            Arc::new(ou_db_pg::SqlxPgExecutor::new(pool, None)),
            ou_db_pg::PgServiceConfig {
                hooks,
                ..ou_db_pg::PgServiceConfig::without_key()
            },
        );
        Self::new(Arc::new(service), dashboard_url)
    }

    /// Applies its project's rules to the row `id` of `table` just created in `project_id`,
    /// when `table` keeps a kind whose rules this engine applies. Never fails: what goes wrong
    /// is logged.
    pub async fn apply(&self, table: &str, project_id: &str, id: &str) {
        let Some(kind) = kinds_ruled_on_create().find(|kind| kind.table == table) else {
            return;
        };
        let (Ok(project_id), Ok(id)) = (Uuid::try_parse(project_id), Uuid::try_parse(id)) else {
            tracing::error!(
                project_id,
                resource_id = id,
                "Error applying {} rules: the resource is not named by its id",
                kind.noun,
            );
            return;
        };
        match self.service.primary_pool() {
            Some(pool) => {
                let applied = apply_rules_to_new_resource(
                    pool,
                    &self.service,
                    &self.dashboard_url,
                    kind,
                    project_id,
                    id,
                );
                // What goes wrong is logged there.
                let _ = applied.await;
            }
            None => tracing::error!(
                %project_id,
                resource_id = %id,
                "Error applying {} rules: the database is not reachable from this process",
                kind.noun,
            ),
        }
    }
}

/// The rules the server applies to what ingest and discovery create, written through its own
/// service ([`install_new_resource_rules`]).
pub(super) static INSTALLED_RULES: RwLock<Option<NewResourceRules>> = RwLock::new(None);

/// Has [`apply_rules_to_discovered_resource`] write what the rules add through `rules`: the
/// server installs its own service once it has built it, as it configures the rest of what
/// ingest shares. The last installed is used.
pub fn install_new_resource_rules(rules: NewResourceRules) {
    match INSTALLED_RULES.write() {
        Ok(mut installed) => *installed = Some(rules),
        Err(poisoned) => *poisoned.into_inner() = Some(rules),
    }
}

/// The rules installed, if any.
pub(super) fn installed_rules() -> Option<NewResourceRules> {
    match INSTALLED_RULES.read() {
        Ok(installed) => installed.clone(),
        Err(poisoned) => poisoned.into_inner().clone(),
    }
}

/// Applies its project's rules to the row `id` of `table` that ingest or discovery has just
/// created in `project_id` with SQL of its own, and with it the job that applies them otherwise
/// ([`super::queue_rules_of_discovered_resource`]): through the server's service where it was
/// installed ([`install_new_resource_rules`]), else through rules over `pool`
/// ([`NewResourceRules::over`]). A table whose rules this engine does not apply is passed over.
/// Never fails the ingest: what goes wrong is logged.
pub async fn apply_rules_to_discovered_resource(
    pool: &PgPool,
    table: &str,
    project_id: &str,
    id: &str,
) {
    if !kinds_ruled_on_create().any(|kind| kind.table == table) {
        return;
    }
    match installed_rules() {
        Some(rules) => rules.apply(table, project_id, id).await,
        None => {
            let env = EnvSource::from_process_env().unwrap_or_else(|_| EnvSource::new());
            NewResourceRules::over(pool.clone(), DashboardUrl::from_env(&env))
                .apply(table, project_id, id)
                .await;
        }
    }
}

/// Registers [`NewResourceRuleHooks`] for the kinds of [`kinds_ruled_on_create`], after the hooks
/// each table has of its own and after the additional hooks registered before them: their rules
/// run once their feed says how they came ([`crate::resource_feeds`]). Every kind but a monitor
/// has a job queued with it that applies them otherwise ([`super::APPLY_RULES_JOB`]).
pub fn register_new_resource_rule_hooks(
    registry: &mut PgHookRegistry,
    deps: &ModelHookDeps,
) -> Result<(), HookRegistryError> {
    for kind in kinds_ruled_on_create() {
        registry.register_additional(
            kind.table,
            Arc::new(NewResourceRuleHooks {
                kind,
                dashboard_url: deps.dashboard_url.clone(),
                postgres: deps.postgres.clone(),
            }),
        )?;
    }
    for kind in RULED_RESOURCES {
        registry.register_additional(kind.table, Arc::new(RulesJobHooks { kind }))?;
    }
    Ok(())
}
