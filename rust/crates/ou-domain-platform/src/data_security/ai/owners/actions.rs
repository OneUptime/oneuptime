//! What approving and undoing an owners proposal makes (the `apply` and `undo` of Node's
//! `Server/Utils/AI/DataSecurity/Actions/SetStoreOwnersAction.ts` and `CreateOwnerRuleAction.ts`
//! at `9d77202ce4e`).
//!
//! - A store's owners: added as the person who approved, with their own permission to add a
//!   store's owners - the owners OneUptime AI proposed, or those the person picked instead - and
//!   told as any owner is. The store's own check decides whether it worked: it is checked again.
//!   Undo removes exactly the owners it added.
//! - An owner rule: made as the person, with their permission to create owner rules; run on every
//!   store it matches now, adding its owners as the same person, each store's timeline saying where
//!   they came from; and matched to every store found from now on. Undo deletes the rule and the
//!   owners it added when it was approved; owners it added later stay.

use super::proposal::{list_owner_names, NamedOwner, OwnerKind, OwnerRef, OwnersPlan, RulePlan};
use super::rules::stores_matching_rule;
use super::writes::{
    add_owners, add_owners_refusal, holds_any_of, name_owners, owners_refusal, read_owner_changes,
    read_owner_rows, remove_owners, remove_owners_as_one_uptime, remove_owners_refusal, OwnerRow,
};
use crate::data_security::feed::{DATA_STORE_FEED, GREEN_500};
use crate::data_security::jobs::queue_evaluation;
use ou_db_pg::{find_table, DbError, DeleteBy, InteractionProps, PgService};
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_model_hooks::feed::{create_feed_item, FeedItem};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

/// What a change made (`DataSecurityAiChangeMade`).
#[derive(Debug, Clone, PartialEq)]
pub struct ChangeMade {
    /// What Undo reads to take it back.
    pub result: Value,
    /// What the timelines say it did.
    pub summary_markdown: String,
}

/// Where the change is made from: the server's records and the person who approved.
#[derive(Debug, Clone, Copy)]
pub struct Maker<'a> {
    /// The records' service, hooks and all.
    pub service: &'a PgService,
    /// The database.
    pub pool: &'a PgPool,
    /// The project.
    pub project_id: Uuid,
    /// The person, with their own permissions.
    pub props: &'a InteractionProps,
    /// The person's id.
    pub user_id: &'a str,
}

/// A refusal in the person's words: what a change cannot do, and nothing changed.
fn bad(message: impl Into<String>) -> DbError {
    DbError::BadData(message.into())
}

fn db(error: sqlx::Error) -> DbError {
    DbError::Database(error.to_string())
}

/// `assertOwnersCanBeAdded`: the owners, refused in words where they cannot be added.
async fn assert_owners_can_be_added(
    maker: &Maker<'_>,
    owners: &[NamedOwner],
) -> Result<(), DbError> {
    match owners_refusal(maker.pool, maker.project_id, owners)
        .await
        .map_err(db)?
    {
        Some(refusal) => Err(bad(refusal)),
        None => Ok(()),
    }
}

/// `SetStoreOwnersAction.getApproveRefusal`: why this person may not approve the store's owners -
/// those proposed, or those picked instead.
pub fn store_owners_approve_refusal(
    props: &InteractionProps,
    plan: Option<&Value>,
    changes: Option<&[OwnerRef]>,
) -> Option<String> {
    let kinds: Vec<OwnerKind> = match changes {
        Some(owners) => owners.iter().map(|owner| owner.kind).collect(),
        None => OwnersPlan::read(plan)
            .map(|plan| plan.owners.iter().map(|owner| owner.kind).collect())
            .unwrap_or_default(),
    };
    add_owners_refusal(props, &kinds)
}

/// `SetStoreOwnersAction.readChanges`: the owners the person picked, each able to be added.
pub async fn read_store_owner_changes(
    maker: &Maker<'_>,
    changes: &Value,
) -> Result<Vec<OwnerRef>, DbError> {
    let owners = read_owner_changes(changes).map_err(bad)?;
    let named = name_owners(maker.service, maker.pool, maker.project_id, &owners)
        .await
        .map_err(db)?;
    assert_owners_can_be_added(maker, &named).await?;
    Ok(owners)
}

