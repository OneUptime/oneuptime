//! OneUptime AI's analysis of an issue, as one reader may read it (Node's
//! `Server/Utils/AI/DataSecurity/DataSecurityIssueAnalysisReader.ts` at `9d77202ce4e`).
//!
//! The analysis an issue keeps rests on facts from records each with readers of its own - a
//! store's access, its flows, its owners, a repository in Code, a security case - and whoever may
//! read the issue may not read all of them. So every reader gets it from here:
//!
//! - the issue itself, read with their own permissions first: one they may not read is not
//!   found;
//! - each fact's records, read with their own permissions, one read per kind of record: a fact
//!   whose records they may not read is left out;
//! - every line resting on such a fact is left out too, and said instead by what they may not
//!   read - so a person who cannot read a store's access does not see it in the owners' email.

use super::analysis::{is_project_ai_enabled, read_stored, StoredAnalysis};
use super::facts::{analysis_view_at, AnalysisView, Fact, FactBody, FactSource, PARTS};
use super::input::is_valid_uuid;
use ou_base_api::{AuthResolver, PgAuthResolver, PgAuthSettings};
use ou_db_pg::{find_table, DbError, InteractionProps, PgService};
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_workers::executors::support::ExecutorDeps;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::HashSet;
use uuid::Uuid;

/// A read the reader may not make (`isRefusal`): no permission, or a plan that does not allow it.
fn is_refusal(error: &DbError) -> bool {
    matches!(
        error,
        DbError::NotAuthorized(_)
            | DbError::NotAuthenticated(_)
            | DbError::PaymentRequired(_)
            | DbError::Forbidden(_)
    )
}

fn select_of(columns: &[&str]) -> Map<String, Value> {
    columns
        .iter()
        .map(|column| ((*column).to_string(), Value::Bool(true)))
        .collect()
}

fn id_of(row: &Map<String, Value>) -> Option<String> {
    row.get("_id")
        .and_then(ou_db_pg::relation_id::read)
        .map(|id| id.to_lowercase())
}

/// A read of one kind of record, with the reader's own permissions.
struct Read<'a> {
    service: &'a PgService,
    props: &'a InteractionProps,
    project_id: Uuid,
}

impl Read<'_> {
    /// `readableIdsOf`: the ids of the rows of `ids` the reader may read, or none when they may
    /// read none.
    async fn readable_ids(
        &self,
        what: &str,
        table: &str,
        ids: &[String],
        columns: &[&str],
    ) -> HashSet<String> {
        let ids: Vec<String> = ids
            .iter()
            .filter(|id| is_valid_uuid(id))
            .map(|id| id.to_lowercase())
            .collect();
        if ids.is_empty() {
            return HashSet::new();
        }
        let query = Map::from_iter([
            ("projectId".to_string(), json!(self.project_id.to_string())),
            (
                "_id".to_string(),
                json!({ "_type": "Includes", "value": ids }),
            ),
        ]);
        let limit = u32::try_from(ids.len()).unwrap_or(u32::MAX);
        match self.find(what, table, query, columns, limit).await {
            Some(rows) => rows.iter().filter_map(id_of).collect(),
            None => HashSet::new(),
        }
    }

    /// `canReadAny`: whether the reader may read a kind of record of the store at all.
    async fn can_read_any(
        &self,
        what: &str,
        table: &str,
        data_store_id: Uuid,
        columns: &[&str],
    ) -> bool {
        let query = Map::from_iter([
            ("projectId".to_string(), json!(self.project_id.to_string())),
            ("dataStoreId".to_string(), json!(data_store_id.to_string())),
        ]);
        self.find(what, table, query, columns, 1).await.is_some()
    }

    /// The rows the reader may read, or `None` when the read was refused or failed - a failure
    /// logged, and read as not readable: the safe answer.
    async fn find(
        &self,
        what: &str,
        table: &str,
        query: Map<String, Value>,
        columns: &[&str],
        limit: u32,
    ) -> Option<Vec<Map<String, Value>>> {
        let Some(descriptor) = find_table(table) else {
            tracing::error!("DataSecurity AI: the schema has no table {table}");
            return None;
        };
        let select = select_of(columns);
        match self
            .service
            .find_by(
                descriptor,
                query,
                Some(&select),
                None,
                0,
                limit,
                self.props,
                false,
            )
            .await
        {
            Ok(found) => Some(found.rows),
            Err(error) => {
                if !is_refusal(&error) {
                    tracing::error!("DataSecurity AI: could not read {what} for a reader of an issue's analysis: {error}");
                }
                None
            }
        }
    }
}

