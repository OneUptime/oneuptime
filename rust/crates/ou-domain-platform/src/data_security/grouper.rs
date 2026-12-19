//! Grouping a project's issues by what made them (Node's
//! `Server/Utils/DataSecurity/DataSecurityIssueGrouper.ts` and `DataSecurityStoreCreators.ts` at
//! `9d77202ce4e`), queued by every evaluation, a little after it: a group forms as its issues
//! open, takes in new ones and counts them as they resolve.
//!
//! 1. The project's open issues of the checks one mistake can fail on many stores at once, with
//!    the group each is in, and their stores - what their tags say made them and, for a store
//!    whose tags say nothing, the identity that created it, where the cloud's change log names it.
//! 2. The groups those facts make ([`super::grouping`]), each made or brought up to date, and each
//!    issue's group written; an open issue that no longer shares its group's fact leaves it. A
//!    resolved issue keeps its group, so the group says how many are fixed; a group whose last open
//!    issue resolved says when, and is open again if one reopens.
//! 3. A group nothing holds any more - fewer than two issues of any status, and no fix of its own -
//!    is deleted; what OneUptime AI proposed for one with no open issue left, and still waits,
//!    expires.
//!
//! OneUptime AI names each open group after it ([`super::ai::group_naming`], run by
//! [`super::ai::executor`]'s `DataSecurity:GroupIssues`). Node also looked for the code that
//! declares a group's stores in the project's repositories, and had OneUptime AI propose each
//! group's fix: nothing here does yet (`DataSecurity:GroupIssues` in `ou_workers::not_ported`). A
//! group keeps the code a Node server found for it.

use super::feed::{write_issue_line, IssueLine, GRAY_500};
use super::grouping::{
    cause_tags, creator_identity, distinct_ids, group_issues, managed_as_code, stack_name,
    GroupDraft, GroupFacts, GroupIssue, GroupStore, Tags, CREATE_OPERATIONS, GROUP_CHECK_IDS,
    MIN_ISSUES_PER_GROUP,
};
use super::reconciler::status;
use chrono::{DateTime, SecondsFormat, Utc};
use ou_database_agent::js::js_trim;
use ou_db_ch::{to_array_text, ChParamType, ClickHouseClient, QuerySettings, Statement};
use ou_db_pg::{find_table, DeleteBy, InteractionProps, PgService, UpdateBy};
use ou_schema_ir::PgTableDescriptor;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use uuid::Uuid;

/// The most open issues one run groups; the rest wait for the next.
const MAX_OPEN_ISSUES_GROUPED: i64 = 20_000;
/// The most groups of one project read at once.
const MAX_GROUPS_READ: i64 = 5_000;
/// The most issues one statement moves.
const ISSUE_PAGE_SIZE: usize = 1_000;
/// The most stores one read of the change log asks about.
const MAX_STORES_PER_CREATOR_READ: usize = 500;
/// The most issues a group's proposal is said to have expired on.
const MAX_TIMELINE_ISSUES: usize = 200;
/// When a group's code was looked up, kept with its facts.
const CODE_LOOKED_UP_AT_KEY: &str = "codeLookedUpAt";

/// What one grouping did (`IssueGroupingOutcome`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GroupingOutcome {
    /// Groups with open issues after it.
    pub open_groups: usize,
    /// Their ids (`openGroupIds`): what OneUptime AI names.
    pub open_group_ids: Vec<Uuid>,
    /// Groups made.
    pub created: usize,
    /// Groups whose facts changed.
    pub updated: usize,
    /// Groups nothing holds any more.
    pub deleted: usize,
    /// Issues that joined a group, or left one.
    pub issues_moved: usize,
}

/// A group as it is kept.
#[derive(Debug, Clone)]
struct Group {
    id: Uuid,
    group_key: String,
    cause: String,
    facts: Option<Value>,
    issue_count: i32,
    open_issue_count: i32,
    fixed_at: Option<DateTime<Utc>>,
    code_task_id: Option<Uuid>,
}

