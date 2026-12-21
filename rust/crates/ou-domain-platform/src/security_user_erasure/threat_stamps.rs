//! Rewriting threat-intel stamps on an erased person's events
//! (`SecurityUserErasureThreatStamps.ts`, #11230, #11447).
//!
//! Never sends plaintext names to ClickHouse: reads events matching the request's tokens, matches
//! stamps in the worker, and rewrites `threat.indicator_value`, `threat.indicator_id`, and drops
//! `threat.confidence` by `_id` + time window.

use super::events::{
    append_events_stretch, erasable_tokens, event_user_column, push_on_cluster,
    SecurityEventsStretch, SECURITY_EVENTS_LOCAL_TABLE, SECURITY_EVENTS_TABLE,
};
use super::unnaming::ErasedName;
use crate::security_signals::{
    erased_indicator_id_of, ENRICHMENT_CONFIDENCE_ATTRIBUTE, ENRICHMENT_INDICATOR_ID_ATTRIBUTE,
    ENRICHMENT_INDICATOR_VALUE_ATTRIBUTE,
};
use ou_db_ch::{
    to_array_text, ChParamType, ClickHouseClient, ClickHouseError, QuerySettings, SettingValue,
    Statement,
};
use ou_security::log_parsers::scrubbed::{
    erased_user_attribute, find_all_hash_tokens, hashed_user_attribute, scrubbed_user_attributes,
    ScrubbedUserRole, SCRUBBED_USER_ROLES, USER_ERASED_ON_REQUEST,
};
use serde_json::Value;
use std::collections::BTreeMap;
use uuid::Uuid;

/// Page size when scanning stamped events (`STAMPED_EVENTS_PAGE_SIZE`).
pub const STAMPED_EVENTS_PAGE_SIZE: usize = 5000;
/// Most events rewritten in one ClickHouse mutation (`MAX_STAMPS_PER_MUTATION`).
pub const MAX_STAMPS_PER_MUTATION: usize = 1000;
/// Most stamps rewritten in one tell (`MAX_STAMPS_PER_RUN`).
pub const MAX_STAMPS_PER_RUN: usize = 50_000;

/// User attributes for one role on a stamped event.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RoleOfStampedEvent {
    /// Stored user column (`principalUser` / `targetUser`).
    pub user: String,
    /// `oneuptime.<role>_user_hashed_as`.
    pub hashed_as: String,
    /// `oneuptime.<role>_user_scrubbed`.
    pub scrubbed: String,
    /// Whether `oneuptime.<role>_user_erased == "erasure-request"`.
    pub is_erased: bool,
}

/// One stamped event read from ClickHouse (`StampedEventRow`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StampedEventRow {
    /// Event `_id`.
    pub id: String,
    /// Event timestamp in nanoseconds since epoch as decimal string.
    pub time: String,
    /// `attributes['threat.indicator_value']`.
    pub indicator_value: String,
    /// `attributes['threat.confidence']`.
    pub confidence: String,
    /// Principal role state.
    pub principal: RoleOfStampedEvent,
    /// Target role state.
    pub target: RoleOfStampedEvent,
}

impl StampedEventRow {
    fn role(&self, role: ScrubbedUserRole) -> &RoleOfStampedEvent {
        match role {
            ScrubbedUserRole::Principal => &self.principal,
            ScrubbedUserRole::Target => &self.target,
        }
    }
}

/// Planned rewrite for one event's threat-intel stamp (`StampRewrite`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StampRewrite {
    /// Event `_id`.
    pub id: String,
    /// Event time in nanoseconds.
    pub time: String,
    /// Replacement `threat.indicator_value` (what the Hash rule left).
    pub value: String,
    /// Replacement `threat.indicator_id` (`[INDICATOR:<16hex>]`).
    pub indicator_id: String,
}

/// Batched mutation for events sharing `(value, indicator_id)` (`StampsMutation`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StampsMutation {
    /// New `threat.indicator_value`.
    pub value: String,
    /// New `threat.indicator_id`.
    pub indicator_id: String,
    /// Event `_id`s.
    pub ids: Vec<String>,
    /// Earliest event time in nanoseconds.
    pub from_time: String,
    /// Latest event time in nanoseconds.
    pub to_time: String,
}

