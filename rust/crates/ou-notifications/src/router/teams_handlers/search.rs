//! What somebody types into "Affected Resources" on a card, searched while they type (Node's
//! `MicrosoftTeamsAffectedResources`): Microsoft Teams asks the bot, and lists what it answers.
//!
//! The field names the project its card was drawn for. In a channel anybody can type into it, so
//! each search is read as whoever types.

use ou_db_pg::PgService;
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

use super::messages::TeamsMessage;
use crate::chat_create::Resource;
use crate::chat_members::member_in_project;
use crate::chat_reader::ChatReader;
use crate::router::workspace_common::product_name_of;
use crate::router::NotificationRouterState;

/// What Teams calls a search.
pub(super) const SEARCH: &str = "application/search";

/// What the field searches in, before the project.
const DATASET: &str = "oneuptime.affectedResources";

/// The most results Teams lists.
const MAX_RESULTS: usize = 15;

/// What the field of a project's card searches in.
pub(super) fn dataset_of(project_id: Uuid) -> String {
    format!("{DATASET}:{project_id}")
}

fn project_of(dataset: &str) -> Option<Uuid> {
    let project_id = dataset.strip_prefix(DATASET)?.strip_prefix(':')?;
    Uuid::try_parse(project_id.trim()).ok()
}

/// The answer to a search. Teams shows an error in the field for anything else, so that whoever
/// OneUptime does not know there gets an empty list.
pub(super) async fn search_answer(
    state: &NotificationRouterState,
    pool: &PgPool,
    service: &PgService,
    message: &TeamsMessage,
) -> Value {
    let found = find(state, pool, service, message).await;
    let results: Vec<Value> = found
        .unwrap_or_default()
        .iter()
        .map(|resource| json!({ "title": resource.title(), "value": resource.value() }))
        .collect();
    json!({
        "type": "application/vnd.microsoft.search.searchResponse",
        "value": { "results": results },
    })
}

async fn find(
    state: &NotificationRouterState,
    pool: &PgPool,
    service: &PgService,
    message: &TeamsMessage,
) -> Option<Vec<Resource>> {
    let project_id = project_of(message.text_at("/value/dataset")?)?;
    // Not of a project the organization is no longer connected to.
    message
        .projects
        .as_ref()
        .ok()
        .filter(|projects| projects.contains(&project_id))?;
    let member = member_in_project(
        pool,
        state.auth_resolver.as_deref(),
        message.workspace(),
        project_id,
        message.text_at("/from/aadObjectId")?,
    )
    .await
    .ok()?;
    let reader = ChatReader {
        pool,
        service,
        member: &member,
        product_name: product_name_of(state),
        base_url: None,
    };
    let asked = message.activity.pointer("/value/queryOptions/top");
    let limit = asked
        .and_then(Value::as_u64)
        .and_then(|top| usize::try_from(top).ok())
        .filter(|top| *top > 0)
        .map_or(MAX_RESULTS, |top| top.min(MAX_RESULTS));
    let text = message.text_at("/value/queryText").unwrap_or_default();
    Some(reader.search_resources(text, limit).await)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_field_searches_in_the_project_of_its_card() {
        let project_id = Uuid::from_u128(7);
        assert_eq!(project_of(&dataset_of(project_id)), Some(project_id));
        for other in [
            "oneuptime.affectedResources",
            "oneuptime.affectedResources:x",
            "other:7",
        ] {
            assert_eq!(project_of(other), None, "{other}");
        }
    }
}