impl<'r> sqlx::FromRow<'r, sqlx::postgres::PgRow> for Group {
    fn from_row(row: &'r sqlx::postgres::PgRow) -> Result<Self, sqlx::Error> {
        use sqlx::Row as _;
        Ok(Self {
            id: row.try_get("_id")?,
            group_key: row.try_get("groupKey")?,
            cause: row.try_get("cause")?,
            facts: row.try_get("facts")?,
            issue_count: row.try_get("issueCount")?,
            open_issue_count: row.try_get("openIssueCount")?,
            fixed_at: row.try_get("fixedAt")?,
            code_task_id: row.try_get("codeTaskId")?,
        })
    }
}

/// A store whose creator the change log is asked about.
#[derive(Debug, Clone)]
struct Uncredited {
    id: String,
    cloud_resource_id: Option<String>,
    provider_resource_id: Option<String>,
}

/// Where grouping reads and writes.
#[derive(Debug, Clone, Copy)]
pub struct Grouper<'a> {
    /// The records' service, hooks and all.
    pub service: &'a PgService,
    /// The primary database.
    pub pool: &'a PgPool,
    /// The telemetry database, whose change log names who created a store.
    pub clickhouse: Option<&'a ClickHouseClient>,
}

fn table(name: &str) -> Result<&'static PgTableDescriptor, String> {
    find_table(name).ok_or_else(|| format!("the {name} table is unknown"))
}

fn object(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        _ => Map::new(),
    }
}

fn iso(at: DateTime<Utc>) -> Value {
    json!(at.to_rfc3339_opts(SecondsFormat::Millis, true))
}

fn failed(error: sqlx::Error) -> String {
    error.to_string()
}