/// Keyset cursor for scanning stamped events (`StampedEventsCursor`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StampedEventsCursor {
    /// Event time in nanoseconds.
    pub time: String,
    /// Event `_id`.
    pub id: String,
}

fn canonical(value: &str) -> String {
    value.trim().to_lowercase()
}

fn holds_any_token(value: &str, tokens: &[String]) -> bool {
    !value.is_empty()
        && tokens
            .iter()
            .any(|tok| !tok.is_empty() && value.contains(tok.as_str()))
}

fn share_a_token(left: &str, right: &str) -> bool {
    let right_tokens = find_all_hash_tokens(right);
    find_all_hash_tokens(left)
        .iter()
        .any(|tok| right_tokens.contains(tok))
}

fn compare_nanos(a: &str, b: &str) -> std::cmp::Ordering {
    let left = a.parse::<i128>().unwrap_or(0);
    let right = b.parse::<i128>().unwrap_or(0);
    left.cmp(&right)
}

/// `planStampRewrite`: determines whether `row`'s threat-intel stamp belongs to the erased user.
pub fn plan_stamp_rewrite(
    row: &StampedEventRow,
    encryption_secret: &str,
    project_id: Uuid,
    tokens: &[String],
    names: &[ErasedName],
) -> Option<StampRewrite> {
    let stamp = canonical(&row.indicator_value);
    if row.id.is_empty() || stamp.is_empty() {
        return None;
    }
    let project_id_str = project_id.to_string();

    // Stamp already holds a token from an earlier erasure, but still carries threat.confidence.
    if holds_any_token(&row.indicator_value, tokens) {
        if row.confidence.is_empty() {
            return None;
        }
        return Some(StampRewrite {
            id: row.id.clone(),
            time: row.time.clone(),
            value: row.indicator_value.clone(),
            indicator_id: erased_indicator_id_of(
                encryption_secret,
                &project_id_str,
                &row.indicator_value,
            ),
        });
    }

    for role in SCRUBBED_USER_ROLES {
        let user = row.role(role);
        let left: Option<&str> = if holds_any_token(&user.hashed_as, tokens) {
            if canonical(&user.user) == stamp {
                Some(user.hashed_as.as_str())
            } else {
                None
            }
        } else if user.is_erased && holds_any_token(&user.scrubbed, tokens) {
            let matches_name = names.iter().any(|name| {
                canonical(&name.named) == stamp
                    && (name.hashed == user.scrubbed || share_a_token(&name.hashed, &user.scrubbed))
            });
            if matches_name {
                Some(user.scrubbed.as_str())
            } else {
                None
            }
        } else {
            None
        };

        if let Some(left) = left {
            return Some(StampRewrite {
                id: row.id.clone(),
                time: row.time.clone(),
                value: left.to_string(),
                indicator_id: erased_indicator_id_of(encryption_secret, &project_id_str, left),
            });
        }
    }

    None
}

/// `batchStampRewrites`: groups rewrites by `(value, indicator_id)` and chunks up to `max_per_mutation`.
pub fn batch_stamp_rewrites(
    rewrites: &[StampRewrite],
    max_per_mutation: usize,
) -> Vec<StampsMutation> {
    let mut groups: BTreeMap<(String, String), BTreeMap<String, StampRewrite>> = BTreeMap::new();
    for rewrite in rewrites {
        groups
            .entry((rewrite.value.clone(), rewrite.indicator_id.clone()))
            .or_default()
            .insert(rewrite.id.clone(), rewrite.clone());
    }

    let size = max_per_mutation.max(1);
    let mut mutations = Vec::new();
    for group in groups.into_values() {
        let mut ordered: Vec<StampRewrite> = group.into_values().collect();
        ordered.sort_by(|a, b| compare_nanos(&a.time, &b.time).then_with(|| a.id.cmp(&b.id)));
        for chunk in ordered.chunks(size) {
            let Some(first) = chunk.first() else {
                continue;
            };
            let Some(last) = chunk.last() else {
                continue;
            };
            mutations.push(StampsMutation {
                value: first.value.clone(),
                indicator_id: first.indicator_id.clone(),
                ids: chunk.iter().map(|r| r.id.clone()).collect(),
                from_time: first.time.clone(),
                to_time: last.time.clone(),
            });
        }
    }
    mutations
}