/// The facts of one source.
fn facts_of(facts: &[Fact], source: FactSource) -> Vec<&Fact> {
    facts
        .iter()
        .filter(|fact| fact.source() == source)
        .collect()
}

/// Every record id the facts rest on, each once.
fn all_ids_of(facts: &[&Fact]) -> Vec<String> {
    let mut ids: Vec<String> = Vec::new();
    for fact in facts {
        for id in &fact.record_ids {
            if !ids.contains(id) {
                ids.push(id.clone());
            }
        }
    }
    ids
}

/// `getReadableFactIds`: the facts of an analysis the reader may read - every record each rests
/// on read with their own permissions, one read per kind of record. The issue's own fact is
/// theirs: they read the issue to get here.
pub async fn readable_fact_ids(
    service: &PgService,
    project_id: Uuid,
    data_store_id: Option<Uuid>,
    facts: &[Fact],
    props: &InteractionProps,
) -> HashSet<String> {
    let read = Read {
        service,
        props,
        project_id,
    };
    let mut readable: HashSet<String> = HashSet::new();
    for fact in facts_of(facts, FactSource::Issue) {
        readable.insert(fact.id.clone());
    }
    let store_facts = facts_of(facts, FactSource::Store);
    let access_facts = facts_of(facts, FactSource::Access);
    let finding_facts = facts_of(facts, FactSource::Finding);
    let flow_facts = facts_of(facts, FactSource::Flow);
    let case_facts = facts_of(facts, FactSource::SecurityCase);
    let proposal_facts = facts_of(facts, FactSource::Proposal);
    let code_facts = facts_of(facts, FactSource::Code);
    let owner_facts = facts_of(facts, FactSource::Owner);
    // A copy names another store: the reader must be able to read the flow and that store.
    let copy_store_ids: Vec<String> = flow_facts
        .iter()
        .filter_map(|fact| match &fact.body {
            FactBody::Copy { other_store_id, .. } if !other_store_id.is_empty() => {
                Some(other_store_id.clone())
            }
            _ => None,
        })
        .collect();
    let mut store_ids = all_ids_of(&store_facts);
    store_ids.extend(copy_store_ids);
    let stores = read
        .readable_ids(
            "the store",
            "DataStore",
            &store_ids,
            &[
                "_id",
                "name",
                "kind",
                "environment",
                "sensitivity",
                "dataTypeIds",
                "exposure",
                "isPublicByDesign",
                "cloudTags",
                "posture",
                "estimatedRecords",
                "objectCount",
            ],
        )
        .await;
    let access = read
        .readable_ids(
            "who can reach the store",
            "DataStoreAccess",
            &all_ids_of(&access_facts),
            &[
                "_id",
                "principal",
                "principalName",
                "principalType",
                "accessLevel",
                "grantedVia",
                "isPublic",
                "isExternal",
                "isSeenInTraces",
                "lastUsedAt",
            ],
        )
        .await;
    let can_read_access = match data_store_id {
        Some(store_id) if access_facts.iter().any(|fact| fact.record_ids.is_empty()) => {
            read.can_read_any(
                "who can reach the store",
                "DataStoreAccess",
                store_id,
                &["_id", "principal", "lastUsedAt"],
            )
            .await
        }
        _ => false,
    };
    let findings = read
        .readable_ids(
            "where its data was found",
            "DataStoreFinding",
            &all_ids_of(&finding_facts),
            &["_id", "dataTypeId", "location", "locationKind"],
        )
        .await;
    let flow_ids: Vec<String> = flow_facts
        .iter()
        .filter_map(|fact| fact.record_ids.first().cloned())
        .filter(|id| !id.is_empty())
        .collect();
    let flows = read
        .readable_ids(
            "copies of its data",
            "DataSecurityFlow",
            &flow_ids,
            &["_id", "kind", "overlapPercent"],
        )
        .await;
    let cases = read
        .readable_ids(
            "its security cases",
            "SecurityCase",
            &all_ids_of(&case_facts),
            &["_id"],
        )
        .await;
    let proposals = read
        .readable_ids(
            "OneUptime AI's proposals",
            "DataSecurityAiProposal",
            &all_ids_of(&proposal_facts),
            &["_id", "kind", "status"],
        )
        .await;
    let repositories = read
        .readable_ids(
            "the code that declares the store",
            "CodeRepository",
            &all_ids_of(&code_facts),
            &["_id", "name"],
        )
        .await;
    let owner_ids = all_ids_of(&owner_facts);
    let mut owners = read
        .readable_ids(
            "the store's owners",
            "DataStoreOwnerUser",
            &owner_ids,
            &["_id", "userId"],
        )
        .await;
    owners.extend(
        read.readable_ids(
            "the store's owners",
            "DataStoreOwnerTeam",
            &owner_ids,
            &["_id", "teamId"],
        )
        .await,
    );
    let can_read_owners = match data_store_id {
        Some(store_id) if owner_facts.iter().any(|fact| fact.record_ids.is_empty()) => {
            read.can_read_any(
                "the store's owners",
                "DataStoreOwnerUser",
                store_id,
                &["_id"],
            )
            .await
                && read
                    .can_read_any(
                        "the store's owners",
                        "DataStoreOwnerTeam",
                        store_id,
                        &["_id"],
                    )
                    .await
        }
        _ => false,
    };

    let mut keep_where_all_readable =
        |of_source: &[&Fact], readable_ids: &HashSet<String>, can_read_the_stores_own: bool| {
            for fact in of_source {
                let is_readable = if fact.record_ids.is_empty() {
                    can_read_the_stores_own
                } else {
                    fact.record_ids
                        .iter()
                        .all(|id| readable_ids.contains(&id.to_lowercase()))
                };
                if is_readable {
                    readable.insert(fact.id.clone());
                }
            }
        };
    keep_where_all_readable(&store_facts, &stores, false);
    keep_where_all_readable(&access_facts, &access, can_read_access);
    keep_where_all_readable(&finding_facts, &findings, false);
    keep_where_all_readable(&case_facts, &cases, false);
    keep_where_all_readable(&proposal_facts, &proposals, false);
    keep_where_all_readable(&code_facts, &repositories, false);
    keep_where_all_readable(&owner_facts, &owners, can_read_owners);

    for fact in &flow_facts {
        let flow_id = fact.record_ids.first().map(|id| id.to_lowercase());
        let other_store_id = fact.record_ids.get(1).map(|id| id.to_lowercase());
        let is_readable = flow_id
            .as_ref()
            .is_some_and(|flow_id| !flow_id.is_empty() && flows.contains(flow_id))
            && other_store_id
                .as_ref()
                .is_none_or(|store_id| store_id.is_empty() || stores.contains(store_id));
        if is_readable {
            readable.insert(fact.id.clone());
        }
    }
    readable
}

