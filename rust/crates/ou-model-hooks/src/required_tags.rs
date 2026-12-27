//! The hooks of a tag every resource of a project's clouds must carry
//! (`CloudRequiredTagService`): a key trimmed, no longer than a cloud's cost keeps one and on
//! one line; every allowed value that is sent, trimmed and once whatever its case, or a refusal;
//! and one rule a key and scope - the project's own, and each account's - whatever the key's
//! case, as the resources' keys are matched. The Dashboard's form keeps to the same values
//! (`Types/Cloud/CloudRequiredTags`).

use crate::js;
use async_trait::async_trait;
use ou_db_pg::relation_id;
use ou_db_pg::{
    CreateBy, DbError, HookContext, InteractionProps, ModelHooks, OnCreate, OnUpdate, UpdateBy,
};
use serde_json::{json, Map, Value};
use std::collections::HashSet;

/// `CLOUD_REQUIRED_TAG_KEY_ERROR`.
const CLOUD_REQUIRED_TAG_KEY_ERROR: &str =
    "A required tag needs a key, such as team or cost-center, of at most 128 characters on one line.";
/// `CLOUD_REQUIRED_TAG_DUPLICATE_ERROR`.
const CLOUD_REQUIRED_TAG_DUPLICATE_ERROR: &str =
    "This tag is already required here. Edit that one instead.";
/// More than `CLOUD_REQUIRED_TAG_MAX_ALLOWED_VALUES`.
const TOO_MANY_VALUES_ERROR: &str =
    "A required tag can have at most 100 allowed values. A pattern such as prod-* stands for several.";
/// One longer than `CLOUD_REQUIRED_TAG_VALUE_MAX_LENGTH`.
const VALUE_TOO_LONG_ERROR: &str = "An allowed value can be at most 256 characters long.";
/// Anything but text and whole numbers.
const VALUES_NOT_TEXT_ERROR: &str =
    "Allowed values must be a list of text, such as [\"payments\", \"4711\"].";
/// The longest key a rule may require.
const CLOUD_REQUIRED_TAG_KEY_MAX_LENGTH: usize = 128;
/// The longest allowed value a rule keeps.
pub const CLOUD_REQUIRED_TAG_VALUE_MAX_LENGTH: usize = 256;
/// The most allowed values a rule keeps.
const CLOUD_REQUIRED_TAG_MAX_ALLOWED_VALUES: usize = 100;

/// The account a rule is for, under either name a write may give it.
const CLOUD_ACCOUNT_KEYS: [&str; 2] = ["cloudAccountId", "cloudAccount"];
/// The rules read at a time while looking for one of a key.
const PAGE: u32 = 100;

/// `normalizeRequiredTagKey`: a key a person may require - trimmed, one line, not too long.
fn normalize_required_tag_key(value: Option<&Value>) -> Result<String, DbError> {
    let key = value
        .and_then(Value::as_str)
        .map(js::trim)
        .unwrap_or_default();
    let control = |c: char| c <= '\u{1f}' || c == '\u{7f}';
    if key.is_empty()
        || js::length(key) > CLOUD_REQUIRED_TAG_KEY_MAX_LENGTH
        || key.contains(control)
    {
        return Err(DbError::BadData(CLOUD_REQUIRED_TAG_KEY_ERROR.to_string()));
    }
    Ok(key.to_string())
}

/// `normalizeCloudTagKey`: a key as resources' keys are matched against it.
pub fn normalize_cloud_tag_key(key: &str) -> String {
    js::trim(key).to_lowercase()
}

/// The allowed values a write sends: a list, or text with one value a line or between commas,
/// each trimmed and once whatever its case. None at all is any value. A write is refused where a
/// value would be left out or cut.
fn allowed_values(value: Option<&Value>) -> Result<Vec<String>, DbError> {
    let refused = |error: &str| Err(DbError::BadData(error.to_string()));
    let sent: Option<Vec<String>> = match value {
        None | Some(Value::Null) => Some(Vec::new()),
        Some(Value::String(text)) => Some(text.split([',', '\n']).map(str::to_string).collect()),
        Some(Value::Array(items)) => items
            .iter()
            .map(|item| match item {
                Value::String(text) => Some(text.clone()),
                // Only a whole number is sure to read as it was written: 1.10 arrives as 1.1.
                Value::Number(number) if !number.is_f64() => Some(number.to_string()),
                _ => None,
            })
            .collect(),
        Some(_) => None,
    };
    let Some(sent) = sent else {
        return refused(VALUES_NOT_TEXT_ERROR);
    };
    let mut seen = HashSet::new();
    let mut values = Vec::new();
    for value in sent.iter().map(|value| js::trim(value)) {
        if js::length(value) > CLOUD_REQUIRED_TAG_VALUE_MAX_LENGTH {
            return refused(VALUE_TOO_LONG_ERROR);
        }
        if !value.is_empty() && seen.insert(value.to_lowercase()) {
            values.push(value.to_string());
        }
    }
    if values.len() > CLOUD_REQUIRED_TAG_MAX_ALLOWED_VALUES {
        return refused(TOO_MANY_VALUES_ERROR);
    }
    Ok(values)
}