fn append_holds_attr_token(stmt: &mut Statement, attr: &str, tokens: &[String]) {
    stmt.push_sql("multiSearchAny(attributes[");
    stmt.push_param(ChParamType::String, attr.to_string());
    stmt.push_sql("], ");
    stmt.push_param(ChParamType::ArrayString, to_array_text(tokens));
    stmt.push_sql(")");
}

fn role_prefix(role: ScrubbedUserRole) -> &'static str {
    match role {
        ScrubbedUserRole::Principal => "principal",
        ScrubbedUserRole::Target => "target",
    }
}

/// Builds the page query for stamped events (`toStampedEventsStatement`).
pub fn to_stamped_events_statement(
    database: &str,
    project_id: Uuid,
    tokens: &[String],
    after: Option<&StampedEventsCursor>,
    stretch: Option<SecurityEventsStretch>,
    limit: usize,
) -> Statement {
    let mut stmt = Statement::from_sql(
        "SELECT _id AS stampedEventId, toString(toUnixTimestamp64Nano(time)) AS stampedEventTime, attributes[",
    );
    stmt.push_param(
        ChParamType::String,
        ENRICHMENT_INDICATOR_VALUE_ATTRIBUTE.to_string(),
    );
    stmt.push_sql("] AS stampedValue, attributes[");
    stmt.push_param(
        ChParamType::String,
        ENRICHMENT_CONFIDENCE_ATTRIBUTE.to_string(),
    );
    stmt.push_sql("] AS stampedConfidence");

    for role in SCRUBBED_USER_ROLES {
        let prefix = role_prefix(role);
        let [_, scrubbed_key, _, _] = scrubbed_user_attributes(role);
        stmt.push_sql(&format!(
            ", {} AS {prefix}StampedUser, attributes[",
            event_user_column(role)
        ));
        stmt.push_param(ChParamType::String, hashed_user_attribute(role).to_string());
        stmt.push_sql(&format!("] AS {prefix}StampedHashedAs, attributes["));
        stmt.push_param(ChParamType::String, scrubbed_key.to_string());
        stmt.push_sql(&format!("] AS {prefix}StampedScrubbed, attributes["));
        stmt.push_param(ChParamType::String, erased_user_attribute(role).to_string());
        stmt.push_sql(&format!("] AS {prefix}StampedErased"));
    }

    stmt.push_sql(" FROM ");
    stmt.push_identifier(database);
    stmt.push_sql(".");
    stmt.push_identifier(SECURITY_EVENTS_TABLE);
    stmt.push_sql(" WHERE projectId = ");
    stmt.push_param(ChParamType::String, project_id.to_string());
    stmt.push_sql(" AND attributes[");
    stmt.push_param(
        ChParamType::String,
        ENRICHMENT_INDICATOR_VALUE_ATTRIBUTE.to_string(),
    );
    stmt.push_sql("] != '' AND ((");

    // Stamp already holding a token, still carrying threat.confidence (#11447).
    append_holds_attr_token(&mut stmt, ENRICHMENT_INDICATOR_VALUE_ATTRIBUTE, tokens);
    stmt.push_sql(" AND attributes[");
    stmt.push_param(
        ChParamType::String,
        ENRICHMENT_CONFIDENCE_ATTRIBUTE.to_string(),
    );
    stmt.push_sql("] != '') OR (NOT ");
    append_holds_attr_token(&mut stmt, ENRICHMENT_INDICATOR_VALUE_ATTRIBUTE, tokens);
    stmt.push_sql(" AND (");

    for role in SCRUBBED_USER_ROLES {
        append_holds_attr_token(&mut stmt, hashed_user_attribute(role), tokens);
        stmt.push_sql(" OR ");
    }

    stmt.push_sql("((");
    for (idx, role) in SCRUBBED_USER_ROLES.iter().enumerate() {
        if idx > 0 {
            stmt.push_sql(" OR ");
        }
        let [_, scrubbed_key, _, _] = scrubbed_user_attributes(*role);
        stmt.push_sql("(attributes[");
        stmt.push_param(
            ChParamType::String,
            erased_user_attribute(*role).to_string(),
        );
        stmt.push_sql("] = ");
        stmt.push_param(ChParamType::String, USER_ERASED_ON_REQUEST.to_string());
        stmt.push_sql(" AND ");
        append_holds_attr_token(&mut stmt, scrubbed_key, tokens);
        stmt.push_sql(")");
    }
    stmt.push_sql(
        ") AND NOT has(arrayMap(observable -> lowerUTF8(observable), observables), lowerUTF8(attributes[",
    );
    stmt.push_param(
        ChParamType::String,
        ENRICHMENT_INDICATOR_VALUE_ATTRIBUTE.to_string(),
    );
    stmt.push_sql("]))))))");

    append_events_stretch(&mut stmt, stretch);

    if let Some(cursor) = after {
        stmt.push_sql(" AND time >= fromUnixTimestamp64Nano(");
        stmt.push_param(ChParamType::Int64, cursor.time.clone());
        stmt.push_sql(") AND (toUnixTimestamp64Nano(time), _id) > (");
        stmt.push_param(ChParamType::Int64, cursor.time.clone());
        stmt.push_sql(", ");
        stmt.push_param(ChParamType::String, cursor.id.clone());
        stmt.push_sql(")");
    }

    stmt.push_sql(" ORDER BY time, _id LIMIT ");
    stmt.push_param(ChParamType::UInt64, limit.max(1).to_string());
    stmt
}

