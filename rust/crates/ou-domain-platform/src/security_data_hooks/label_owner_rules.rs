//! A record's labels and owners from its project's rules, as Node's label and owner rule engines
//! give them when the record is made (`DataAssetLabelRuleEngineService.ts`,
//! `DataStoreLabelRuleEngineService.ts` and their owner twins at `9d77202ce4e`, which differ
//! only in the record they are about): the labels of every enabled rule that matches it - the
//! project's own, and those it has not already - then the owners, told unless their rule says
//! not to, each with a feed item naming the rules that did it.

use super::common::{id_of, select, table};
use super::data_rows::root;
use super::rule_criteria::{rule_matches, RuleFacts, MATCH_LABELS};
use async_trait::async_trait;
use ou_db_pg::{DatabaseRequestType, DbError, PgRow, PgService};
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_model_hooks::feed::{create_feed_item, FeedItem, FeedTable};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::{BTreeSet, HashSet};
use uuid::Uuid;

/// A table whose records take labels and owners from their project's rules. Its rules, owners
/// and labels are kept in the tables its name begins: `DataStoreLabelRule`,
/// `DataStoreOwnerRule`, `DataStoreOwnerUser`, `DataStoreOwnerTeam`, `DataStoreLabel`.
#[derive(Debug, Clone, Copy)]
pub struct RuledTable {
    /// Its name.
    pub table: &'static str,
    /// The column those tables name a record by: `dataStoreId`.
    pub id_column: &'static str,
    /// What the logs call a record: `data store`.
    pub noun: &'static str,
    /// The pattern columns of its rules, read with each rule.
    pub pattern_columns: &'static [&'static str],
    /// Its records' feed.
    pub feed: FeedTable,
}

/// The records of a [`RuledTable`], as the engine reads one.
#[async_trait]
pub trait RuledRecords: Send + Sync {
    /// The table.
    fn table(&self) -> &'static RuledTable;

    /// What the rules read of the record, as it is now; none when it is gone.
    async fn facts(&self, pool: &PgPool, id: Uuid) -> Result<Option<RuleFacts>, sqlx::Error>;

    /// The link to the record its feed items write.
    async fn link(&self, pool: &PgPool, project_id: &str, id: Uuid) -> MarkdownText;
}

/// One record's run through its project's rules.
#[derive(Clone, Copy)]
struct Run<'a> {
    records: &'a dyn RuledRecords,
    service: &'a PgService,
    pool: &'a PgPool,
    project_id: &'a str,
    id: Uuid,
}

/// `applyRulesTo...` of both engines, for a record just made: its labels, then its owners. What
/// goes wrong is logged; the record is saved either way.
pub async fn apply_rules(
    records: &dyn RuledRecords,
    service: &PgService,
    pool: &PgPool,
    project_id: &str,
    id: Uuid,
) {
    let run = Run {
        records,
        service,
        pool,
        project_id,
        id,
    };
    let noun = records.table().noun;
    if let Err(error) = run.apply_label_rules().await {
        tracing::error!(project_id, %id, "Error applying {noun} label rules: {error}");
    }
    if let Err(error) = run.apply_owner_rules().await {
        tracing::error!(project_id, %id, "Error applying {noun} owner rules: {error}");
    }
}

/// The labels of a record, read for its [`RuleFacts`].
pub async fn label_ids_of(
    pool: &PgPool,
    table: &RuledTable,
    id: Uuid,
) -> Result<Vec<String>, sqlx::Error> {
    let sql = format!(
        r#"SELECT "labelId" FROM "{}Label" WHERE "{}" = $1"#,
        table.table, table.id_column
    );
    let labels: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
        .bind(id)
        .fetch_all(pool)
        .await?;
    Ok(labels.iter().map(Uuid::to_string).collect())
}

/// The most rules one evaluation reads (`MAX_RULES_EVALUATED_PER_PROJECT`).
pub const MAX_RULES_EVALUATED_PER_PROJECT: u32 = 10_000;

/// `Purple500`: the colour of a rule's feed item.
pub const PURPLE_500: &str = "#a855f7";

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

/// Who owns a record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OwnerKind {
    User,
    Team,
}

impl OwnerKind {
    const ALL: [Self; 2] = [Self::User, Self::Team];