impl Grouper<'_> {
    /// `groupProject`.
    pub async fn group_project(
        &self,
        project_id: Uuid,
        now: DateTime<Utc>,
    ) -> Result<GroupingOutcome, String> {
        let mut outcome = GroupingOutcome::default();
        let mut groups: BTreeMap<Uuid, Group> = self
            .read_groups(project_id)
            .await
            .map_err(failed)?
            .into_iter()
            .map(|group| (group.id, group))
            .collect();
        let issues = self.read_open_issues(project_id).await.map_err(failed)?;
        let stores = self
            .read_stores(project_id, &issues)
            .await
            .map_err(failed)?;
        let grouped: Vec<GroupIssue> = issues
            .iter()
            .map(|(id, check_id, store_id, group_id)| GroupIssue {
                id: id.to_string(),
                check_id: check_id.clone(),
                data_store_id: store_id.to_string(),
                group_key: group_id
                    .and_then(|id| groups.get(&id))
                    .map(|group| group.group_key.clone()),
            })
            .collect();
        let drafts = group_issues(&grouped, &stores);
        let by_key: HashMap<String, Uuid> = groups
            .values()
            .map(|group| (group.group_key.clone(), group.id))
            .collect();
        // Each group kept: made, or its facts brought up to date.
        let mut touched: BTreeSet<Uuid> = BTreeSet::new();
        let mut target: HashMap<&str, Uuid> = HashMap::new();
        for draft in &drafts {
            let existing = by_key.get(&draft.key).and_then(|id| groups.get(id));
            let group_id = match existing {
                Some(group) => {
                    outcome.updated += usize::from(self.bring_up_to_date(group, draft).await?);
                    group.id
                }
                None => {
                    let group = self.create(project_id, draft, now).await?;
                    let id = group.id;
                    groups.insert(id, group);
                    outcome.created += 1;
                    id
                }
            };
            touched.insert(group_id);
            target.extend(draft.issue_ids.iter().map(|id| (id.as_str(), group_id)));
        }
        // Each issue to the group it ended up in; one that left its group, out of it.
        let mut moves: BTreeMap<Option<Uuid>, Vec<Uuid>> = BTreeMap::new();
        for (issue_id, _, _, before) in &issues {
            let after = target.get(issue_id.to_string().as_str()).copied();
            if *before != after {
                moves.entry(after).or_default().push(*issue_id);
                touched.extend(before.iter().chain(&after));
            }
        }
        for (group_id, issue_ids) in &moves {
            for batch in issue_ids.chunks(ISSUE_PAGE_SIZE) {
                self.move_issues(project_id, *group_id, batch).await?;
                outcome.issues_moved += batch.len();
            }
        }
        // A group that had open issues before is counted again: its last may have resolved.
        touched.extend(
            groups
                .values()
                .filter(|group| group.open_issue_count > 0)
                .map(|group| group.id),
        );
        let counts = self.count(project_id, &touched).await.map_err(failed)?;
        for group in touched.iter().filter_map(|id| groups.get(id)) {
            let (all, open) = counts.get(&group.id).copied().unwrap_or((0, 0));
            if usize::try_from(all).unwrap_or(0) < MIN_ISSUES_PER_GROUP
                && group.code_task_id.is_none()
            {
                self.delete(project_id, group.id).await?;
                outcome.deleted += 1;
                continue;
            }
            self.keep_counts(group, (all, open), now).await?;
            if open > 0 {
                outcome.open_groups += 1;
                outcome.open_group_ids.push(group.id);
            } else if group.open_issue_count > 0 {
                // What still waited is no longer needed, and each issue it was for says so.
                if let Err(error) = self.expire_proposals(project_id, group.id, now).await {
                    tracing::error!("DataSecurity AI: could not settle what group {}'s fix still waited for: {error}", group.id);
                }
            }
        }
        Ok(outcome)
    }

    async fn read_groups(&self, project_id: Uuid) -> Result<Vec<Group>, sqlx::Error> {
        sqlx::query_as(
            r#"SELECT "_id", "groupKey", "cause", "facts", "issueCount", "openIssueCount",
                      "fixedAt", "codeTaskId"
               FROM "DataSecurityIssueGroup"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
               ORDER BY "createdAt" DESC LIMIT $2"#,
        )
        .bind(project_id)
        .bind(MAX_GROUPS_READ)
        .fetch_all(self.pool)
        .await
    }

    /// Each open issue one mistake can have made: itself, its check, its store and its group. An
    /// archived store's is no group's.
    async fn read_open_issues(
        &self,
        project_id: Uuid,
    ) -> Result<Vec<(Uuid, String, Uuid, Option<Uuid>)>, sqlx::Error> {
        sqlx::query_as(
            r#"SELECT issue."_id", issue."checkId", issue."dataStoreId",
                      issue."dataSecurityIssueGroupId"
               FROM "DataSecurityIssue" issue
               WHERE issue."projectId" = $1 AND issue."status" = $2 AND issue."checkId" = ANY($3)
                 AND issue."deletedAt" IS NULL
               ORDER BY issue."createdAt" ASC, issue."_id" LIMIT $4"#,
        )
        .bind(project_id)
        .bind(status::OPEN)
        .bind(GROUP_CHECK_IDS.map(str::to_string).to_vec())
        .bind(MAX_OPEN_ISSUES_GROUPED)
        .fetch_all(self.pool)
        .await
    }

    /// The stores of those issues as grouping reads them, with the identity that created each
    /// whose tags name nothing that made it.
    async fn read_stores(
        &self,
        project_id: Uuid,
        issues: &[(Uuid, String, Uuid, Option<Uuid>)],
    ) -> Result<Vec<GroupStore>, sqlx::Error> {
        let ids: Vec<Uuid> = issues
            .iter()
            .map(|(_, _, store, _)| *store)
            .collect::<HashSet<Uuid>>()
            .into_iter()
            .collect();
        struct Row {
            id: Uuid,
            name: Option<String>,
            kind: Option<String>,
            provider: Option<String>,
            region: Option<String>,
            account_number: Option<String>,
            tags: Option<Value>,
            provider_resource_id: Option<String>,
            cloud_resource_id: Option<Uuid>,
        }

        impl<'r> sqlx::FromRow<'r, sqlx::postgres::PgRow> for Row {
            fn from_row(row: &'r sqlx::postgres::PgRow) -> Result<Self, sqlx::Error> {
                use sqlx::Row as _;
                Ok(Self {
                    id: row.try_get("_id")?,
                    name: row.try_get("name")?,
                    kind: row.try_get("kind")?,
                    provider: row.try_get("provider")?,
                    region: row.try_get("region")?,
                    account_number: row.try_get("cloudAccountNumber")?,
                    tags: row.try_get("cloudTags")?,
                    provider_resource_id: row.try_get("providerResourceId")?,
                    cloud_resource_id: row.try_get("cloudResourceId")?,
                })
            }
        }
        let rows: Vec<Row> = sqlx::query_as(
            r#"SELECT "_id", "name", "kind", "provider", "region", "cloudAccountNumber", "cloudTags",
                      "providerResourceId", "cloudResourceId"
               FROM "DataStore"
               WHERE "projectId" = $1 AND "_id" = ANY($2) AND "isArchived" = false
                 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(&ids)
        .fetch_all(self.pool)
        .await?;
        let some = |text: Option<String>| text.filter(|text| !text.is_empty());
        let mut uncredited = Vec::new();
        let mut stores: Vec<GroupStore> = rows
            .into_iter()
            .map(|row| {
                let tags: Tags = row
                    .tags
                    .as_ref()
                    .and_then(Value::as_object)
                    .into_iter()
                    .flatten()
                    .filter_map(|(key, value)| Some((key.clone(), value.as_str()?.to_string())))
                    .collect();
                let id = row.id.to_string();
                if stack_name(&tags).is_none() && cause_tags(&tags).is_empty() {
                    uncredited.push(Uncredited {
                        id: id.clone(),
                        cloud_resource_id: row.cloud_resource_id.map(|id| id.to_string()),
                        provider_resource_id: some(row.provider_resource_id),
                    });
                }
                GroupStore {
                    id,
                    name: row.name.unwrap_or_default(),
                    kind: some(row.kind),
                    provider: some(row.provider),
                    region: some(row.region),
                    account_number: some(row.account_number),
                    managed_as_code: managed_as_code(&tags),
                    tags,
                    creator: None,
                }
            })
            .collect();
        let creators = self.read_creators(project_id, &uncredited).await;
        for store in &mut stores {
            store.creator = creators.get(&store.id).cloned();
        }
        Ok(stores)
    }

    /// `DataSecurityStoreCreators.read`: the identity that created each store the change log names
    /// a creator of. A log that cannot be read names nobody.
    async fn read_creators(
        &self,
        project_id: Uuid,
        stores: &[Uncredited],
    ) -> HashMap<String, String> {
        let mut creators = HashMap::new();
        let Some(clickhouse) = self.clickhouse else {
            return creators;
        };
        for batch in stores.chunks(MAX_STORES_PER_CREATOR_READ) {
            let Some(statement) = creators_statement(project_id, batch) else {
                continue;
            };
            match clickhouse
                .query_statement_json_values(&statement, &QuerySettings::background())
                .await
            {
                Ok(rows) => creators.extend(match_creators(batch, &rows)),
                Err(error) => tracing::debug!("DataSecurity grouping: could not read who created the stores of project {project_id}: {error}"),
            }
        }
        creators
    }

    async fn create(
        &self,
        project_id: Uuid,
        draft: &GroupDraft,
        now: DateTime<Utc>,
    ) -> Result<Group, String> {
        let count = i32::try_from(draft.issue_ids.len()).unwrap_or(i32::MAX);
        let facts = Value::Object(draft.facts.to_json());
        let row = object(json!({
            "projectId": project_id.to_string(),
            "groupKey": draft.key,
            "checkId": draft.check_id,
            "cause": draft.facts.cause.as_str(),
            "facts": facts,
            "issueCount": count,
            "openIssueCount": count,
            "groupedAt": iso(now),
        }));
        let created = self
            .service
            .create(
                table("DataSecurityIssueGroup")?,
                row,
                &InteractionProps::root(),
                Vec::new(),
            )
            .await
            .map_err(|error| error.to_string())?;
        let id = created
            .record
            .get("_id")
            .and_then(ou_db_pg::relation_id::read)
            .and_then(|id| Uuid::parse_str(&id).ok())
            .ok_or("a group was made without an id")?;
        Ok(Group {
            id,
            group_key: draft.key.clone(),
            cause: draft.facts.cause.as_str().to_string(),
            facts: Some(facts),
            issue_count: count,
            open_issue_count: count,
            fixed_at: None,
            code_task_id: None,
        })
    }

    /// A group's facts as its stores make them now - with the code a Node server found for it,
    /// which nothing here looks for - written when they changed. Whether they did.
    async fn bring_up_to_date(&self, group: &Group, draft: &GroupDraft) -> Result<bool, String> {
        let stored = GroupFacts::read(group.facts.as_ref());
        let code = stored.as_ref().and_then(|facts| facts.code.clone());
        let facts = draft.facts.clone().with_declared_code(code);
        if group.cause == facts.cause.as_str() && stored.as_ref() == Some(&facts) {
            return Ok(false);
        }
        let mut kept = facts.to_json();
        if let Some(at) = group
            .facts
            .as_ref()
            .and_then(|facts| facts.get(CODE_LOOKED_UP_AT_KEY))
        {
            kept.insert(CODE_LOOKED_UP_AT_KEY.to_string(), at.clone());
        }
        let data = json!({ "cause": facts.cause.as_str(), "facts": kept });
        self.update(group.id, data).await?;
        Ok(true)
    }

    async fn update(&self, group_id: Uuid, data: Value) -> Result<(), String> {
        self.service
            .update_one_by_id(
                table("DataSecurityIssueGroup")?,
                group_id,
                object(data),
                None,
                &InteractionProps::root(),
            )
            .await
            .map(drop)
            .map_err(|error| error.to_string())
    }

    async fn move_issues(
        &self,
        project_id: Uuid,
        group_id: Option<Uuid>,
        issue_ids: &[Uuid],
    ) -> Result<(), String> {
        let ids: Vec<String> = issue_ids.iter().map(Uuid::to_string).collect();
        let mut update = UpdateBy::new(
            object(json!({
                "_id": { "_type": "Includes", "value": ids },
                "projectId": project_id.to_string(),
            })),
            object(json!({
                "dataSecurityIssueGroupId": group_id.map(|id| id.to_string()),
            })),
            InteractionProps::root(),
        );
        update.limit = u32::try_from(issue_ids.len()).unwrap_or(u32::MAX);
        self.service
            .update_by(table("DataSecurityIssue")?, update)
            .await
            .map(drop)
            .map_err(|error| error.to_string())
    }

    /// How many issues each group holds: of any status, and open.
    async fn count(
        &self,
        project_id: Uuid,
        groups: &BTreeSet<Uuid>,
    ) -> Result<HashMap<Uuid, (i64, i64)>, sqlx::Error> {
        let ids: Vec<Uuid> = groups.iter().copied().collect();
        let rows: Vec<(Uuid, i64, i64)> = sqlx::query_as(
            r#"SELECT "dataSecurityIssueGroupId", COUNT(*),
                      COUNT(*) FILTER (WHERE "status" = $3)
               FROM "DataSecurityIssue"
               WHERE "projectId" = $1 AND "dataSecurityIssueGroupId" = ANY($2)
                 AND "deletedAt" IS NULL
               GROUP BY "dataSecurityIssueGroupId""#,
        )
        .bind(project_id)
        .bind(&ids)
        .bind(status::OPEN)
        .fetch_all(self.pool)
        .await?;
        Ok(rows
            .into_iter()
            .map(|(id, all, open)| (id, (all, open)))
            .collect())
    }

    async fn keep_counts(
        &self,
        group: &Group,
        (all, open): (i64, i64),
        now: DateTime<Utc>,
    ) -> Result<(), String> {
        let fixed_at = (open == 0).then(|| group.fixed_at.unwrap_or(now));
        let mut changes = object(json!({ "groupedAt": iso(now) }));
        if i64::from(group.issue_count) != all {
            changes.insert("issueCount".to_string(), json!(all));
        }
        if i64::from(group.open_issue_count) != open {
            changes.insert("openIssueCount".to_string(), json!(open));
        }
        if group.fixed_at != fixed_at {
            changes.insert("fixedAt".to_string(), fixed_at.map_or(Value::Null, iso));
        }
        self.update(group.id, Value::Object(changes)).await
    }

    /// A group nothing holds any more: its last issue leaves it, and it goes.
    async fn delete(&self, project_id: Uuid, group_id: Uuid) -> Result<(), String> {
        let left: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT "_id" FROM "DataSecurityIssue"
               WHERE "projectId" = $1 AND "dataSecurityIssueGroupId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(group_id)
        .fetch_all(self.pool)
        .await
        .map_err(failed)?;
        if !left.is_empty() {
            self.move_issues(project_id, None, &left).await?;
        }
        self.service
            .hard_delete_by(
                table("DataSecurityIssueGroup")?,
                DeleteBy::by_id(group_id, InteractionProps::root()),
            )
            .await
            .map(drop)
            .map_err(|error| error.to_string())
    }

    /// `expireWaitingForGroup`, of a group with no open issue left: each proposal that still waits
    /// expires - claimed one by one, so a person's approval at the same moment wins or loses whole
    /// - and each issue it was for says so.
    async fn expire_proposals(
        &self,
        project_id: Uuid,
        group_id: Uuid,
        now: DateTime<Utc>,
    ) -> Result<(), sqlx::Error> {
        let expired: Vec<Option<Value>> = sqlx::query_scalar(
            r#"UPDATE "DataSecurityAiProposal" SET "status" = 'Expired', "expiredAt" = $3
               WHERE "projectId" = $1 AND "dataSecurityIssueGroupId" = $2
                 AND "status" = 'Proposed' AND "deletedAt" IS NULL
               RETURNING "plan""#,
        )
        .bind(project_id)
        .bind(group_id)
        .bind(now)
        .fetch_all(self.pool)
        .await?;
        for plan in expired {
            let ids = |key: &str| -> Vec<Uuid> {
                let listed = plan
                    .as_ref()
                    .and_then(|plan| plan.get(key))
                    .and_then(Value::as_array);
                distinct_ids(
                    listed
                        .into_iter()
                        .flatten()
                        .filter_map(|id| Some(id.as_str()?.to_lowercase())),
                )
                .iter()
                .filter_map(|id| Uuid::parse_str(id).ok())
                .collect()
            };
            let mut issue_ids = ids("issueIds");
            if issue_ids.is_empty() {
                // One from before it listed them: the group's issues on the stores it lists.
                issue_ids = sqlx::query_scalar(
                    r#"SELECT "_id" FROM "DataSecurityIssue"
                       WHERE "projectId" = $1 AND "dataSecurityIssueGroupId" = $2
                         AND "dataStoreId" = ANY($3) AND "deletedAt" IS NULL"#,
                )
                .bind(project_id)
                .bind(group_id)
                .bind(ids("storeIds"))
                .fetch_all(self.pool)
                .await?;
            }
            if issue_ids.len() > MAX_TIMELINE_ISSUES {
                continue;
            }
            for issue_id in issue_ids {
                let line = IssueLine {
                    event_type: "AiProposalExpired",
                    color: GRAY_500,
                    markdown: "OneUptime AI's proposal to fix this issue's cause expired: it is no longer needed.",
                };
                write_issue_line(self.service, project_id, issue_id, line, None).await;
            }
        }
        Ok(())
    }
}

