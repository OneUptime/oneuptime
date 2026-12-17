//! `DataAssetService`'s hooks (Node's `DataAssetService.ts`, `DataAssetLabelRuleEngineService.ts`
//! and `DataAssetOwnerRuleEngineService.ts` at `9d77202ce4e`): the tables and views of
//! connected data stores. OneUptime writes them as it collects each store; people add a
//! description, or set the column a table's freshness is read from - which must be one of its
//! columns, as the name goes into a statement. A table seen for the first time takes its labels
//! and owners from the project's rules, whoever writes it - the collection, as OneUptime,
//! included.

use super::common::{id_of, select, table, SecurityDataHookDeps};
use super::data_rows::root;
use super::rule_criteria::{data_asset_rule_matches, DataAssetFacts};
use crate::data_observability::check_rules::read_data_asset_column_names;
use async_trait::async_trait;
use ou_db_pg::{DbError, HookContext, ModelHooks, OnCreate, OnUpdate, PgRow, PgService, UpdateBy};
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_model_hooks::feed::{create_feed_item, record_markdown_link, FeedItem, FeedTable};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::{BTreeSet, HashSet};
use uuid::Uuid;

/// The most rules one evaluation reads (`MAX_RULES_EVALUATED_PER_PROJECT`).
pub const MAX_RULES_EVALUATED_PER_PROJECT: u32 = 10_000;

/// `Purple500`: the colour of a rule's feed item.
pub const PURPLE_500: &str = "#a855f7";

/// A data asset's feed (`DataAssetFeed`).
pub const DATA_ASSET_FEED: FeedTable = FeedTable {
    table: "DataAssetFeed",
    record_column: "dataAssetId",
    event_type_column: "dataAssetFeedEventType",
};

/// The rows a data asset's labels are kept in (`DataAsset.labels`).
const DATA_ASSET_LABEL_TABLE: &str = "DataAssetLabel";

/// The legacy columns a rule matches on, read with each rule.
const RULE_MATCH_COLUMNS: [&str; 4] = [
    "nameRegexPattern",
    "databaseRegexPattern",
    "schemaRegexPattern",
    "criteria",
];

/// `DataAssetService.getDataAssetMarkdownLink`: `[Table <schema>.<name>](<its page>)`.
async fn data_asset_markdown_link(
    pool: &PgPool,
    deps: &SecurityDataHookDeps,
    project_id: &str,
    data_asset_id: Uuid,
) -> MarkdownText {
    let names: Option<(Option<String>, Option<String>)> = sqlx::query_as(
        r#"SELECT "name", "schemaName" FROM "DataAsset" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(data_asset_id)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten();
    let (name, schema) = names.unwrap_or_default();
    let name = match schema.filter(|schema| !schema.is_empty()) {
        Some(schema) => format!("{schema}.{}", name.unwrap_or_default()),
        None => name.unwrap_or_default(),
    };
    let link = deps.dashboard_url.add_route(&format!(
        "/{project_id}/data-observability/tables/{data_asset_id}"
    ));
    record_markdown_link("Table", &name, &link)
}

/// `RuleFeedMarkdown.matchedRulesLine`: `**<kind> rules that matched**: `a`, `b``.
fn matched_rules_line(rule_kind: &str, rule_names: &[String]) -> MarkdownText {
    let names: Vec<MarkdownText> = rule_names
        .iter()
        .map(|name| FeedMarkdown::code(name))
        .collect();
    let names: Vec<MarkdownArg<'_>> = names.iter().map(MarkdownArg::Markdown).collect();
    let opening = format!("**{rule_kind} rules that matched**: ");
    let joined = FeedMarkdown::join(&names, ", ");
    FeedMarkdown::template(&[opening.as_str(), ""], &[MarkdownArg::Markdown(&joined)])
}

/// A rule's name, or its id, as the feed names it.
fn rule_name(rule: &PgRow) -> String {
    rule.get("name")
        .and_then(Value::as_str)
        .filter(|name| !name.is_empty())
        .map(str::to_string)
        .or_else(|| id_of(rule, "_id"))
        .unwrap_or_else(|| "Unnamed rule".to_string())
}

/// The ids a rule's list of records holds (`labelsToAdd`, `ownerUsers`, `ownerTeams`).
fn ids_of(rule: &PgRow, list: &str) -> Vec<String> {
    rule.get(list)
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(ou_db_pg::relation_id::read)
                .collect()
        })
        .unwrap_or_default()
}