/// One rule a key and scope: refuses `tag_key` (normalized) when another rule of the project
/// than `except_id` already requires it for `cloud_account_id` - or for every account, with
/// none - whatever its case. Read as root, as Node's `assertKeyIsFree` reads.
async fn assert_key_is_free(
    ctx: HookContext<'_>,
    project_id: &str,
    tag_key: &str,
    cloud_account_id: Option<&str>,
    except_id: Option<&str>,
) -> Result<(), DbError> {
    // Node asks for `LOWER(tagKey) = key`; the keys that start with it, whatever their case,
    // are read, and the one key told apart here.
    let query: Map<String, Value> = [
        ("projectId", json!(project_id)),
        ("tagKey", json!({"_type": "StartsWith", "value": tag_key})),
        (
            "cloudAccountId",
            cloud_account_id.map_or_else(|| json!({"_type": "IsNull"}), |id| json!(id)),
        ),
    ]
    .into_iter()
    .map(|(column, value)| (column.to_string(), value))
    .collect();
    let select: Map<String, Value> = [("_id", true), ("tagKey", true)]
        .into_iter()
        .map(|(column, on)| (column.to_string(), Value::Bool(on)))
        .collect();
    let root = InteractionProps::root();
    let mut skip = 0;
    loop {
        let found = ctx
            .service
            .find_by(
                ctx.table,
                query.clone(),
                Some(&select),
                None,
                skip,
                PAGE,
                &root,
                false,
            )
            .await?;
        let taken = found.rows.iter().any(|rule| {
            let same_key = rule
                .get("tagKey")
                .and_then(Value::as_str)
                .map(str::to_lowercase)
                == Some(tag_key.to_string());
            let id = rule.get("_id").and_then(relation_id::read);
            let other = !except_id
                .is_some_and(|except| id.is_some_and(|id| id.eq_ignore_ascii_case(except)));
            same_key && other
        });
        if taken {
            return Err(DbError::BadData(
                CLOUD_REQUIRED_TAG_DUPLICATE_ERROR.to_string(),
            ));
        }
        if found.rows.len() < PAGE as usize {
            return Ok(());
        }
        skip += u64::from(PAGE);
    }
}

/// The hooks of `CloudRequiredTag`.
#[derive(Debug, Clone, Copy, Default)]
pub struct CloudRequiredTagHooks;