/// What follows the last `/` or `:` of a provider's id.
fn last_segment(id: &str) -> &str {
    js_trim(id.rsplit(['/', ':']).next().unwrap_or_default())
}

/// `buildStatement`: the first identity the change log names for a create of each store - its
/// Cloud Resource's, and its id at the provider's, whole or by its last segment.
fn creators_statement(project_id: Uuid, stores: &[Uncredited]) -> Option<Statement> {
    let resources: Vec<String> = stores
        .iter()
        .filter_map(|store| store.cloud_resource_id.clone())
        .collect();
    let providers = distinct_ids(stores.iter().flat_map(|store| {
        let id = js_trim(store.provider_resource_id.as_deref().unwrap_or_default());
        [id.to_string(), last_segment(id).to_string()]
            .into_iter()
            .filter(|id| !id.is_empty())
    }));
    if resources.is_empty() && providers.is_empty() {
        return None;
    }
    let most = (resources.len() + providers.len()) * 2;
    let mut sql = Statement::from_sql(
        "SELECT attributes['oneuptime.resource.id'] AS cloudResourceId, \
         attributes['cloud.resource_id'] AS providerResourceId, \
         argMin(attributes['oneuptime.cloud.actor'], time) AS creator \
         FROM ChangeEventV1 WHERE projectId = ",
    );
    sql.push_param(ChParamType::String, project_id.to_string());
    sql.push_sql(
        " AND attributes['oneuptime.change.source'] = 'cloud' \
         AND attributes['oneuptime.cloud.operation'] IN ",
    );
    sql.push_param(
        ChParamType::ArrayString,
        to_array_text(&CREATE_OPERATIONS.map(str::to_string)),
    );
    sql.push_sql(" AND attributes['oneuptime.cloud.actor'] != '' AND (attributes['oneuptime.resource.id'] IN ");
    sql.push_param(ChParamType::ArrayString, to_array_text(&resources));
    sql.push_sql(" OR attributes['cloud.resource_id'] IN ");
    sql.push_param(ChParamType::ArrayString, to_array_text(&providers));
    sql.push_sql(&format!(
        ") AND retentionDate >= now() GROUP BY cloudResourceId, providerResourceId LIMIT {most}"
    ));
    Some(sql)
}