/// `SetStoreOwnersAction.apply`: the owners added, as the person - those proposed, or those
/// picked instead - and the store checked again.
pub async fn apply_store_owners(
    maker: &Maker<'_>,
    plan: Option<&Value>,
    data_store_id: Option<Uuid>,
    changes: Option<&[OwnerRef]>,
) -> Result<ChangeMade, DbError> {
    let (Some(plan), Some(data_store_id)) = (OwnersPlan::read(plan), data_store_id) else {
        return Err(bad(
            "This proposal no longer says whose store it is for, so nothing was done.",
        ));
    };
    let owners: Vec<NamedOwner> = match changes {
        Some(owners) => name_owners(maker.service, maker.pool, maker.project_id, owners)
            .await
            .map_err(db)?,
        None => plan
            .owners
            .iter()
            .map(|owner| NamedOwner {
                owner: OwnerRef {
                    kind: owner.kind,
                    id: owner.id.clone(),
                },
                name: owner.name.clone(),
            })
            .collect(),
    };
    assert_owners_can_be_added(maker, &owners).await?;
    let refs: Vec<OwnerRef> = owners.iter().map(|named| named.owner.clone()).collect();
    let added = add_owners(
        maker.service,
        maker.pool,
        maker.project_id,
        data_store_id,
        &refs,
        maker.props,
    )
    .await?;
    // The store's own check decides: "Nobody owns this sensitive store".
    queue_evaluation(maker.pool, maker.project_id).await;
    let added_names: Vec<MarkdownText> = owners
        .iter()
        .filter(|named| {
            added.iter().any(|row| {
                row.kind == named.owner.kind
                    && row.owner_id.to_lowercase() == named.owner.id.to_lowercase()
            })
        })
        .map(|named| FeedMarkdown::template(&["**", "**"], &[MarkdownArg::Text(&named.name)]))
        .collect();
    let summary = if added_names.is_empty() {
        FeedMarkdown::template(
            &["The store had these owners already, so none was added."],
            &[],
        )
    } else {
        let joined = FeedMarkdown::join(
            &added_names
                .iter()
                .map(MarkdownArg::Markdown)
                .collect::<Vec<_>>(),
            ", ",
        );
        FeedMarkdown::template(
            &[
                "Owners added from OneUptime AI's proposal: ",
                ". They are told, as any owner is, and the store is being checked again.",
            ],
            &[MarkdownArg::Markdown(&joined)],
        )
    };
    Ok(ChangeMade {
        result: json!({
            "owners": added.iter().map(OwnerRow::to_json).collect::<Vec<_>>(),
            "approvedOwners": owners
                .iter()
                .map(|named| json!({ "kind": named.owner.kind.as_str(), "id": named.owner.id, "name": named.name }))
                .collect::<Vec<_>>(),
            "changedBeforeApproving": changes.is_some(),
        }),
        summary_markdown: summary.as_str().to_string(),
    })
}

/// `SetStoreOwnersAction.undo`: the owners it added removed, as the person, and the store checked
/// again.
pub async fn undo_store_owners(
    maker: &Maker<'_>,
    result: Option<&Value>,
) -> Result<String, DbError> {
    let rows = read_owner_rows(result.and_then(|result| result.get("owners")));
    let removed = remove_owners(maker.service, maker.project_id, &rows, maker.props).await?;
    queue_evaluation(maker.pool, maker.project_id).await;
    let summary = if removed > 0 {
        "The owners it added were removed, and the store is being checked again."
    } else {
        "The owners it added had been removed already."
    };
    Ok(FeedMarkdown::template(&[summary], &[]).as_str().to_string())
}

/// `SetStoreOwnersAction.getUndoRefusal`.
pub fn store_owners_undo_refusal(
    props: &InteractionProps,
    result: Option<&Value>,
) -> Option<String> {
    remove_owners_refusal(
        props,
        &read_owner_rows(result.and_then(|result| result.get("owners"))),
    )
}

/// The table of owner rules.
const OWNER_RULE_TABLE: &str = "DataStoreOwnerRule";

/// `CreateOwnerRuleAction.getApproveRefusal`: creating an owner rule takes its own permission,
/// and the owners it adds what adding them takes.
pub fn owner_rule_approve_refusal(
    props: &InteractionProps,
    plan: Option<&Value>,
) -> Option<String> {
    let create = find_table(OWNER_RULE_TABLE).map_or(&[][..], |table| table.create_permissions());
    if !holds_any_of(props, create) {
        return Some("Approving this creates an owner rule, and you do not have permission to create one. Ask a Project Owner or Project Admin, or for Create Data Store Owner Rule.".to_string());
    }
    let kinds: Vec<OwnerKind> = RulePlan::read(plan)
        .map(|plan| plan.owners.iter().map(|owner| owner.owner.kind).collect())
        .unwrap_or_default();
    add_owners_refusal(props, &kinds)
}