fn text_of(row: &Value, key: &str) -> String {
    row.get(key)
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string()
}

/// Reads one page of candidate stamped events (`readStampedEvents`).
pub async fn read_stamped_events(
    clickhouse: &ClickHouseClient,
    project_id: Uuid,
    tokens: &[String],
    after: Option<&StampedEventsCursor>,
    stretch: Option<SecurityEventsStretch>,
    limit: usize,
    settings: &QuerySettings,
) -> Result<Vec<StampedEventRow>, ClickHouseError> {
    let stmt = to_stamped_events_statement(
        clickhouse.database(),
        project_id,
        tokens,
        after,
        stretch,
        limit,
    );
    let rows = clickhouse
        .query_statement_json_values(&stmt, settings)
        .await?;
    let mut out = Vec::with_capacity(rows.len());
    for row in &rows {
        let read_role = |prefix: &str| RoleOfStampedEvent {
            user: text_of(row, &format!("{prefix}StampedUser")),
            hashed_as: text_of(row, &format!("{prefix}StampedHashedAs")),
            scrubbed: text_of(row, &format!("{prefix}StampedScrubbed")),
            is_erased: text_of(row, &format!("{prefix}StampedErased")) == USER_ERASED_ON_REQUEST,
        };
        out.push(StampedEventRow {
            id: text_of(row, "stampedEventId"),
            time: text_of(row, "stampedEventTime"),
            indicator_value: text_of(row, "stampedValue"),
            confidence: text_of(row, "stampedConfidence"),
            principal: read_role("principal"),
            target: read_role("target"),
        });
    }
    Ok(out)
}

/// `findStampRewrites`: scans all pages up to `max_rewrites`.
#[allow(clippy::too_many_arguments)]
pub async fn find_stamp_rewrites(
    clickhouse: &ClickHouseClient,
    encryption_secret: &str,
    project_id: Uuid,
    tokens: &[String],
    names: &[ErasedName],
    stretch: Option<SecurityEventsStretch>,
    max_rewrites: usize,
    settings: &QuerySettings,
) -> Result<Vec<StampRewrite>, ClickHouseError> {
    let tokens = erasable_tokens(tokens);
    if tokens.is_empty() {
        return Ok(Vec::new());
    }
    let max_rewrites = max_rewrites.max(1);
    let mut rewrites = Vec::new();
    let mut after: Option<StampedEventsCursor> = None;

    loop {
        let rows = read_stamped_events(
            clickhouse,
            project_id,
            &tokens,
            after.as_ref(),
            stretch,
            STAMPED_EVENTS_PAGE_SIZE,
            settings,
        )
        .await?;
        for row in &rows {
            if let Some(rewrite) =
                plan_stamp_rewrite(row, encryption_secret, project_id, &tokens, names)
            {
                rewrites.push(rewrite);
                if rewrites.len() >= max_rewrites {
                    return Ok(rewrites);
                }
            }
            after = Some(StampedEventsCursor {
                time: row.time.clone(),
                id: row.id.clone(),
            });
        }
        if rows.len() < STAMPED_EVENTS_PAGE_SIZE {
            return Ok(rewrites);
        }
    }
}