/// The enabled rules of the project in `rule_table`, read as OneUptime, with `lists`.
async fn read_rules(
    service: &PgService,
    rule_table: &str,
    project_id: &str,
    lists: &[&str],
    columns: &[&str],
) -> Result<Vec<PgRow>, DbError> {
    let mut wanted = select(&["_id", "name"]);
    wanted.extend(select(&RULE_MATCH_COLUMNS));
    wanted.extend(select(columns));
    for list in std::iter::once(&"matchLabels").chain(lists) {
        wanted.insert((*list).to_string(), json!({ "_id": true }));
    }
    let query = Map::from_iter([
        (
            "projectId".to_string(),
            Value::String(project_id.to_string()),
        ),
        ("isEnabled".to_string(), Value::Bool(true)),
    ]);
    let rules = service
        .find_by(
            table(rule_table)?,
            query,
            Some(&wanted),
            None,
            0,
            MAX_RULES_EVALUATED_PER_PROJECT,
            &root(),
            false,
        )
        .await?
        .rows;
    // `logIfRuleReadWasTruncated`.
    if rules.len() >= MAX_RULES_EVALUATED_PER_PROJECT as usize {
        tracing::error!(
            project_id,
            "{rule_table}: this project has at least {MAX_RULES_EVALUATED_PER_PROJECT} enabled rules, which is the most one evaluation reads. Rules beyond that are NOT being evaluated, and resources they would match will silently go without. Reduce or consolidate the project's {rule_table} rows."
        );
    }
    Ok(rules)
}

/// What the rules read of the table, as it is now.
async fn read_asset(
    pool: &PgPool,
    data_asset_id: Uuid,
) -> Result<Option<DataAssetFacts>, sqlx::Error> {
    let row: Option<(Option<String>, Option<String>, Option<String>)> = sqlx::query_as(
        r#"SELECT "name", "schemaName", "dataStoreName" FROM "DataAsset" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(data_asset_id)
    .fetch_optional(pool)
    .await?;
    let Some((name, schema_name, data_store_name)) = row else {
        return Ok(None);
    };
    let label_ids: Vec<Uuid> =
        sqlx::query_scalar(r#"SELECT "labelId" FROM "DataAssetLabel" WHERE "dataAssetId" = $1"#)
            .bind(data_asset_id)
            .fetch_all(pool)
            .await?;
    Ok(Some(DataAssetFacts {
        name,
        schema_name,
        data_store_name,
        label_ids: label_ids.iter().map(Uuid::to_string).collect(),
    }))
}

/// The rules of `rules` that match the table: a rule whose legacy columns cannot be read
/// fails the whole run, as Node's engine's does.
fn matching<'a>(asset: &DataAssetFacts, rules: &'a [PgRow]) -> Result<Vec<&'a PgRow>, String> {
    let mut matched = Vec::new();
    for rule in rules {
        match data_asset_rule_matches(asset, rule) {
            Some(true) => matched.push(rule),
            Some(false) => {}
            None => return Err(format!("rule {} could not be read", rule_name(rule))),
        }
    }
    Ok(matched)
}

fn uuids(ids: &[String]) -> Vec<Uuid> {
    ids.iter()
        .filter_map(|id| Uuid::parse_str(id).ok())
        .collect()
}