/// `CreateOwnerRuleAction.getUndoRefusal`.
pub fn owner_rule_undo_refusal(props: &InteractionProps, result: Option<&Value>) -> Option<String> {
    let delete = find_table(OWNER_RULE_TABLE).map_or(&[][..], |table| table.delete_permissions());
    if !holds_any_of(props, delete) {
        return Some("Undoing this deletes an owner rule, and you do not have permission to delete one. Ask a Project Owner or Project Admin, or for Delete Data Store Owner Rule.".to_string());
    }
    remove_owners_refusal(
        props,
        &read_owner_rows(result.and_then(|result| result.get("owners"))),
    )
}

/// `buildRule`: the rule a plan makes - what it matches, whom it adds, and that it tells them.
fn rule_row(project_id: Uuid, plan: &RulePlan) -> Map<String, Value> {
    let ids = |kind: OwnerKind| -> Vec<Value> {
        plan.owners
            .iter()
            .filter(|owner| owner.owner.kind == kind)
            .map(|owner| json!({ "_id": owner.owner.id }))
            .collect()
    };
    let mut rule = Map::from_iter([
        ("projectId".to_string(), json!(project_id.to_string())),
        (
            "name".to_string(),
            json!(ou_database_agent::js::utf16_prefix(&plan.rule_name, 100)),
        ),
        (
            "description".to_string(),
            json!(format!(
                "Proposed by OneUptime AI: {} stores' owners rest on this, and the rule keeps the next store like them owned.",
                plan.data_store_ids.len()
            )),
        ),
        ("isEnabled".to_string(), json!(true)),
        ("notifyOwners".to_string(), json!(true)),
        ("ownerUsers".to_string(), Value::Array(ids(OwnerKind::User))),
        ("ownerTeams".to_string(), Value::Array(ids(OwnerKind::Team))),
    ]);
    if let Some(pattern) = &plan.pattern.cloud_tag_pattern {
        rule.insert("cloudTagPattern".to_string(), json!(pattern));
    }
    if let Some(pattern) = &plan.pattern.name_regex_pattern {
        rule.insert("nameRegexPattern".to_string(), json!(pattern));
    }
    rule
}

/// `namesOfRows`: the owners of a plan a store's rows added, by name.
fn names_of_rows(plan: &RulePlan, rows: &[OwnerRow]) -> String {
    let names: Vec<&str> = plan
        .owners
        .iter()
        .filter(|owner| {
            rows.iter().any(|row| {
                row.kind == owner.owner.kind
                    && row.owner_id.to_lowercase() == owner.owner.id.to_lowercase()
            })
        })
        .map(|owner| owner.name.as_str())
        .collect();
    list_owner_names(&names)
}