/// The data stores among `store_ids` that the reader of `props` may read.
pub async fn readable_data_stores(
    service: &PgService,
    project_id: Uuid,
    store_ids: &[Uuid],
    props: &InteractionProps,
) -> HashSet<Uuid> {
    let read = Read {
        service,
        props,
        project_id,
    };
    let ids: Vec<String> = store_ids.iter().map(Uuid::to_string).collect();
    read.readable_ids("data stores", "DataStore", &ids, &["_id"])
        .await
        .into_iter()
        .filter_map(|id| Uuid::parse_str(&id).ok())
        .collect()
}

/// `readIssue`: the issue's store, the issue read with the reader's own permissions - `None` for
/// one they may not read, which is not found to them.
pub async fn read_issue(
    service: &PgService,
    project_id: Uuid,
    issue_id: Uuid,
    props: &InteractionProps,
) -> Option<Option<Uuid>> {
    let read = Read {
        service,
        props,
        project_id,
    };
    let query = Map::from_iter([
        ("_id".to_string(), json!(issue_id.to_string())),
        ("projectId".to_string(), json!(project_id.to_string())),
    ]);
    let rows = read
        .find(
            "the issue",
            "DataSecurityIssue",
            query,
            &["_id", "dataStoreId"],
            1,
        )
        .await?;
    let row = rows.first()?;
    id_of(row)?;
    Some(
        row.get("dataStoreId")
            .and_then(ou_db_pg::relation_id::read)
            .and_then(|id| Uuid::parse_str(&id).ok()),
    )
}

