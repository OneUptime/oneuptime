//! Page-approved category names and strict visitor preference validation.

use crate::node_rows::{flag, id, rows_json, ContentRead, Filter, NodeRow, Order, Selection};
use crate::state::PlatformDomainState;
use crate::PlatformError;
use serde_json::Value;
use uuid::Uuid;

pub(crate) fn map_labels(incidents: &mut [NodeRow], categories: &[NodeRow]) {
    for incident in incidents {
        if let Some(Value::Array(labels)) = incident.get_mut("labels") {
            let raw = labels.clone();
            labels.retain(|label| {
                !categories.iter().any(|category| {
                    id(category, "labelId").is_some_and(|id| {
                        label.get("_id").and_then(Value::as_str) == Some(id.to_string().as_str())
                    })
                })
            });
            for category in categories {
                if id(category, "labelId").is_some_and(|id| {
                    raw.iter().any(|label| {
                        label.get("_id").and_then(Value::as_str) == Some(id.to_string().as_str())
                    })
                }) {
                    labels.push(serde_json::json!({"_id": category.get("_id"), "name": category.get("publicName"), "description": category.get("publicDescription")}));
                }
            }
        }
    }
}

pub(crate) static CATEGORIES: Selection = Selection {
    table: "StatusPageIncidentCategory",
    columns: &[
        "projectId",
        "statusPageId",
        "labelId",
        "publicName",
        "publicDescription",
    ],
    related: &[],
};

static PUBLIC_CATEGORIES: Selection = Selection {
    table: "StatusPageIncidentCategory",
    columns: &["publicName", "publicDescription"],
    related: &[],
};

pub(crate) async fn mappings(
    state: &PlatformDomainState,
    page_id: Uuid,
) -> Result<Vec<NodeRow>, PlatformError> {
    Ok(state
        .store
        .read_content(&ContentRead::of(
            &CATEGORIES,
            vec![Filter::Is("statusPageId", page_id)],
            &[("publicName", Order::Ascending)],
        ))
        .await?)
}

pub(crate) async fn public_categories(
    state: &PlatformDomainState,
    page_id: &str,
) -> Result<Value, PlatformError> {
    if state.store.pg_pool().is_none() {
        return Ok(Value::Array(Vec::new()));
    }
    let page_id = Uuid::parse_str(page_id).map_err(|_| bad("Choose a valid status page."))?;
    Ok(rows_json(
        &PUBLIC_CATEGORIES,
        &mappings(state, page_id).await?,
    ))
}

fn bad(message: &str) -> PlatformError {
    PlatformError::BadData(message.to_string())
}

fn selections(body: &Value) -> Result<Option<(bool, Vec<String>)>, PlatformError> {
    let selected = body.get("statusPageIncidentCategories");
    let all = body.get("isSubscribedToAllIncidentCategories");
    if selected.is_none() && all.is_none() {
        return Ok(None);
    }
    let all = match all {
        Some(Value::Bool(value)) => *value,
        None => true,
        _ => {
            return Err(bad(
                "The all incident categories choice must be true or false.",
            ))
        }
    };
    let mut ids = Vec::new();
    if let Some(selected) = selected {
        let selected = selected
            .as_array()
            .ok_or_else(|| bad("Incident category selections must be a list."))?;
        for value in selected {
            let raw = value.as_str().or_else(|| {
                value
                    .get("_id")
                    .or_else(|| value.get("value"))
                    .and_then(Value::as_str)
            });
            let uuid = raw
                .and_then(|raw| Uuid::parse_str(raw).ok())
                .ok_or_else(|| bad("Incident category selections must contain valid IDs."))?;
            let id = uuid.to_string();
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
    }
    Ok(Some((all, ids)))
}

pub(crate) async fn read_preferences(
    state: &PlatformDomainState,
    page_id: &str,
    body: &Value,
) -> Result<Option<(bool, Vec<String>)>, PlatformError> {
    let Some((all, ids)) = selections(body)? else {
        return Ok(None);
    };
    let page_id = Uuid::parse_str(page_id).map_err(|_| bad("Choose a valid status page."))?;
    static SETTING: Selection = Selection {
        table: "StatusPage",
        columns: &["allowSubscribersToChooseIncidentCategories"],
        related: &[],
    };
    let page = state
        .store
        .read_content(&ContentRead::of(
            &SETTING,
            vec![Filter::Is("_id", page_id)],
            &[],
        ))
        .await?;
    if !page
        .first()
        .is_some_and(|page| flag(page, "allowSubscribersToChooseIncidentCategories"))
    {
        if !all || body.get("statusPageIncidentCategories").is_some() {
            return Err(bad(
                "Subscribers are not allowed to choose incident categories for this status page.",
            ));
        }
        return Ok(Some((true, Vec::new())));
    }
    let categories = mappings(state, page_id).await?;
    if ids.iter().any(|selected| {
        !categories
            .iter()
            .any(|category| id(category, "_id").is_some_and(|id| id.to_string() == *selected))
    }) {
        return Err(bad(
            "One or more selected incident categories do not belong to this status page.",
        ));
    }
    Ok(Some((all, ids)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn choices_preserve_defaults_empty_selection_and_reject_malformed_ids(
    ) -> Result<(), PlatformError> {
        assert_eq!(selections(&json!({}))?, None);
        assert_eq!(
            selections(
                &json!({"isSubscribedToAllIncidentCategories": false, "statusPageIncidentCategories": []})
            )?,
            Some((false, vec![]))
        );
        for body in [
            json!({"statusPageIncidentCategories": "x"}),
            json!({"statusPageIncidentCategories": ["x"]}),
            json!({"isSubscribedToAllIncidentCategories": "false"}),
        ] {
            assert!(selections(&body).is_err());
        }
        Ok(())
    }
}
