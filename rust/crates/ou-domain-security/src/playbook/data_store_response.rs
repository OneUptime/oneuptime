//! Cloud Data Store response steps for security playbooks
//! (Node's `Server/Utils/SecurityPlaybook/SecurityPlaybookDataStoreResponse.ts`):
//!
//! - `Block Data Store Public Access` -> `ResponseAction::BlockPublicAccess`
//! - `Revoke Data Store Sharing` -> `ResponseAction::RevokeSharing`

use super::action::PlaybookAction;
use super::actions::{said, Outcome, StepContext};
use super::engine::EVENT_RESPONSE_ACTION;
use super::result::StepStatus;
use ou_domain_platform::security_playbook_containment::{
    actions_for_kind, run_data_store_response, ResponseAction,
};
use ou_domain_platform::security_signals::entities::{
    merge_security_entities, SecurityEntity, ENTITY_DATA_STORE,
};
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use sqlx::{PgPool, Row};
use std::collections::HashSet;
use uuid::Uuid;

/// The most data stores one step acts on (`MAX_NOTIFIED_DATA_STORES`).
const MAX_DATA_STORES: usize = 10;
const DATA_STORE_ENTITY_PREFIX: &str = "data-store:";

/// Maps a data store response playbook action to its Data Security
/// [`ResponseAction`].
pub const fn response_action_of(action: PlaybookAction) -> Option<ResponseAction> {
    match action {
        PlaybookAction::BlockDataStorePublicAccess => Some(ResponseAction::BlockPublicAccess),
        PlaybookAction::RevokeDataStoreSharing => Some(ResponseAction::RevokeSharing),
        _ => None,
    }
}

fn is_data_store_value(value: &str) -> bool {
    let trimmed = value.trim();
    trimmed.len() > DATA_STORE_ENTITY_PREFIX.len()
        && trimmed
            .get(..DATA_STORE_ENTITY_PREFIX.len())
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case(DATA_STORE_ENTITY_PREFIX))
}

fn data_store_key_of(value: &str) -> String {
    let trimmed = value.trim();
    if is_data_store_value(trimmed) {
        trimmed[DATA_STORE_ENTITY_PREFIX.len()..].trim().to_owned()
    } else {
        trimmed.to_owned()
    }
}

/// Extracts up to [`MAX_DATA_STORES`] distinct data store keys from a case's
/// entities (`getCaseDataStoreKeys`).
pub fn get_case_data_store_keys(entities: &[SecurityEntity]) -> Vec<String> {
    let mut keys = Vec::new();
    for entity in entities {
        if entity.entity_type != ENTITY_DATA_STORE && !is_data_store_value(&entity.value) {
            continue;
        }
        let key = data_store_key_of(&entity.value);
        if !key.is_empty() && !keys.contains(&key) {
            keys.push(key);
            if keys.len() >= MAX_DATA_STORES {
                break;
            }
        }
    }
    keys
}

#[derive(Debug, Clone)]
struct StoreRow {
    id: Uuid,
    name: String,
    store_key: String,
    kind: String,
    is_public_by_design: bool,
}

impl StoreRow {
    fn label(&self) -> String {
        if !self.name.is_empty() {
            self.name.clone()
        } else if !self.store_key.is_empty() {
            self.store_key.clone()
        } else {
            self.id.to_string()
        }
    }
}