/// `matchRows`: each store's creator - by its Cloud Resource's row first, else its id at the
/// provider, whole or by its last segment - never a row two stores could both be.
fn match_creators(stores: &[Uncredited], rows: &[Value]) -> HashMap<String, String> {
    let (mut by_resource, mut by_provider) = (HashMap::new(), HashMap::new());
    for row in rows {
        let text = |key: &str| js_trim(row.get(key).and_then(Value::as_str).unwrap_or_default());
        let Some(creator) = creator_identity(text("creator")) else {
            continue;
        };
        let (resource, provider) = (text("cloudResourceId"), text("providerResourceId"));
        if !resource.is_empty() {
            by_resource
                .entry(resource.to_lowercase())
                .or_insert_with(|| creator.clone());
        }
        if !provider.is_empty() {
            by_provider.entry(provider.to_string()).or_insert(creator);
        }
    }
    let provider_id = |store: &Uncredited| store.provider_resource_id.clone().unwrap_or_default();
    let mut named: HashMap<String, usize> = HashMap::new();
    for store in stores {
        *named
            .entry(last_segment(&provider_id(store)).to_string())
            .or_default() += 1;
    }
    stores
        .iter()
        .filter_map(|store| {
            let id = provider_id(store);
            let segment = last_segment(&id);
            let creator = store
                .cloud_resource_id
                .as_deref()
                .and_then(|id| by_resource.get(&id.to_lowercase()))
                .or_else(|| by_provider.get(js_trim(&id)))
                .or_else(|| {
                    by_provider
                        .get(segment)
                        .filter(|_| !segment.is_empty() && named.get(segment) == Some(&1))
                })?;
            Some((store.id.clone(), creator.clone()))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store(id: &str, resource: Option<&str>, provider: Option<&str>) -> Uncredited {
        Uncredited {
            id: id.to_string(),
            cloud_resource_id: resource.map(str::to_string),
            provider_resource_id: provider.map(str::to_string),
        }
    }

    #[test]
    fn a_store_is_credited_to_the_row_that_can_only_be_its() {
        let stores = [
            store("a", Some("R1"), Some("arn:aws:s3:::one")),
            store("b", None, Some("arn:aws:s3:::two")),
            store("c", None, Some("arn:aws:rds:eu-west-1:1:db:same")),
            store("d", None, Some("arn:aws:rds:us-east-1:1:db:same")),
        ];
        let row = |resource: &str, provider: &str, creator: &str| json!({ "cloudResourceId": resource, "providerResourceId": provider, "creator": creator });
        let creators = match_creators(
            &stores,
            &[
                row("r1", "", "arn:aws:sts::1:assumed-role/ci/x"),
                row("", "two", "alice@example.com"),
                row("", "same", "bob@example.com"),
                row("", "", "nobody"),
            ],
        );
        assert_eq!(creators.get("a").map(String::as_str), Some("role/ci"));
        assert_eq!(
            creators.get("b").map(String::as_str),
            Some("alice@example.com")
        );
        // "same" names two stores, so it names neither.
        assert_eq!((creators.get("c"), creators.get("d")), (None, None));
        assert!(creators_statement(Uuid::nil(), &[store("x", None, None)]).is_none());
    }
}