/// `DataAssetLabelRuleEngineService.applyRulesToDataAsset`: the labels of every enabled rule
/// of the project that matches the table - the project's own, and those it has not already -
/// attached, and a feed item naming the rules that did it.
async fn apply_label_rules(
    service: &PgService,
    pool: &PgPool,
    deps: &SecurityDataHookDeps,
    project_id: &str,
    data_asset_id: Uuid,
) -> Result<(), String> {
    let rules = read_rules(
        service,
        "DataAssetLabelRule",
        project_id,
        &["labelsToAdd"],
        &[],
    )
    .await
    .map_err(|error| error.to_string())?;
    if rules.is_empty() {
        return Ok(());
    }
    let Some(asset) = read_asset(pool, data_asset_id)
        .await
        .map_err(|error| error.to_string())?
    else {
        return Ok(());
    };
    let matched = matching(&asset, &rules)?;
    if matched.is_empty() {
        return Ok(());
    }
    let mut to_add: Vec<String> = Vec::new();
    let mut rule_names = Vec::new();
    for rule in &matched {
        let labels = ids_of(rule, "labelsToAdd");
        if !labels.is_empty() {
            rule_names.push(rule_name(rule));
        }
        for label in labels {
            if !to_add.contains(&label) {
                to_add.push(label);
            }
        }
    }
    let new: Vec<Uuid> = uuids(&to_add)
        .into_iter()
        .filter(|label| !asset.label_ids.contains(&label.to_string()))
        .collect();
    if new.is_empty() {
        return Ok(());
    }
    // Only the project's own labels: a rule saved before its lists were checked can name
    // another project's (`RuleRecordScope.keepIdsInProject`).
    let project = Uuid::parse_str(project_id).map_err(|error| error.to_string())?;
    let kept: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id" FROM "Label" WHERE "_id" = ANY($1) AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(&new)
    .bind(project)
    .fetch_all(pool)
    .await
    .map_err(|error| error.to_string())?;
    let dropped: Vec<String> = new
        .iter()
        .filter(|label| !kept.contains(label))
        .map(|label| format!("\"{label}\""))
        .collect();
    if !dropped.is_empty() {
        tracing::warn!(
            project_id,
            "Some labels of table label rules are not in this project and were not added: {}",
            dropped.join(", ")
        );
    }
    let kept: Vec<Uuid> = new
        .into_iter()
        .filter(|label| kept.contains(label))
        .collect();
    if kept.is_empty() {
        return Ok(());
    }
    // `RuleAddedLabels.add`: the labels the table has not, attached.
    let sql = format!(
        r#"INSERT INTO "{DATA_ASSET_LABEL_TABLE}" ("dataAssetId", "labelId") SELECT $1, label FROM UNNEST($2::uuid[]) AS label ON CONFLICT DO NOTHING"#
    );
    sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(data_asset_id)
        .bind(&kept)
        .execute(pool)
        .await
        .map_err(|error| error.to_string())?;
    let link = data_asset_markdown_link(pool, deps, project_id, data_asset_id).await;
    let count = kept.len().to_string();
    let rules_word = if rule_names.len() == 1 {
        "rule"
    } else {
        "rules"
    };
    let line = FeedMarkdown::template(
        &["🏷️ ", " label(s) were attached to ", " by label ", "."],
        &[
            MarkdownArg::Text(&count),
            MarkdownArg::Markdown(&link),
            MarkdownArg::Text(rules_word),
        ],
    );
    create_feed_item(
        service,
        DATA_ASSET_FEED,
        FeedItem {
            record_id: data_asset_id.to_string(),
            project_id: project_id.to_string(),
            event_type: "LabelRuleExecuted".to_string(),
            feed_info_in_markdown: line.as_str().to_string(),
            more_information_in_markdown: Some(
                matched_rules_line("Label", &rule_names)
                    .as_str()
                    .to_string(),
            ),
            display_color: Some(PURPLE_500.to_string()),
            ..FeedItem::default()
        },
    )
    .await;
    Ok(())
}

/// What became of an owner a rule named (`OwnerAddOutcome`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OwnerAdded {
    Added,
    AlreadyOwner,
    NotProjectMember,
    NotProjectRecord,
}

/// One owner a rule names for the table.
struct OwnerToAdd<'a> {
    /// `DataAssetOwnerUser` or `DataAssetOwnerTeam`.
    owner_table: &'a str,
    /// `userId` or `teamId`.
    owner_column: &'a str,
    owner_id: &'a str,
    project_id: &'a str,
    data_asset_id: Uuid,
    /// Set for an owner added silently: nobody tells them.
    is_owner_notified: bool,
}