/// `CreateOwnerRuleAction.apply`: the rule made, as the person, and run on every store it matches
/// now. All or nothing: the owners it added, and the rule, go too should a store refuse them.
pub async fn apply_owner_rule(
    maker: &Maker<'_>,
    plan: Option<&Value>,
) -> Result<ChangeMade, DbError> {
    let Some(plan) = RulePlan::read(plan) else {
        return Err(bad(
            "This proposal no longer says what the rule matches or whom it adds, so nothing was done.",
        ));
    };
    assert_owners_can_be_added(maker, &plan.owners).await?;
    let table = find_table(OWNER_RULE_TABLE)
        .ok_or_else(|| DbError::Database(format!("the schema has no table {OWNER_RULE_TABLE}")))?;
    let created = maker
        .service
        .create(
            table,
            rule_row(maker.project_id, &plan),
            maker.props,
            Vec::new(),
        )
        .await?;
    let rule_id = created
        .record
        .get("_id")
        .and_then(ou_db_pg::relation_id::read)
        .unwrap_or_default();
    let refs: Vec<OwnerRef> = plan
        .owners
        .iter()
        .map(|owner| owner.owner.clone())
        .collect();
    let mut added: Vec<OwnerRow> = Vec::new();
    let mut matched = 0;
    let ran: Result<(), DbError> = async {
        let stores = stores_matching_rule(maker.pool, maker.project_id, &plan.pattern)
            .await
            .map_err(db)?;
        matched = stores.len();
        for (store_id, _) in stores {
            let rows = add_owners(
                maker.service,
                maker.pool,
                maker.project_id,
                store_id,
                &refs,
                maker.props,
            )
            .await?;
            if !rows.is_empty() {
                let names = names_of_rows(&plan, &rows);
                let line = FeedMarkdown::template(
                    &[
                        "The owner rule **",
                        "**, which OneUptime AI proposed and this person approved, made **",
                        "** ",
                        " of this store.",
                    ],
                    &[
                        MarkdownArg::Text(&plan.rule_name),
                        MarkdownArg::Text(&names),
                        MarkdownArg::Text(if rows.len() == 1 {
                            "an owner"
                        } else {
                            "owners"
                        }),
                    ],
                );
                create_feed_item(
                    maker.service,
                    DATA_STORE_FEED,
                    FeedItem {
                        record_id: store_id.to_string(),
                        project_id: maker.project_id.to_string(),
                        event_type: "AiChangeMade".to_string(),
                        feed_info_in_markdown: line.as_str().to_string(),
                        display_color: Some(GREEN_500.to_string()),
                        user_id: Some(maker.user_id.to_string()),
                        ..FeedItem::default()
                    },
                )
                .await;
            }
            added.extend(rows);
        }
        Ok(())
    }
    .await;
    if let Err(error) = ran {
        remove_owners_as_one_uptime(maker.service, maker.project_id, &added).await;
        if let Ok(id) = Uuid::parse_str(&rule_id) {
            if let Err(delete_error) = maker
                .service
                .delete_by(table, DeleteBy::by_id(id, InteractionProps::root()))
                .await
            {
                tracing::error!("DataSecurity owners: could not take back owner rule {rule_id} after a change failed: {delete_error}");
            }
        }
        return Err(error);
    }
    // The stores' own checks decide: "Nobody owns this sensitive store".
    queue_evaluation(maker.pool, maker.project_id).await;
    let mut stores_owned: Vec<&str> = added.iter().map(|row| row.data_store_id.as_str()).collect();
    stores_owned.sort_unstable();
    stores_owned.dedup();
    let names: Vec<&str> = plan
        .owners
        .iter()
        .map(|owner| owner.name.as_str())
        .collect();
    let (owned, matching) = (stores_owned.len().to_string(), matched.to_string());
    let summary = FeedMarkdown::template(
        &[
            "The owner rule **",
            "** was made. It added **",
            "** to ",
            " of the ",
            " ",
            " it matches, and adds them to every store like them found from now on.",
        ],
        &[
            MarkdownArg::Text(&plan.rule_name),
            MarkdownArg::Text(&list_owner_names(&names)),
            MarkdownArg::Text(&owned),
            MarkdownArg::Text(&matching),
            MarkdownArg::Text(if matched == 1 { "store" } else { "stores" }),
        ],
    );
    Ok(ChangeMade {
        result: json!({
            "ruleId": rule_id,
            "owners": added.iter().map(OwnerRow::to_json).collect::<Vec<_>>(),
            "storesMatched": matched,
        }),
        summary_markdown: summary.as_str().to_string(),
    })
}

/// `CreateOwnerRuleAction.undo`: the rule deleted and the owners it added when it was approved
/// removed, as the person; the stores checked again.
pub async fn undo_owner_rule(maker: &Maker<'_>, result: Option<&Value>) -> Result<String, DbError> {
    let rows = read_owner_rows(result.and_then(|result| result.get("owners")));
    let removed = remove_owners(maker.service, maker.project_id, &rows, maker.props).await?;
    let rule_id = result
        .and_then(|result| result.get("ruleId"))
        .and_then(Value::as_str)
        .filter(|id| ou_database_agent::js::is_js_uuid(id))
        .and_then(|id| Uuid::parse_str(id).ok());
    if let Some(rule_id) = rule_id {
        let table = find_table(OWNER_RULE_TABLE).ok_or_else(|| {
            DbError::Database(format!("the schema has no table {OWNER_RULE_TABLE}"))
        })?;
        let mut delete = DeleteBy::new(
            Map::from_iter([
                ("_id".to_string(), json!(rule_id.to_string())),
                ("projectId".to_string(), json!(maker.project_id.to_string())),
            ]),
            maker.props.clone(),
        );
        delete.limit = 1;
        maker.service.delete_by(table, delete).await?;
    }
    queue_evaluation(maker.pool, maker.project_id).await;
    let count = removed.to_string();
    let one = removed == 1;
    Ok(FeedMarkdown::template(
        &[
            "The owner rule was deleted, and the ",
            " ",
            " it added when it was approved ",
            " removed. Owners it added to stores found since stay: remove them on each store's Owners page.",
        ],
        &[
            MarkdownArg::Text(&count),
            MarkdownArg::Text(if one { "owner" } else { "owners" }),
            MarkdownArg::Text(if one { "was" } else { "were" }),
        ],
    )
    .as_str()
    .to_string())
}
