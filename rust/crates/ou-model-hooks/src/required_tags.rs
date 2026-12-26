//! The hooks of a tag every resource of a project's clouds must carry
//! (`CloudRequiredTagService`, `Types/Cloud/CloudRequiredTags`): a key trimmed, no longer
//! than a cloud's cost keeps one and on one line; allowed values trimmed and kept once
//! whatever their case; and one rule a key and scope - the project's own, and each
//! account's - whatever the key's case, as the resources' keys are matched.

use crate::js;
use async_trait::async_trait;
use ou_db_pg::relation_id;
use ou_db_pg::{
    CreateBy, DbError, HookContext, InteractionProps, ModelHooks, OnCreate, OnUpdate, UpdateBy,
};
use serde_json::{json, Map, Value};

/// `CLOUD_REQUIRED_TAG_KEY_ERROR`.
pub const CLOUD_REQUIRED_TAG_KEY_ERROR: &str =
    "A required tag needs a key, such as team or cost-center, of at most 128 characters on one line.";
/// `CLOUD_REQUIRED_TAG_DUPLICATE_ERROR`.
pub const CLOUD_REQUIRED_TAG_DUPLICATE_ERROR: &str =
    "This tag is already required here. Edit that one instead.";
/// The longest key a rule may require.
pub const CLOUD_REQUIRED_TAG_KEY_MAX_LENGTH: usize = 128;
/// The longest allowed value a rule keeps.
pub const CLOUD_REQUIRED_TAG_VALUE_MAX_LENGTH: usize = 256;
/// The most allowed values a rule keeps.
pub const CLOUD_REQUIRED_TAG_MAX_ALLOWED_VALUES: usize = 100;
/// `CLOUD_REQUIRED_TAG_ALLOWED_VALUES_ERROR`: said when a save's allowed values
/// cannot all be kept, rather than keeping some of them in silence.
pub const CLOUD_REQUIRED_TAG_ALLOWED_VALUES_ERROR: &str =
    "A required tag may allow at most 100 values, each at most 256 characters of text. Empty: any value.";

/// The account a rule is for, under either name a write may give it.
const CLOUD_ACCOUNT_KEYS: [&str; 2] = ["cloudAccountId", "cloudAccount"];
/// The rules read at a time while looking for one of a key.
const PAGE: u32 = 100;

/// `normalizeRequiredTagKey`: a key a person may require - trimmed, one line, not too long.
pub fn normalize_required_tag_key(value: Option<&Value>) -> Result<String, DbError> {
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

/// `parseCloudTagAllowedValues`: a list or text, one value a line or between commas, each
/// trimmed and kept once whatever its case. A save that names more values than a rule
/// keeps, a value longer than one may be, or a value that is not text is refused whole:
/// keeping the first hundred, cutting a value short or dropping a number would leave a
/// rule that allows something other than what was asked - an empty list, any value at all.
pub fn parse_cloud_tag_allowed_values(value: Option<&Value>) -> Result<Vec<String>, DbError> {
    let refuse = || DbError::BadData(CLOUD_REQUIRED_TAG_ALLOWED_VALUES_ERROR.to_string());
    let entries: Vec<&str> = match value {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(items)) => items
            .iter()
            .map(|item| item.as_str().ok_or_else(refuse))
            .collect::<Result<Vec<&str>, DbError>>()?,
        Some(Value::String(text)) => text.split([',', '\n']).collect(),
        Some(_) => return Err(refuse()),
    };
    let mut seen: Vec<String> = Vec::new();
    let mut values = Vec::new();
    for entry in entries {
        let value = js::trim(entry);
        if js::length(value) > CLOUD_REQUIRED_TAG_VALUE_MAX_LENGTH {
            return Err(refuse());
        }
        let folded = value.to_lowercase();
        if value.is_empty() || seen.contains(&folded) {
            continue;
        }
        seen.push(folded);
        values.push(value.to_string());
        if values.len() > CLOUD_REQUIRED_TAG_MAX_ALLOWED_VALUES {
            return Err(refuse());
        }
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
        let allowed = parse_cloud_tag_allowed_values(data.get("allowedValues"))?;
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
            let allowed = parse_cloud_tag_allowed_values(data.get("allowedValues"))?;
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
    fn allowed_values_are_kept_once_whatever_their_case() {
        assert_eq!(
            parse_cloud_tag_allowed_values(Some(&json!("Payments, payments,\n Search ,,"))),
            Ok(vec!["Payments".to_string(), "Search".to_string()])
        );
        assert_eq!(
            parse_cloud_tag_allowed_values(Some(&json!(["a", " b ", "A"]))),
            Ok(vec!["a".to_string(), "b".to_string()])
        );
        assert_eq!(parse_cloud_tag_allowed_values(None), Ok(Vec::new()));
        assert_eq!(
            parse_cloud_tag_allowed_values(Some(&Value::Null)),
            Ok(Vec::new())
        );
        let hundred: Vec<String> = (0..100).map(|n| format!("v{n}")).collect();
        assert_eq!(
            parse_cloud_tag_allowed_values(Some(&json!(hundred)))
                .map(|values| values.len()),
            Ok(100)
        );
    }

    #[test]
    fn allowed_values_that_cannot_all_be_kept_are_refused_not_cut() {
        let refused = Err(DbError::BadData(
            CLOUD_REQUIRED_TAG_ALLOWED_VALUES_ERROR.to_string(),
        ));
        // More values than a rule keeps: the rest are not dropped in silence.
        let many: Vec<String> = (0..101).map(|n| format!("v{n}")).collect();
        assert_eq!(parse_cloud_tag_allowed_values(Some(&json!(many))), refused);
        // A value longer than one may be is not cut to a value that matches nothing.
        assert_eq!(
            parse_cloud_tag_allowed_values(Some(&json!(["x".repeat(257)]))),
            refused
        );
        // A number is not dropped: a list of them must not become "any value".
        assert_eq!(
            parse_cloud_tag_allowed_values(Some(&json!([4711]))),
            refused
        );
        assert_eq!(
            parse_cloud_tag_allowed_values(Some(&json!(["a", 1]))),
            refused
        );
        // Nor is a value that is neither a list nor text.
        assert_eq!(parse_cloud_tag_allowed_values(Some(&json!(7))), refused);
    }
}