/// Finds the data stores named by `keys` in `project_id`, by `storeKey` or
/// fallback `_id`, preserving the case's entity order (`findCaseDataStores`).
async fn find_case_data_stores(
    pool: &PgPool,
    project_id: Uuid,
    keys: &[String],
) -> Result<Vec<StoreRow>, String> {
    if keys.is_empty() {
        return Ok(Vec::new());
    }
    let by_key_rows = sqlx::query(
        r#"SELECT "_id", "name", "storeKey", "kind", "isPublicByDesign"
           FROM "DataStore"
           WHERE "projectId" = $1
             AND "storeKey" = ANY($2)
             AND "deletedAt" IS NULL
           LIMIT $3"#,
    )
    .bind(project_id)
    .bind(keys)
    .bind(i64::try_from(keys.len()).unwrap_or(10))
    .fetch_all(pool)
    .await
    .map_err(|error| format!("Could not read data stores: {error}"))?;

    let mut all_rows: Vec<StoreRow> = by_key_rows.into_iter().filter_map(row_to_store).collect();
    let found_keys: HashSet<String> = all_rows.iter().map(|s| s.store_key.clone()).collect();
    let id_candidates: Vec<Uuid> = keys
        .iter()
        .filter(|key| !found_keys.contains(*key))
        .filter_map(|key| Uuid::parse_str(key).ok())
        .collect();

    if !id_candidates.is_empty() {
        let by_id_rows = sqlx::query(
            r#"SELECT "_id", "name", "storeKey", "kind", "isPublicByDesign"
               FROM "DataStore"
               WHERE "projectId" = $1
                 AND "_id" = ANY($2)
                 AND "deletedAt" IS NULL
               LIMIT $3"#,
        )
        .bind(project_id)
        .bind(&id_candidates)
        .bind(i64::try_from(id_candidates.len()).unwrap_or(10))
        .fetch_all(pool)
        .await
        .map_err(|error| format!("Could not read data stores: {error}"))?;
        all_rows.extend(by_id_rows.into_iter().filter_map(row_to_store));
    }

    let mut ordered = Vec::new();
    let mut seen_ids = HashSet::new();
    for key in keys {
        if let Some(store) = all_rows
            .iter()
            .find(|candidate| candidate.store_key == *key || candidate.id.to_string() == *key)
        {
            if seen_ids.insert(store.id) {
                ordered.push(store.clone());
            }
        }
    }
    Ok(ordered)
}