/// `OwnerRuleAssignment.createOwnerWithOutcome`, as OneUptime: a user who is no accepted
/// member of the project, or a team that is not one of its teams, is skipped.
async fn add_owner(
    service: &PgService,
    pool: &PgPool,
    owner: OwnerToAdd<'_>,
) -> Result<OwnerAdded, String> {
    let OwnerToAdd {
        owner_table,
        owner_column,
        owner_id,
        project_id,
        data_asset_id,
        is_owner_notified,
    } = owner;
    if owner_column == "userId" {
        // `TeamMemberService.isUserMemberOfProject`.
        let is_member: bool = sqlx::query_scalar(
            r#"SELECT EXISTS (SELECT 1 FROM "TeamMember" WHERE "projectId" = $1::uuid AND "userId" = $2::uuid AND "hasAcceptedInvitation" = TRUE AND "deletedAt" IS NULL)"#,
        )
        .bind(project_id)
        .bind(owner_id)
        .fetch_one(pool)
        .await
        .map_err(|error| error.to_string())?;
        if !is_member {
            return Ok(OwnerAdded::NotProjectMember);
        }
    }
    let row = Map::from_iter([
        ("dataAssetId".to_string(), json!(data_asset_id.to_string())),
        ("projectId".to_string(), json!(project_id)),
        (owner_column.to_string(), json!(owner_id)),
        ("isOwnerNotified".to_string(), json!(is_owner_notified)),
    ]);
    let table = table(owner_table).map_err(|error| error.to_string())?;
    match service.create(table, row, &root(), Vec::new()).await {
        Ok(_) => Ok(OwnerAdded::Added),
        // A unique index turned away an owner the table has already.
        Err(DbError::NameTaken { .. } | DbError::ValueTaken { .. }) => Ok(OwnerAdded::AlreadyOwner),
        // The owner's reference check refused a team that is not the project's.
        Err(DbError::BadData(_)) => Ok(OwnerAdded::NotProjectRecord),
        Err(error) => Err(error.to_string()),
    }
}

/// `DataAssetOwnerRuleEngineService.applyRulesToDataAsset`: the owners of every enabled rule of
/// the project that matches the table - those it has not already - added, told unless their
/// rule says not to, and a feed item naming the rules that added them.
async fn apply_owner_rules(
    service: &PgService,
    pool: &PgPool,
    deps: &SecurityDataHookDeps,
    project_id: &str,
    data_asset_id: Uuid,
) -> Result<(), String> {
    let rules = read_rules(
        service,
        "DataAssetOwnerRule",
        project_id,
        &["ownerUsers", "ownerTeams"],
        &["notifyOwners"],
    )
    .await
    .map_err(|error| error.to_string())?;
    if rules.is_empty() {
        return Ok(());
    }
    let Some(asset) = read_asset(pool, data_asset_id)
        .await
        .map_err(|error| error.to_string())?
    else {
        return Ok(());
    };
    let matched = matching(&asset, &rules)?;
    if matched.is_empty() {
        return Ok(());
    }
    // Who each matching rule names, the owners it tells first: an owner two rules disagree
    // about is added once, and told.
    let mut by_notify: [(Vec<String>, Vec<String>); 2] = Default::default();
    let mut with_owners: Vec<&PgRow> = Vec::new();
    for rule in &matched {
        let (users, teams) = (ids_of(rule, "ownerUsers"), ids_of(rule, "ownerTeams"));
        if !users.is_empty() || !teams.is_empty() {
            with_owners.push(rule);
        }
        let notify = rule.get("notifyOwners") != Some(&Value::Bool(false));
        let slot = &mut by_notify[usize::from(!notify)];
        for user in users {
            if !slot.0.contains(&user) {
                slot.0.push(user);
            }
        }
        for team in teams {
            if !slot.1.contains(&team) {
                slot.1.push(team);
            }
        }
    }
    if with_owners.is_empty() {
        return Ok(());
    }
    // Owners the table has already are skipped rather than added twice.
    let existing_users: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "userId" FROM "DataAssetOwnerUser" WHERE "dataAssetId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(data_asset_id)
    .fetch_all(pool)
    .await
    .map_err(|error| error.to_string())?;
    let existing_teams: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "teamId" FROM "DataAssetOwnerTeam" WHERE "dataAssetId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(data_asset_id)
    .fetch_all(pool)
    .await
    .map_err(|error| error.to_string())?;
    let mut handled: HashSet<String> = existing_users
        .iter()
        .chain(&existing_teams)
        .map(Uuid::to_string)
        .collect();
    let mut added: BTreeSet<String> = BTreeSet::new();
    let mut skipped: Vec<String> = Vec::new();
    for (index, (users, teams)) in by_notify.iter().enumerate() {
        let notify = index == 0;
        for (owner_table, owner_column, ids) in [
            ("DataAssetOwnerUser", "userId", users),
            ("DataAssetOwnerTeam", "teamId", teams),
        ] {
            for id in ids {
                if Uuid::parse_str(id).is_err() || !handled.insert(id.clone()) {
                    continue;
                }
                let owner = OwnerToAdd {
                    owner_table,
                    owner_column,
                    owner_id: id,
                    project_id,
                    data_asset_id,
                    is_owner_notified: !notify,
                };
                match add_owner(service, pool, owner).await? {
                    OwnerAdded::Added => {
                        added.insert(id.clone());
                    }
                    OwnerAdded::AlreadyOwner => {}
                    OwnerAdded::NotProjectMember => {
                        skipped.push(format!("user {id} (not a member of the project)"));
                    }
                    OwnerAdded::NotProjectRecord => {
                        skipped.push(format!("{owner_column} {id} (not the project's)"));
                    }
                }
            }
        }
    }
    // `OwnerRuleFeed.logSkipped`.
    if !skipped.is_empty() {
        tracing::warn!(
            project_id,
            "DataAssetOwnerRuleEngine: owners of data asset {data_asset_id} were not added: {}",
            skipped.join(", ")
        );
    }
    if added.is_empty() {
        return Ok(());
    }
    // Credited: the rules that brought an owner this run added.
    let credited: Vec<String> = with_owners
        .iter()
        .filter(|rule| {
            ids_of(rule, "ownerUsers")
                .iter()
                .chain(&ids_of(rule, "ownerTeams"))
                .any(|id| added.contains(id))
        })
        .map(|rule| rule_name(rule))
        .collect();
    let link = data_asset_markdown_link(pool, deps, project_id, data_asset_id).await;
    let count = credited.len().to_string();
    let rules_word = if credited.len() == 1 { "rule" } else { "rules" };
    let line = FeedMarkdown::template(
        &["👥 Owners were added to ", " by ", " owner ", "."],
        &[
            MarkdownArg::Markdown(&link),
            MarkdownArg::Text(&count),
            MarkdownArg::Text(rules_word),
        ],
    );
    create_feed_item(
        service,
        DATA_ASSET_FEED,
        FeedItem {
            record_id: data_asset_id.to_string(),
            project_id: project_id.to_string(),
            event_type: "OwnerRuleExecuted".to_string(),
            feed_info_in_markdown: line.as_str().to_string(),
            more_information_in_markdown: Some(
                matched_rules_line("Owner", &credited).as_str().to_string(),
            ),
            display_color: Some(PURPLE_500.to_string()),
            ..FeedItem::default()
        },
    )
    .await;
    Ok(())
}