#[async_trait]
impl ModelHooks for CloudRequiredTagHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let data = &mut create_by.data;
        let tag_key = normalize_required_tag_key(data.get("tagKey"))?;
        data.insert("tagKey".to_string(), Value::String(tag_key.clone()));
        let allowed = allowed_values(data.get("allowedValues"))?;
        data.insert("allowedValues".to_string(), json!(allowed));
        let project_id = data
            .get("projectId")
            .and_then(relation_id::read)
            .or_else(|| create_by.props.tenant_id.clone());
        // Its account under either name, kept in the id column for the check and the row.
        let cloud_account_id =
            relation_id::read_into_id_column(data, &CLOUD_ACCOUNT_KEYS, "Cloud Account")?;
        if let Some(project_id) = project_id {
            let key = normalize_cloud_tag_key(&tag_key);
            assert_key_is_free(ctx, &project_id, &key, cloud_account_id.as_deref(), None).await?;
        }
        Ok(OnCreate::new(create_by))
    }

    /// A changed key or account is checked against the project's other rules.
    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let data = &mut update_by.data;
        if data.contains_key("allowedValues") {
            let allowed = allowed_values(data.get("allowedValues"))?;
            data.insert("allowedValues".to_string(), json!(allowed));
        }
        let changes_key = data.get("tagKey").is_some_and(|key| !key.is_null());
        let changes_account = relation_id::is_present(data, &CLOUD_ACCOUNT_KEYS);
        let written_account_id = if changes_account {
            relation_id::read_into_id_column(data, &CLOUD_ACCOUNT_KEYS, "Cloud Account")?
        } else {
            None
        };
        let written_key = if changes_key {
            let key = normalize_required_tag_key(data.get("tagKey"))?;
            data.insert("tagKey".to_string(), Value::String(key.clone()));
            Some(key)
        } else {
            None
        };
        if !changes_key && !changes_account {
            return Ok(OnUpdate::new(update_by));
        }
        let select: Map<String, Value> = [
            ("projectId", true),
            ("tagKey", true),
            ("cloudAccountId", true),
        ]
        .into_iter()
        .map(|(column, on)| (column.to_string(), Value::Bool(on)))
        .collect();
        let rules = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
            .await?;
        for rule in rules {
            let (Some(project_id), Some(id)) = (
                rule.get("projectId").and_then(relation_id::read),
                rule.get("_id").and_then(relation_id::read),
            ) else {
                continue;
            };
            let tag_key = match &written_key {
                Some(key) => key.clone(),
                None => rule
                    .get("tagKey")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
            };
            let cloud_account_id = if changes_account {
                written_account_id.clone()
            } else {
                rule.get("cloudAccountId").and_then(relation_id::read)
            };
            let key = normalize_cloud_tag_key(&tag_key);
            assert_key_is_free(
                ctx,
                &project_id,
                &key,
                cloud_account_id.as_deref(),
                Some(&id),
            )
            .await?;
        }
        Ok(OnUpdate::new(update_by))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_is_one_line_of_at_most_128_characters() {
        assert_eq!(
            normalize_required_tag_key(Some(&json!(" Team "))),
            Ok("Team".to_string())
        );
        for refused in [
            json!(""),
            json!("  "),
            json!("a\nb"),
            json!("a\u{7f}"),
            json!("k".repeat(129)),
            json!(5),
        ] {
            assert_eq!(
                normalize_required_tag_key(Some(&refused)),
                Err(DbError::BadData(CLOUD_REQUIRED_TAG_KEY_ERROR.to_string())),
                "{refused}"
            );
        }
        assert!(normalize_required_tag_key(None).is_err());
        assert_eq!(normalize_cloud_tag_key(" Cost-Center "), "cost-center");
    }

    #[test]
    fn every_allowed_value_that_is_sent_is_kept_once_or_the_write_is_refused() {
        let numbered = |count: usize| (1..=count).map(|n| format!("cc-{n}")).collect::<Vec<_>>();
        let of_length = |length: usize| "x".repeat(length);
        for (sent, kept) in [
            (
                json!("Payments, payments,\n Search ,,"),
                json!(["Payments", "Search"]),
            ),
            (
                json!(["a", 4711, " b ", "A", "", "4711", -1]),
                json!(["a", "4711", "b", "-1"]),
            ),
            (json!([]), json!([])),
            (json!(""), json!([])),
            (json!(null), json!([])),
            (json!(numbered(100)), json!(numbered(100))),
            // A value twice, in another case, is one.
            (
                json!([numbered(100), vec!["CC-1".to_string()]].concat()),
                json!(numbered(100)),
            ),
            (json!([of_length(256)]), json!([of_length(256)])),
        ] {
            assert_eq!(
                allowed_values(Some(&sent)).map(|kept| json!(kept)),
                Ok(kept),
                "{sent}"
            );
        }
        assert_eq!(allowed_values(None), Ok(Vec::new()));
        for (sent, error) in [
            (json!(numbered(101)), TOO_MANY_VALUES_ERROR),
            (json!(numbered(140).join(", ")), TOO_MANY_VALUES_ERROR),
            (json!([of_length(257)]), VALUE_TOO_LONG_ERROR),
            (json!(4711), VALUES_NOT_TEXT_ERROR),
            (json!({ "a": "b" }), VALUES_NOT_TEXT_ERROR),
            (json!(["a", 1.5]), VALUES_NOT_TEXT_ERROR),
            (json!([true]), VALUES_NOT_TEXT_ERROR),
            (json!([null]), VALUES_NOT_TEXT_ERROR),
            (json!([["a"]]), VALUES_NOT_TEXT_ERROR),
        ] {
            assert_eq!(
                allowed_values(Some(&sent)),
                Err(DbError::BadData(error.to_string())),
                "{sent}"
            );
        }
        assert!(TOO_MANY_VALUES_ERROR.contains(&CLOUD_REQUIRED_TAG_MAX_ALLOWED_VALUES.to_string()));
        assert!(VALUE_TOO_LONG_ERROR.contains(&CLOUD_REQUIRED_TAG_VALUE_MAX_LENGTH.to_string()));
    }
}