/// `DataSecurityIssueAnalysisReader.read`: the analysis of an issue as the reader may read it, or
/// `None` when the issue keeps none or the project's AI is off. An issue the reader may not read
/// returns `DbError::NotFound("Issue not found.")`.
pub async fn read(
    service: &PgService,
    pool: &PgPool,
    project_id: Uuid,
    issue_id: Uuid,
    props: &InteractionProps,
) -> Result<Option<AnalysisView>, DbError> {
    let data_store_id = read_issue(service, project_id, issue_id, props)
        .await
        .ok_or_else(|| DbError::NotFound("Issue not found.".to_string()))?;
    if !is_project_ai_enabled(pool, project_id)
        .await
        .map_err(|error| DbError::Database(error.to_string()))?
    {
        return Ok(None);
    }
    let stored = read_stored(pool, project_id, issue_id)
        .await
        .map_err(|error| DbError::Database(error.to_string()))?;
    match stored {
        Some(stored) => Ok(Some(
            view_for(service, project_id, data_store_id, &stored, props).await,
        )),
        None => Ok(None),
    }
}

/// `viewFor`: a kept analysis as the reader may read it.
pub async fn view_for(
    service: &PgService,
    project_id: Uuid,
    data_store_id: Option<Uuid>,
    stored: &StoredAnalysis,
    props: &InteractionProps,
) -> AnalysisView {
    let readable = readable_fact_ids(
        service,
        project_id,
        data_store_id,
        &stored.record.facts,
        props,
    )
    .await;
    analysis_view_at(&stored.record, &readable, stored.analyzed_at)
}

/// `DataSecurityIssueAnalysisReader.toMarkdown`: the analysis as Markdown for `/explain`.
pub fn to_markdown(view: &AnalysisView) -> String {
    let mut parts: Vec<MarkdownText> = vec![FeedMarkdown::template(
        &["**OneUptime AI's verdict: ", ".**"],
        &[MarkdownArg::Text(view.verdict.title())],
    )];
    for part in PARTS {
        let title = part.title();
        if let Some(line) = view.lines.get(&part) {
            parts.push(FeedMarkdown::template(
                &["**", ":** ", ""],
                &[MarkdownArg::Text(title), MarkdownArg::Text(&line.text)],
            ));
        } else if let Some(hidden) = view.hidden_lines.get(&part).filter(|h| !h.is_empty()) {
            let source_args: Vec<MarkdownArg<'_>> = hidden
                .iter()
                .map(|source| MarkdownArg::Text(source.hidden_title()))
                .collect();
            let sources = FeedMarkdown::join(&source_args, ", ");
            parts.push(FeedMarkdown::template(
                &[
                    "**",
                    ":** hidden, because it rests on what you may not read: ",
                    ".",
                ],
                &[MarkdownArg::Text(title), MarkdownArg::Markdown(&sources)],
            ));
        }
    }
    let part_args: Vec<MarkdownArg<'_>> = parts.iter().map(MarkdownArg::Markdown).collect();
    FeedMarkdown::join(&part_args, "\n\n").as_str().to_string()
}

/// `WorkspaceActionAuthorization.getProjectMemberProps`: what a person may do in the project
/// now, or `None` when they are no member of it (or may not act in it at all).
pub async fn member_props(
    deps: &ExecutorDeps,
    project_id: Uuid,
    user_id: Uuid,
) -> Option<InteractionProps> {
    let resolver = PgAuthResolver::with_signing_key(
        deps.pool.clone(),
        PgAuthSettings {
            billing_enabled: deps.billing_enabled,
            subscription_plans: crate::state::subscription_plans_from_env(&deps.env),
            enterprise_edition: deps.is_enterprise_edition,
            ..PgAuthSettings::default()
        },
        String::new(),
    );
    let auth: &dyn AuthResolver = &resolver;
    match ou_notifications::chat_members::member_props(&deps.pool, Some(auth), project_id, user_id)
        .await
    {
        Ok(props) => Some(props),
        Err(refusal) => {
            tracing::debug!(
                "DataSecurity AI: the owners' email of project {project_id} names no analysis to user {user_id}: {refusal:?}"
            );
            None
        }
    }
}