fn row_to_store(row: sqlx::postgres::PgRow) -> Option<StoreRow> {
    let id: Uuid = row.try_get("_id").ok()?;
    Some(StoreRow {
        id,
        name: row
            .try_get::<Option<String>, _>("name")
            .ok()
            .flatten()
            .unwrap_or_default(),
        store_key: row
            .try_get::<Option<String>, _>("storeKey")
            .ok()
            .flatten()
            .unwrap_or_default(),
        kind: row
            .try_get::<Option<String>, _>("kind")
            .ok()
            .flatten()
            .unwrap_or_default(),
        is_public_by_design: row
            .try_get::<Option<bool>, _>("isPublicByDesign")
            .ok()
            .flatten()
            .unwrap_or(false),
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StoreOutcomeState {
    Changed,
    Unchanged,
    PublicByDesign,
    Failed,
}

#[derive(Debug, Clone)]
struct StoreOutcome {
    label: String,
    state: StoreOutcomeState,
    summary: String,
}

fn describe_outcome(outcome: &StoreOutcome) -> MarkdownText {
    match outcome.state {
        StoreOutcomeState::Changed => FeedMarkdown::template(
            &["**", "**: ", ""],
            &[
                MarkdownArg::Text(&outcome.label),
                MarkdownArg::Text(&outcome.summary),
            ],
        ),
        StoreOutcomeState::Unchanged => FeedMarkdown::template(
            &["**", "**: nothing to change. ", ""],
            &[
                MarkdownArg::Text(&outcome.label),
                MarkdownArg::Text(&outcome.summary),
            ],
        ),
        StoreOutcomeState::PublicByDesign => FeedMarkdown::template(
            &["**", "**: left alone, it is marked public by design."],
            &[MarkdownArg::Text(&outcome.label)],
        ),
        StoreOutcomeState::Failed => FeedMarkdown::template(
            &["**", "**: could not be changed. ", ""],
            &[
                MarkdownArg::Text(&outcome.label),
                MarkdownArg::Text(&outcome.summary),
            ],
        ),
    }
}

/// Runs `Block Data Store Public Access` or `Revoke Data Store Sharing` on the
/// data stores named by the case (`SecurityPlaybookDataStoreResponse.run`).
pub async fn run_data_store_response_step(
    context: &StepContext<'_>,
    action: ResponseAction,
) -> Result<Outcome, String> {
    let merged = merge_security_entities(&[&context.case.entities]);
    let keys = get_case_data_store_keys(&merged);
    if keys.is_empty() {
        return Ok(Outcome::skipped(said(
            &["The case names no data store."],
            &[],
        )));
    }

    let stores: Vec<StoreRow> =
        find_case_data_stores(&context.deps.pool, context.run.project_id, &keys)
            .await?
            .into_iter()
            .filter(|store| actions_for_kind(Some(&store.kind)).contains(&action))
            .collect();

    if stores.is_empty() {
        let message = if action == ResponseAction::BlockPublicAccess {
            "No data store of the case is a bucket or a storage account whose public access can be blocked."
        } else {
            "No data store of the case is a database or a snapshot whose sharing can be revoked."
        };
        return Ok(Outcome::skipped(said(&[message], &[])));
    }

    let mut outcomes = Vec::with_capacity(stores.len());
    for store in stores {
        let label = store.label();
        if action == ResponseAction::BlockPublicAccess && store.is_public_by_design {
            outcomes.push(StoreOutcome {
                label,
                state: StoreOutcomeState::PublicByDesign,
                summary: String::new(),
            });
            continue;
        }
        match run_data_store_response(
            &context.deps.pool,
            &context.deps.service,
            &context.deps.env,
            context.clouds.as_deref(),
            context.run.project_id,
            store.id,
            action,
        )
        .await
        {
            Ok(outcome) => outcomes.push(StoreOutcome {
                label,
                state: if outcome.changed {
                    StoreOutcomeState::Changed
                } else {
                    StoreOutcomeState::Unchanged
                },
                summary: outcome.summary,
            }),
            Err(error) => outcomes.push(StoreOutcome {
                label,
                state: StoreOutcomeState::Failed,
                summary: if error.is_empty() {
                    "unknown error".to_owned()
                } else {
                    error
                },
            }),
        }
    }

    Ok(summarize(action, &outcomes))
}

fn summarize(action: ResponseAction, outcomes: &[StoreOutcome]) -> Outcome {
    let closed: Vec<&StoreOutcome> = outcomes
        .iter()
        .filter(|o| {
            matches!(
                o.state,
                StoreOutcomeState::Changed | StoreOutcomeState::Unchanged
            )
        })
        .collect();
    let failures: Vec<&StoreOutcome> = outcomes
        .iter()
        .filter(|o| o.state == StoreOutcomeState::Failed)
        .collect();

    let detail_items: Vec<MarkdownText> = outcomes.iter().map(describe_outcome).collect();
    let detail_args: Vec<MarkdownArg<'_>> =
        detail_items.iter().map(MarkdownArg::Markdown).collect();
    let details = FeedMarkdown::bullet_list(&detail_args, None);
    let name_items: Vec<MarkdownText> = closed
        .iter()
        .map(|outcome| FeedMarkdown::template(&["**", "**"], &[MarkdownArg::Text(&outcome.label)]))
        .collect();
    let name_args: Vec<MarkdownArg<'_>> = name_items.iter().map(MarkdownArg::Markdown).collect();
    let names = FeedMarkdown::join(&name_args, ", ");

    if closed.is_empty() && failures.is_empty() {
        let summary = FeedMarkdown::template(
            &[
                "",
                ": every data store of the case it fits is marked public by design, and was left alone.",
            ],
            &[MarkdownArg::Text(action.as_str())],
        );
        return Outcome {
            details: Some(details),
            ..Outcome::skipped(summary)
        };
    }

    let summary = if !closed.is_empty() {
        if !failures.is_empty() {
            let count = failures.len().to_string();
            FeedMarkdown::template(
                &["", ": done for ", "; ", " could not be changed."],
                &[
                    MarkdownArg::Text(action.as_str()),
                    MarkdownArg::Markdown(&names),
                    MarkdownArg::Text(&count),
                ],
            )
        } else {
            FeedMarkdown::template(
                &["", ": done for ", "."],
                &[
                    MarkdownArg::Text(action.as_str()),
                    MarkdownArg::Markdown(&names),
                ],
            )
        }
    } else {
        FeedMarkdown::template(
            &["", ": no data store of the case could be changed."],
            &[MarkdownArg::Text(action.as_str())],
        )
    };

    if !failures.is_empty() {
        let error = failures
            .iter()
            .map(|o| format!("{}: {}", o.label, o.summary))
            .collect::<Vec<_>>()
            .join(" ");
        return Outcome {
            status: StepStatus::Failed,
            summary,
            details: Some(details),
            error: Some(error),
            threat_intel_matched: false,
            found: None,
            has_written_own_line: false,
            event_type: EVENT_RESPONSE_ACTION,
            targets: None,
        };
    }

    Outcome {
        details: Some(details),
        ..Outcome::succeeded(summary).about(EVENT_RESPONSE_ACTION)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn data_store_response_helpers_and_summarize_cover_all_states() {
        assert_eq!(
            response_action_of(PlaybookAction::BlockDataStorePublicAccess),
            Some(ResponseAction::BlockPublicAccess)
        );
        assert_eq!(
            response_action_of(PlaybookAction::RevokeDataStoreSharing),
            Some(ResponseAction::RevokeSharing)
        );
        assert_eq!(response_action_of(PlaybookAction::AddCaseNote), None);

        assert!(is_data_store_value("data-store:s3://bucket-a"));
        assert!(!is_data_store_value("data-store:"));
        assert_eq!(data_store_key_of("DATA-STORE:bucket-a"), "bucket-a");
        assert_eq!(data_store_key_of("plain-key"), "plain-key");

        let entities: Vec<SecurityEntity> = (0..12)
            .map(|i| SecurityEntity {
                entity_type: ENTITY_DATA_STORE.to_string(),
                value: format!("data-store:bucket-{i}"),
            })
            .collect();
        let keys = get_case_data_store_keys(&entities);
        assert_eq!(keys.len(), MAX_DATA_STORES);

        let named = StoreRow {
            id: Uuid::nil(),
            name: "Analytics Bucket".to_string(),
            store_key: "s3://analytics".to_string(),
            kind: "AwsS3Bucket".to_string(),
            is_public_by_design: false,
        };
        assert_eq!(named.label(), "Analytics Bucket");
        let keyed = StoreRow {
            name: String::new(),
            ..named.clone()
        };
        assert_eq!(keyed.label(), "s3://analytics");
        let id_only = StoreRow {
            name: String::new(),
            store_key: String::new(),
            ..named
        };
        assert_eq!(id_only.label(), Uuid::nil().to_string());

        let all_public = summarize(
            ResponseAction::BlockPublicAccess,
            &[StoreOutcome {
                label: "public-assets".to_string(),
                state: StoreOutcomeState::PublicByDesign,
                summary: String::new(),
            }],
        );
        assert_eq!(all_public.status, StepStatus::Skipped);
        assert!(all_public
            .details
            .as_ref()
            .is_some_and(|d| d.as_str().contains("public by design")));

        let mixed = summarize(
            ResponseAction::BlockPublicAccess,
            &[
                StoreOutcome {
                    label: "b1".to_string(),
                    state: StoreOutcomeState::Changed,
                    summary: "blocked".to_string(),
                },
                StoreOutcome {
                    label: "b2".to_string(),
                    state: StoreOutcomeState::Unchanged,
                    summary: "already private".to_string(),
                },
                StoreOutcome {
                    label: "b3".to_string(),
                    state: StoreOutcomeState::Failed,
                    summary: "access denied".to_string(),
                },
            ],
        );
        assert_eq!(mixed.status, StepStatus::Failed);
        assert!(mixed.summary.as_str().contains("1 could not be changed"));
        assert!(mixed
            .error
            .as_deref()
            .is_some_and(|e| e.contains("b3: access denied")));

        let all_failed = summarize(
            ResponseAction::RevokeSharing,
            &[StoreOutcome {
                label: "db-1".to_string(),
                state: StoreOutcomeState::Failed,
                summary: "boom".to_string(),
            }],
        );
        assert_eq!(all_failed.status, StepStatus::Failed);
        assert!(all_failed
            .summary
            .as_str()
            .contains("no data store of the case could be changed"));

        let ok = summarize(
            ResponseAction::RevokeSharing,
            &[StoreOutcome {
                label: "db-1".to_string(),
                state: StoreOutcomeState::Changed,
                summary: "revoked".to_string(),
            }],
        );
        assert_eq!(ok.status, StepStatus::Succeeded);
    }
}