fn append_stamp_map(stmt: &mut Statement, mutation: &StampsMutation) {
    stmt.push_sql("mapFilter((stampKey, stampValue) -> stampKey != ");
    stmt.push_param(
        ChParamType::String,
        ENRICHMENT_CONFIDENCE_ATTRIBUTE.to_string(),
    );
    stmt.push_sql(", mapUpdate(attributes, map(");
    stmt.push_param(
        ChParamType::String,
        ENRICHMENT_INDICATOR_VALUE_ATTRIBUTE.to_string(),
    );
    stmt.push_sql(", ");
    stmt.push_param(ChParamType::String, mutation.value.clone());
    stmt.push_sql(", ");
    stmt.push_param(
        ChParamType::String,
        ENRICHMENT_INDICATOR_ID_ATTRIBUTE.to_string(),
    );
    stmt.push_sql(", ");
    stmt.push_param(ChParamType::String, mutation.indicator_id.clone());
    stmt.push_sql(")))");
}

/// Builds the `ALTER TABLE ... UPDATE` statement for one stamp batch (`toRewriteStampsStatement`).
pub fn to_rewrite_stamps_statement(
    database: &str,
    cluster: &str,
    project_id: Uuid,
    mutation: &StampsMutation,
) -> Statement {
    let mut stmt = Statement::from_sql("ALTER TABLE ");
    stmt.push_identifier(database);
    stmt.push_sql(".");
    stmt.push_identifier(SECURITY_EVENTS_LOCAL_TABLE);
    push_on_cluster(&mut stmt, cluster);
    stmt.push_sql(" UPDATE attributes = ");
    append_stamp_map(&mut stmt, mutation);
    stmt.push_sql(", attributeKeys = mapKeys(");
    append_stamp_map(&mut stmt, mutation);
    stmt.push_sql(") WHERE projectId = ");
    stmt.push_param(ChParamType::String, project_id.to_string());
    stmt.push_sql(" AND time >= fromUnixTimestamp64Nano(");
    stmt.push_param(ChParamType::Int64, mutation.from_time.clone());
    stmt.push_sql(") AND time <= fromUnixTimestamp64Nano(");
    stmt.push_param(ChParamType::Int64, mutation.to_time.clone());
    stmt.push_sql(") AND _id IN ");
    stmt.push_param(ChParamType::ArrayString, to_array_text(&mutation.ids));
    stmt
}

/// `rewriteStamps`: finds and rewrites up to `max_rewrites` threat-intel stamps in `stretch`.
#[allow(clippy::too_many_arguments)]
pub async fn rewrite_stamps(
    clickhouse: &ClickHouseClient,
    cluster: &str,
    encryption_secret: &str,
    project_id: Uuid,
    tokens: &[String],
    names: &[ErasedName],
    stretch: Option<SecurityEventsStretch>,
    max_rewrites: usize,
    read_settings: &QuerySettings,
    sync_mutations: bool,
) -> Result<u64, ClickHouseError> {
    let rewrites = find_stamp_rewrites(
        clickhouse,
        encryption_secret,
        project_id,
        tokens,
        names,
        stretch,
        max_rewrites,
        read_settings,
    )
    .await?;

    let mut mut_settings = QuerySettings::default();
    if sync_mutations {
        mut_settings
            .additional_settings
            .insert("mutations_sync".to_string(), SettingValue::Int(1));
    }

    let mut changed = 0u64;
    for mutation in batch_stamp_rewrites(&rewrites, MAX_STAMPS_PER_MUTATION) {
        let stmt =
            to_rewrite_stamps_statement(clickhouse.database(), cluster, project_id, &mutation);
        clickhouse.execute_statement(&stmt, &mut_settings).await?;
        changed = changed.saturating_add(mutation.ids.len() as u64);
    }
    Ok(changed)
}