/// `DataAssetService`'s hooks.
#[derive(Debug, Clone)]
pub struct DataAssetHooks {
    deps: SecurityDataHookDeps,
}

impl DataAssetHooks {
    /// The hooks, applying the project's rules in `deps`'s database.
    pub fn new(deps: SecurityDataHookDeps) -> Self {
        Self { deps }
    }
}

#[async_trait]
impl ModelHooks for DataAssetHooks {
    /// A table's freshness column must be one of its columns: the name goes into a statement.
    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let column = match update_by.data.get("freshnessColumn") {
            Some(Value::String(column)) if !column.is_empty() => column.clone(),
            _ => return Ok(OnUpdate::new(update_by)),
        };
        let assets = ctx
            .service
            .find_rows_and_hold_update_to_them(
                ctx.table,
                &mut update_by,
                &select(&["columns", "name"]),
            )
            .await?;
        for asset in &assets {
            if !read_data_asset_column_names(asset.get("columns")).contains(&column) {
                let name = asset
                    .get("name")
                    .and_then(Value::as_str)
                    .filter(|name| !name.is_empty())
                    .unwrap_or("The table");
                return Err(DbError::BadData(format!(
                    "{name} has no column \"{column}\"."
                )));
            }
        }
        Ok(OnUpdate::new(update_by))
    }

    /// A table seen for the first time takes its labels, then its owners, from the project's
    /// rules. What goes wrong is logged; the table is saved either way.
    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        _on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        let (Some(project_id), Some(data_asset_id)) = (
            id_of(&created, "projectId"),
            id_of(&created, "_id").and_then(|id| Uuid::parse_str(&id).ok()),
        ) else {
            return Ok(created);
        };
        let Some(pool) = self.deps.postgres.as_ref() else {
            tracing::error!(
                project_id,
                %data_asset_id,
                "Error applying table rules in DataAssetService.onCreateSuccess: the database is not reachable from this process"
            );
            return Ok(created);
        };
        if let Err(error) =
            apply_label_rules(ctx.service, pool, &self.deps, &project_id, data_asset_id).await
        {
            tracing::error!(project_id, %data_asset_id, "Error applying table label rules: {error}");
        }
        if let Err(error) =
            apply_owner_rules(ctx.service, pool, &self.deps, &project_id, data_asset_id).await
        {
            tracing::error!(project_id, %data_asset_id, "Error applying table owner rules: {error}");
        }
        Ok(created)
    }
}