    /// The list of a rule that names them.
    fn list(self) -> &'static str {
        match self {
            Self::User => "ownerUsers",
            Self::Team => "ownerTeams",
        }
    }

    /// The column an owner is named by.
    fn column(self) -> &'static str {
        match self {
            Self::User => "userId",
            Self::Team => "teamId",
        }
    }

    /// What the name of their table ends in.
    fn table_suffix(self) -> &'static str {
        match self {
            Self::User => "OwnerUser",
            Self::Team => "OwnerTeam",
        }
    }
}

/// What became of an owner a rule named (`OwnerAddOutcome`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OwnerAdded {
    Added,
    AlreadyOwner,
    NotProjectMember,
    NotProjectRecord,
}

fn rule_or_rules(count: usize) -> &'static str {
    if count == 1 {
        "rule"
    } else {
        "rules"
    }
}

impl Run<'_> {
    /// The enabled rules of the project in the table's `rules` table, read as OneUptime, with
    /// `lists`.
    async fn read_rules(
        &self,
        rules: &str,
        lists: &[&str],
        columns: &[&str],
    ) -> Result<Vec<PgRow>, DbError> {
        let ruled = self.records.table();
        let rule_table = format!("{}{rules}", ruled.table);
        let mut wanted = select(&["_id", "name", "criteria"]);
        wanted.extend(select(ruled.pattern_columns));
        wanted.extend(select(columns));
        for list in std::iter::once(&MATCH_LABELS).chain(lists) {
            wanted.insert((*list).to_string(), json!({ "_id": true }));
        }
        let query = Map::from_iter([
            ("projectId".to_string(), json!(self.project_id)),
            ("isEnabled".to_string(), Value::Bool(true)),
        ]);
        let rules = self
            .service
            .find_by(
                table(&rule_table)?,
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
                project_id = self.project_id,
                "{rule_table}: this project has at least {MAX_RULES_EVALUATED_PER_PROJECT} enabled rules, which is the most one evaluation reads. Rules beyond that are NOT being evaluated, and resources they would match will silently go without. Reduce or consolidate the project's {rule_table} rows."
            );
        }
        Ok(rules)
    }

    /// The rules of `rules` that match the record, and what they read of it: a rule whose
    /// legacy columns cannot be read fails the whole run, as Node's engine's does. None when
    /// no rule matches, or the record is gone.
    async fn matching<'r>(
        &self,
        rules: &'r [PgRow],
    ) -> Result<Option<(RuleFacts, Vec<&'r PgRow>)>, String> {
        if rules.is_empty() {
            return Ok(None);
        }
        let facts = self.records.facts(self.pool, self.id).await;
        let Some(facts) = facts.map_err(|error| error.to_string())? else {
            return Ok(None);
        };
        let mut matched = Vec::new();
        for rule in rules {
            match rule_matches(&facts, rule) {
                Some(true) => matched.push(rule),
                Some(false) => {}
                None => return Err(format!("rule {} could not be read", rule_name(rule))),
            }
        }
        Ok((!matched.is_empty()).then_some((facts, matched)))
    }

    /// The feed item that says which rules did it: labels or owners arriving from a rule rather
    /// than from a person is what the record's page cannot explain.
    async fn say(&self, event_type: &str, line: MarkdownText, more: MarkdownText) {
        create_feed_item(
            self.service,
            self.records.table().feed,
            FeedItem {
                record_id: self.id.to_string(),
                project_id: self.project_id.to_string(),
                event_type: event_type.to_string(),
                feed_info_in_markdown: line.as_str().to_string(),
                more_information_in_markdown: Some(more.as_str().to_string()),
                display_color: Some(PURPLE_500.to_string()),
                ..FeedItem::default()
            },
        )
        .await;
    }

    /// `applyRules` of the label rule engine.
    async fn apply_label_rules(&self) -> Result<(), String> {
        let ruled = self.records.table();
        let rules = self
            .read_rules("LabelRule", &["labelsToAdd"], &[])
            .await
            .map_err(|error| error.to_string())?;
        let Some((facts, matched)) = self.matching(&rules).await? else {
            return Ok(());
        };
        let mut to_add: Vec<Uuid> = Vec::new();
        let mut rule_names = Vec::new();
        for rule in &matched {
            let labels = ids_of(rule, "labelsToAdd");
            if !labels.is_empty() {
                rule_names.push(rule_name(rule));
            }
            for label in labels.iter().filter_map(|id| Uuid::parse_str(id).ok()) {
                if !to_add.contains(&label) && !facts.label_ids.contains(&label.to_string()) {
                    to_add.push(label);
                }
            }
        }
        if to_add.is_empty() {
            return Ok(());
        }
        // Only the project's own labels: a rule saved before its lists were checked can name
        // another project's (`RuleRecordScope.keepIdsInProject`).
        let project = Uuid::parse_str(self.project_id).map_err(|error| error.to_string())?;
        let kept: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT "_id" FROM "Label" WHERE "_id" = ANY($1) AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(&to_add)
        .bind(project)
        .fetch_all(self.pool)
        .await
        .map_err(|error| error.to_string())?;
        let (kept, dropped): (Vec<Uuid>, Vec<Uuid>) =
            to_add.into_iter().partition(|label| kept.contains(label));
        if !dropped.is_empty() {
            tracing::warn!(
                project_id = self.project_id,
                "Some labels of {} label rules are not in this project and were not added: {dropped:?}",
                ruled.noun
            );
        }
        if kept.is_empty() {
            return Ok(());
        }
        self.attach_labels(&kept).await?;
        let count = kept.len().to_string();
        let link = self.records.link(self.pool, self.project_id, self.id).await;
        let line = FeedMarkdown::template(
            &["🏷️ ", " label(s) were attached to ", " by label ", "."],
            &[
                MarkdownArg::Text(&count),
                MarkdownArg::Markdown(&link),
                MarkdownArg::Text(rule_or_rules(rule_names.len())),
            ],
        );
        self.say(
            "LabelRuleExecuted",
            line,
            matched_rules_line("Label", &rule_names),
        )
        .await;
        Ok(())
    }

    /// `RuleAddedLabels.add`: the labels the record has not, attached, and in the audit log as
    /// the same labels added by hand are - OneUptime's own change.
    async fn attach_labels(&self, labels: &[Uuid]) -> Result<(), String> {
        let ruled = self.records.table();
        let sql = format!(
            r#"INSERT INTO "{}Label" ("{}", "labelId") SELECT $1, label FROM UNNEST($2::uuid[]) AS label ON CONFLICT DO NOTHING"#,
            ruled.table, ruled.id_column
        );
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(self.id)
            .bind(labels)
            .execute(self.pool)
            .await
            .map_err(|error| error.to_string())?;
        let descriptor = table(ruled.table).map_err(|error| error.to_string())?;
        self.service
            .record_in_audit_log(
                descriptor,
                DatabaseRequestType::Update,
                &self.id.to_string(),
                Some(self.project_id),
                &root(),
            )
            .await;
        Ok(())
    }

    /// `OwnerRuleAssignment.createOwnerWithOutcome`, as OneUptime: a user who is no accepted
    /// member of the project, or a team that is not one of its teams, is skipped.
    async fn add_owner(
        &self,
        kind: OwnerKind,
        owner_id: &str,
        notify: bool,
    ) -> Result<OwnerAdded, String> {
        let ruled = self.records.table();
        if kind == OwnerKind::User {
            // `TeamMemberService.isUserMemberOfProject`.
            let is_member: bool = sqlx::query_scalar(
                r#"SELECT EXISTS (SELECT 1 FROM "TeamMember" WHERE "projectId" = $1::uuid AND "userId" = $2::uuid AND "hasAcceptedInvitation" = TRUE AND "deletedAt" IS NULL)"#,
            )
            .bind(self.project_id)
            .bind(owner_id)
            .fetch_one(self.pool)
            .await
            .map_err(|error| error.to_string())?;
            if !is_member {
                return Ok(OwnerAdded::NotProjectMember);
            }
        }
        let row = Map::from_iter([
            (ruled.id_column.to_string(), json!(self.id.to_string())),
            ("projectId".to_string(), json!(self.project_id)),
            (kind.column().to_string(), json!(owner_id)),
            // Set for an owner added silently: nobody tells them.
            ("isOwnerNotified".to_string(), json!(!notify)),
        ]);
        let owners = table(&format!("{}{}", ruled.table, kind.table_suffix()))
            .map_err(|error| error.to_string())?;
        match self.service.create(owners, row, &root(), Vec::new()).await {
            Ok(_) => Ok(OwnerAdded::Added),
            // A unique index turned away an owner the record has already.
            Err(DbError::NameTaken { .. } | DbError::ValueTaken { .. }) => {
                Ok(OwnerAdded::AlreadyOwner)
            }
            // The owner's reference check refused a team that is not the project's.
            Err(DbError::BadData(_)) => Ok(OwnerAdded::NotProjectRecord),
            Err(error) => Err(error.to_string()),
        }
    }

    /// The owners of one kind the record has already.
    async fn owners_of(&self, kind: OwnerKind) -> Result<Vec<Uuid>, String> {
        let ruled = self.records.table();
        let sql = format!(
            r#"SELECT "{}" FROM "{}{}" WHERE "{}" = $1 AND "deletedAt" IS NULL"#,
            kind.column(),
            ruled.table,
            kind.table_suffix(),
            ruled.id_column
        );
        sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .bind(self.id)
            .fetch_all(self.pool)
            .await
            .map_err(|error| error.to_string())
    }

    /// `applyRules` of the owner rule engine.
    async fn apply_owner_rules(&self) -> Result<(), String> {
        let ruled = self.records.table();
        let rules = self
            .read_rules(
                "OwnerRule",
                &["ownerUsers", "ownerTeams"],
                &["notifyOwners"],
            )
            .await
            .map_err(|error| error.to_string())?;
        let Some((_, matched)) = self.matching(&rules).await? else {
            return Ok(());
        };
        // Who the matching rules name, in their order.
        let named: Vec<(bool, OwnerKind, String)> = matched
            .iter()
            .flat_map(|rule| {
                let notify = rule.get("notifyOwners") != Some(&Value::Bool(false));
                OwnerKind::ALL.into_iter().flat_map(move |kind| {
                    ids_of(rule, kind.list())
                        .into_iter()
                        .map(move |id| (notify, kind, id))
                })
            })
            .collect();
        if named.is_empty() {
            return Ok(());
        }
        // Owners the record has already are skipped rather than added twice.
        let mut handled: HashSet<String> = HashSet::new();
        for kind in OwnerKind::ALL {
            handled.extend(self.owners_of(kind).await?.iter().map(Uuid::to_string));
        }
        let mut added: BTreeSet<String> = BTreeSet::new();
        let mut skipped: Vec<String> = Vec::new();
        // The owners a rule tells go first: one that two rules disagree about is added once,
        // and told.
        for told in [true, false] {
            for wanted in OwnerKind::ALL {
                for (notify, kind, id) in &named {
                    if (*notify, *kind) != (told, wanted)
                        || Uuid::parse_str(id).is_err()
                        || !handled.insert(id.clone())
                    {
                        continue;
                    }
                    match self.add_owner(*kind, id, told).await? {
                        OwnerAdded::Added => {
                            added.insert(id.clone());
                        }
                        OwnerAdded::AlreadyOwner => {}
                        OwnerAdded::NotProjectMember => {
                            skipped.push(format!("user {id} (not a member of the project)"));
                        }
                        OwnerAdded::NotProjectRecord => {
                            skipped.push(format!("{} {id} (not the project's)", kind.column()));
                        }
                    }
                }
            }
        }
        // `OwnerRuleFeed.logSkipped`.
        if !skipped.is_empty() {
            tracing::warn!(
                project_id = self.project_id,
                "{}OwnerRuleEngine: owners of {} {} were not added: {}",
                ruled.table,
                ruled.noun,
                self.id,
                skipped.join(", ")
            );
        }
        if added.is_empty() {
            return Ok(());
        }
        // Credited: the rules that brought an owner this run added.
        let credited: Vec<String> = matched
            .iter()
            .filter(|rule| {
                OwnerKind::ALL.into_iter().any(|kind| {
                    ids_of(rule, kind.list())
                        .iter()
                        .any(|id| added.contains(id))
                })
            })
            .map(|rule| rule_name(rule))
            .collect();
        let link = self.records.link(self.pool, self.project_id, self.id).await;
        let count = credited.len().to_string();
        let line = FeedMarkdown::template(
            &["👥 Owners were added to ", " by ", " owner ", "."],
            &[
                MarkdownArg::Markdown(&link),
                MarkdownArg::Text(&count),
                MarkdownArg::Text(rule_or_rules(credited.len())),
            ],
        );
        self.say(
            "OwnerRuleExecuted",
            line,
            matched_rules_line("Owner", &credited),
        )
        .await;
        Ok(())
    }
}