/// `hasStampsLeft`: checks whether any threat-intel stamp about the erased person remains.
#[allow(clippy::too_many_arguments)]
pub async fn has_stamps_left(
    clickhouse: &ClickHouseClient,
    encryption_secret: &str,
    project_id: Uuid,
    tokens: &[String],
    names: &[ErasedName],
    stretch: Option<SecurityEventsStretch>,
    settings: &QuerySettings,
) -> Result<bool, ClickHouseError> {
    Ok(!find_stamp_rewrites(
        clickhouse,
        encryption_secret,
        project_id,
        tokens,
        names,
        stretch,
        1,
        settings,
    )
    .await?
    .is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plan_and_batch_stamp_rewrites_cover_tokenized_target_and_erased_scrubbed_roles() {
        let pid = Uuid::nil();
        let secret = "stamp-secret";
        let tok = "[HASHED:0123456789abcdef]".to_string();
        let names = vec![ErasedName {
            named: "alice@acme.com".to_string(),
            hashed: format!("auth0|{tok}"),
        }];

        // Empty id or empty stamp -> None
        let empty = StampedEventRow {
            id: String::new(),
            time: "100".to_string(),
            indicator_value: "alice@acme.com".to_string(),
            confidence: String::new(),
            principal: RoleOfStampedEvent::default(),
            target: RoleOfStampedEvent::default(),
        };
        assert!(
            plan_stamp_rewrite(&empty, secret, pid, std::slice::from_ref(&tok), &names).is_none()
        );

        // Already tokenized without confidence -> None; with confidence -> rewrite
        let tok_clean = StampedEventRow {
            id: "e1".to_string(),
            time: "200".to_string(),
            indicator_value: tok.clone(),
            confidence: String::new(),
            principal: RoleOfStampedEvent::default(),
            target: RoleOfStampedEvent::default(),
        };
        assert!(
            plan_stamp_rewrite(&tok_clean, secret, pid, std::slice::from_ref(&tok), &names)
                .is_none()
        );

        let tok_conf = StampedEventRow {
            confidence: "90".to_string(),
            ..tok_clean
        };
        let rw_conf =
            plan_stamp_rewrite(&tok_conf, secret, pid, std::slice::from_ref(&tok), &names);
        assert!(rw_conf.is_some());

        // Target role match + principal mismatch -> rewrites using target.hashed_as
        let target_row = StampedEventRow {
            id: "e2".to_string(),
            time: "150".to_string(),
            indicator_value: "ALICE@acme.com".to_string(),
            confidence: "80".to_string(),
            principal: RoleOfStampedEvent {
                user: "bob@acme.com".to_string(),
                hashed_as: tok.clone(),
                scrubbed: String::new(),
                is_erased: false,
            },
            target: RoleOfStampedEvent {
                user: "alice@acme.com".to_string(),
                hashed_as: tok.clone(),
                scrubbed: String::new(),
                is_erased: false,
            },
        };
        let rw_target =
            plan_stamp_rewrite(&target_row, secret, pid, std::slice::from_ref(&tok), &names);
        assert!(rw_target.is_some());

        // Already erased + share_a_token scrubbed match -> rewrites using scrubbed value
        let erased_row = StampedEventRow {
            id: "e3".to_string(),
            time: "100".to_string(),
            indicator_value: "alice@acme.com".to_string(),
            confidence: String::new(),
            principal: RoleOfStampedEvent {
                user: tok.clone(),
                hashed_as: String::new(),
                scrubbed: format!("prefix|{tok}"),
                is_erased: true,
            },
            target: RoleOfStampedEvent::default(),
        };
        let rw_erased =
            plan_stamp_rewrite(&erased_row, secret, pid, std::slice::from_ref(&tok), &names);
        assert_eq!(
            rw_erased.as_ref().map(|r| r.value.as_str()),
            Some(format!("prefix|{tok}").as_str())
        );

        // Batch sorting by nanos and chunking
        let mut rewrites = Vec::new();
        if let Some(a) = rw_conf {
            rewrites.push(a);
        }
        if let Some(b) = rw_target {
            rewrites.push(b);
        }
        let batches = batch_stamp_rewrites(&rewrites, 1);
        assert_eq!(batches.len(), 2);
        assert_eq!(batches[0].from_time, "150");
        assert_eq!(batches[1].from_time, "200");
    }
}
