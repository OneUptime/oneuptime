//! Rust port of `WithholdAuditRecordNamesInSecurityEvents` (`#10663`):
//!
//! - PostgreSQL (`AuditRecordNameCopies.ts`): rewords every copy of an audit
//!   log security event across the 8 tables that store samples or event
//!   snapshots, for projects with `SecurityTelemetrySource.kind = 'audit-log'`.
//! - ClickHouse (`AuditRecordNamesRepair.ts`): queues one async `ALTER TABLE`
//!   mutation on `SecurityEventItemV1Local` to withhold `audit.resource_name`
//!   and reword `message` and `targetResource`.

use crate::error_text;
use crate::migrations_18x::clickhouse::table_exists;
use crate::migrations_18x::ClickHouseMigrationContext;
use ou_markdown::FeedMarkdown;
use serde_json::{Map, Value};
use sqlx::{PgPool, Row};
use std::collections::BTreeMap;
use uuid::Uuid;

const PAGE_SIZE: i64 = 500;
const FIRST_ID: Uuid = Uuid::nil();

const SECURITY_EVENT_STORAGE_TABLE: &str = "SecurityEventItemV1Local";
const AUDIT_LOG_SOURCE_KIND: &str = "audit-log";
const SECURITY_TELEMETRY_VENDOR_NAME: &str = "OneUptime";
const AUDIT_LOG_PRODUCT_NAME: &str = "OneUptime Audit Log";
const SECURITY_LOG_SOURCE_ATTRIBUTE: &str = "oneuptime.source";
const AUDIT_RECORD_NAMES_EARLIEST_EVENT_TIME: &str = "2026-10-20 00:00:00";

const ATTR_RESOURCE_TYPE: &str = "audit.resource_type";
const ATTR_RESOURCE_ID: &str = "audit.resource_id";
const ATTR_RESOURCE_NAME: &str = "audit.resource_name";
const ATTR_ACTION: &str = "audit.action";
const ATTR_MCP_CLIENT_NAME: &str = "audit.mcp_client_name";

const API_KEY: &str = "API Key";
const CUSTOM_ROLE: &str = "Custom Role";
const API_KEY_CUSTOM_ROLE: &str = "API Key Custom Role";
const TEAM_CUSTOM_ROLE: &str = "Team Custom Role";
const TEAM: &str = "Team";
const MCP_CLIENT_AUTHORIZATION: &str = "MCP Client Authorization";
const PACKET_CAPTURE: &str = "Packet Capture";
const PROTECTED_ENTITY: &str = "Protected Entity";
const AUDIT_LOG_EXPORT: &str = "Audit Log Export";
const SECURITY_PLAYBOOK: &str = "Security Playbook";

/// All 10 resource types reported by the audit log security scan; every one
/// has its record name withheld (`AuditRecordNamesGuard.test.ts`).
pub(crate) const AUDIT_SECURITY_RESOURCE_TYPES: &[&str] = &[
    API_KEY,
    CUSTOM_ROLE,
    API_KEY_CUSTOM_ROLE,
    TEAM_CUSTOM_ROLE,
    TEAM,
    MCP_CLIENT_AUTHORIZATION,
    PACKET_CAPTURE,
    PROTECTED_ENTITY,
    AUDIT_LOG_EXPORT,
    SECURITY_PLAYBOOK,
];

const SAMPLE_EVENT_PREFIXES: &[&str] = &["Sample event: ", "**Message:** "];

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AuditChangeSaying {
    pub resource_type: &'static str,
    pub action: &'static str,
    pub named: String,
    pub unnamed: String,
}

fn verb_of(action: &str) -> &'static str {
    match action {
        "Create" => "created",
        "Delete" => "deleted",
        "Download" => "downloaded",
        _ => "changed",
    }
}

fn classify_pair(resource_type: &str, action: &str) -> bool {
    matches!(
        (resource_type, action),
        (API_KEY, "Create" | "Delete")
            | (
                CUSTOM_ROLE | API_KEY_CUSTOM_ROLE | TEAM_CUSTOM_ROLE,
                "Create" | "Update" | "Delete"
            )
            | (TEAM, "Create" | "Update" | "Delete")
            | (MCP_CLIENT_AUTHORIZATION, "Create")
            | (PACKET_CAPTURE, "Download")
            | (PROTECTED_ENTITY, "Update" | "Delete")
            | (AUDIT_LOG_EXPORT, "Create" | "Update" | "Delete")
            | (SECURITY_PLAYBOOK, "Delete")
    )
}

fn audit_change_words(resource_type: &str, action: &str) -> Option<(String, String)> {
    if resource_type == API_KEY_CUSTOM_ROLE || resource_type == TEAM_CUSTOM_ROLE {
        let holder = if resource_type == API_KEY_CUSTOM_ROLE {
            "an API key"
        } else {
            "a team"
        };
        let said = if action == "Delete" {
            format!("took a custom role away from {holder}")
        } else {
            format!("gave {holder} a custom role")
        };
        return Some((said.clone(), said));
    }

    let (the, a) = match resource_type {
        API_KEY => ("the API key", "an API key"),
        CUSTOM_ROLE => ("the custom role", "a custom role"),
        TEAM => ("the team", "a team"),
        MCP_CLIENT_AUTHORIZATION => ("the MCP client", "an MCP client"),
        PACKET_CAPTURE => ("the packet capture", "a packet capture"),
        PROTECTED_ENTITY => ("the protected entity", "a protected entity"),
        AUDIT_LOG_EXPORT => ("the audit log export", "an audit log export"),
        SECURITY_PLAYBOOK => ("the security playbook", "a security playbook"),
        _ => return None,
    };
    let verb = match resource_type {
        MCP_CLIENT_AUTHORIZATION => "authorized",
        PACKET_CAPTURE => "downloaded",
        _ => verb_of(action),
    };
    Some((format!("{verb} {the}"), format!("{verb} {a}")))
}

/// Every audit-change saying, ordered longest `named` first (`getAuditChangeSayings`).
pub(crate) fn audit_change_sayings() -> Vec<AuditChangeSaying> {
    let actions = ["Create", "Update", "Delete", "Download"];
    let mut sayings = Vec::new();
    for &resource_type in AUDIT_SECURITY_RESOURCE_TYPES {
        for action in actions {
            if !classify_pair(resource_type, action) {
                continue;
            }
            if let Some((named, unnamed)) = audit_change_words(resource_type, action) {
                sayings.push(AuditChangeSaying {
                    resource_type,
                    action,
                    named,
                    unnamed,
                });
            }
        }
    }
    sayings.sort_by_key(|a| std::cmp::Reverse(a.named.len()));
    sayings
}

fn named_words_needle(named: &str) -> String {
    format!(" {named} \"")
}

fn quote_audit_record_name(name: &str) -> String {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let count = trimmed.chars().count();
    let cut = if count <= 120 {
        trimmed.to_string()
    } else {
        let mut s: String = trimmed.chars().take(119).collect();
        s.push('…');
        s
    };
    format!(" \"{cut}\"")
}

fn reword_with(message: &str, named: &str, unnamed: &str) -> Option<String> {
    let needle = named_words_needle(named);
    let at = message.rfind(&needle)?;
    if !message.ends_with('"') || message.len() <= at + needle.len() {
        return None;
    }
    Some(format!("{} {unnamed}", &message[..at]))
}

pub(crate) fn withhold_audit_record_name_in_message(
    message: &str,
    resource_type: &str,
    action: &str,
    resource_name: &str,
    mcp_client_name: &str,
) -> String {
    if resource_type == MCP_CLIENT_AUTHORIZATION && !mcp_client_name.trim().is_empty() {
        return message.to_string();
    }
    let Some((named, unnamed)) = audit_change_words(resource_type, action) else {
        return message.to_string();
    };
    let quoted = quote_audit_record_name(resource_name);
    if !quoted.is_empty() {
        let tail = format!(" {named}{quoted}");
        if let Some(prefix) = message.strip_suffix(&tail) {
            return format!("{prefix} {unnamed}");
        }
    }
    reword_with(message, &named, &unnamed).unwrap_or_else(|| message.to_string())
}

pub(crate) fn withhold_audit_record_name_in_sentence(sentence: &str) -> String {
    let mut best: Option<(usize, String)> = None;
    for saying in audit_change_sayings() {
        if saying.resource_type == MCP_CLIENT_AUTHORIZATION {
            continue;
        }
        let needle = named_words_needle(&saying.named);
        let Some(at) = sentence.rfind(&needle) else {
            continue;
        };
        if let Some(reworded) = reword_with(sentence, &saying.named, &saying.unnamed) {
            if best.as_ref().is_none_or(|(best_at, _)| at > *best_at) {
                best = Some((at, reworded));
            }
        }
    }
    best.map_or_else(|| sentence.to_string(), |(_, s)| s)
}

fn strip_code_span(quoted_sample: &str) -> Option<&str> {
    let backticks = quoted_sample.bytes().take_while(|&b| b == b'`').count();
    let (fence, fenced) = quoted_sample.split_at(backticks);
    if fence.is_empty() {
        return None;
    }
    let middle = fenced.strip_suffix(fence)?;
    if let Some(stripped) = middle.strip_prefix(' ').and_then(|s| s.strip_suffix(' ')) {
        Some(stripped)
    } else {
        Some(middle)
    }
}

fn withhold_in_quoted_sample(quoted_sample: &str) -> String {
    if let Some(inside) = strip_code_span(quoted_sample) {
        let reworded = withhold_audit_record_name_in_sentence(inside);
        if reworded == inside {
            quoted_sample.to_string()
        } else {
            FeedMarkdown::code(&reworded).into_string()
        }
    } else {
        withhold_audit_record_name_in_sentence(quoted_sample)
    }
}

pub(crate) fn withhold_audit_record_names_in_sample_lines(text: &str) -> String {
    if text.is_empty() || !SAMPLE_EVENT_PREFIXES.iter().any(|p| text.contains(p)) {
        return text.to_string();
    }
    text.split('\n')
        .map(|line| {
            for prefix in SAMPLE_EVENT_PREFIXES {
                if let Some(at) = line.find(prefix) {
                    let before = &line[..at + prefix.len()];
                    let sample = &line[at + prefix.len()..];
                    let trimmed_end = sample.trim_end();
                    let trailing = &sample[trimmed_end.len()..];
                    return format!(
                        "{before}{}{trailing}",
                        withhold_in_quoted_sample(trimmed_end)
                    );
                }
            }
            line.to_string()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub(crate) fn withhold_audit_record_names_in_each_line(text: &str) -> String {
    if text.is_empty() {
        return String::new();
    }
    text.split('\n')
        .map(|line| {
            let trimmed_end = line.trim_end();
            let trailing = &line[trimmed_end.len()..];
            format!(
                "{}{trailing}",
                withhold_audit_record_name_in_sentence(trimmed_end)
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn text_of(obj: &Map<String, Value>, key: &str) -> String {
    obj.get(key)
        .and_then(Value::as_str)
        .map(|s| s.trim().to_string())
        .unwrap_or_default()
}

fn describe_audit_target(resource_type: &str, resource_id: &str) -> String {
    let rt = resource_type.trim();
    let rid = resource_id.trim();
    match (rt.is_empty(), rid.is_empty()) {
        (true, true) => String::new(),
        (false, true) => rt.to_string(),
        (true, false) => rid.to_string(),
        (false, false) => format!("{rt}: {rid}"),
    }
}

fn withhold_snapshot(snapshot: &Map<String, Value>) -> Option<Map<String, Value>> {
    let attrs = snapshot.get("attributes").and_then(Value::as_object)?;
    let is_audit_logs = attrs
        .get(SECURITY_LOG_SOURCE_ATTRIBUTE)
        .and_then(Value::as_str)
        == Some(AUDIT_LOG_SOURCE_KIND)
        || (snapshot.get("vendorName").and_then(Value::as_str)
            == Some(SECURITY_TELEMETRY_VENDOR_NAME)
            && snapshot.get("productName").and_then(Value::as_str) == Some(AUDIT_LOG_PRODUCT_NAME));
    let resource_name = text_of(attrs, ATTR_RESOURCE_NAME);
    if !is_audit_logs || resource_name.is_empty() {
        return None;
    }
    let resource_type = text_of(attrs, ATTR_RESOURCE_TYPE);
    if resource_type.is_empty() || !AUDIT_SECURITY_RESOURCE_TYPES.contains(&resource_type.as_str())
    {
        return None;
    }

    let mut next_attrs = attrs.clone();
    next_attrs.remove(ATTR_RESOURCE_NAME);

    let message = snapshot
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or("");
    let reworded_message = withhold_audit_record_name_in_message(
        message,
        &resource_type,
        &text_of(attrs, ATTR_ACTION),
        &resource_name,
        &text_of(attrs, ATTR_MCP_CLIENT_NAME),
    );

    let mut next = snapshot.clone();
    next.insert("message".to_string(), Value::String(reworded_message));
    next.insert("attributes".to_string(), Value::Object(next_attrs));
    if snapshot.contains_key("targetResource") {
        let target = describe_audit_target(&resource_type, &text_of(attrs, ATTR_RESOURCE_ID));
        next.insert("targetResource".to_string(), Value::String(target));
    }
    Some(next)
}

fn evidence_name_from_snapshot(snapshot: &Map<String, Value>) -> String {
    let message = text_of(snapshot, "message");
    if !message.is_empty() {
        let count = message.chars().count();
        if count > 500 {
            let mut s: String = message.chars().take(499).collect();
            s.push('…');
            return s;
        }
        return message;
    }
    let class_name = text_of(snapshot, "className");
    let activity_name = text_of(snapshot, "activityName");
    let parts: Vec<&str> = [class_name.as_str(), activity_name.as_str()]
        .into_iter()
        .filter(|p| !p.is_empty())
        .collect();
    if parts.is_empty() {
        "Security event".to_string()
    } else {
        parts.join(": ")
    }
}

fn reword_matched_events(value: &Value) -> Option<Value> {
    let obj = value.as_object()?;
    let events = obj.get("events").and_then(Value::as_array)?;
    let mut changed = false;
    let mut out = Vec::with_capacity(events.len());
    for event in events {
        if let Some(reworded) = event.as_object().and_then(withhold_snapshot) {
            changed = true;
            out.push(Value::Object(reworded));
        } else {
            out.push(event.clone());
        }
    }
    if !changed {
        return None;
    }
    let mut next = obj.clone();
    next.insert("events".to_string(), Value::Array(out));
    Some(Value::Object(next))
}

#[derive(Debug, Clone, Copy)]
enum RewordKind {
    Sentence,
    SampleLines,
    EachLine,
    MatchedEvents,
    EventSnapshot,
    EvidenceName,
}

struct CopyColumn {
    column: &'static str,
    kind: RewordKind,
}

struct CopyTable {
    table: &'static str,
    candidates: &'static str,
    columns: &'static [CopyColumn],
}

const COPY_TABLES: &[CopyTable] = &[
    CopyTable {
        table: "SecurityDetection",
        candidates: r#"("sampleMessage" LIKE '%"' OR "description" LIKE '%Sample event: %' OR "matchedEvents"::text LIKE '%audit.resource\_name%')"#,
        columns: &[
            CopyColumn {
                column: "sampleMessage",
                kind: RewordKind::Sentence,
            },
            CopyColumn {
                column: "description",
                kind: RewordKind::SampleLines,
            },
            CopyColumn {
                column: "matchedEvents",
                kind: RewordKind::MatchedEvents,
            },
        ],
    },
    CopyTable {
        table: "SecurityCase",
        candidates: r#"("description" LIKE '%Sample event: %' OR "description" LIKE '%**Message:** %')"#,
        columns: &[CopyColumn {
            column: "description",
            kind: RewordKind::SampleLines,
        }],
    },
    CopyTable {
        table: "Alert",
        candidates: r#""description" LIKE '%Sample event: %'"#,
        columns: &[CopyColumn {
            column: "description",
            kind: RewordKind::SampleLines,
        }],
    },
    CopyTable {
        table: "AlertFeed",
        candidates: r#""alertFeedEventType" = 'AlertCreated' AND "feedInfoInMarkdown" LIKE '%Sample event: %'"#,
        columns: &[CopyColumn {
            column: "feedInfoInMarkdown",
            kind: RewordKind::SampleLines,
        }],
    },
    CopyTable {
        table: "Incident",
        candidates: r#""description" LIKE '%Sample event: %'"#,
        columns: &[CopyColumn {
            column: "description",
            kind: RewordKind::SampleLines,
        }],
    },
    CopyTable {
        table: "IncidentFeed",
        candidates: r#""incidentFeedEventType" = 'IncidentCreated' AND "feedInfoInMarkdown" LIKE '%Sample event: %'"#,
        columns: &[CopyColumn {
            column: "feedInfoInMarkdown",
            kind: RewordKind::SampleLines,
        }],
    },
    CopyTable {
        table: "SecurityCaseEvidence",
        candidates: r#""eventSnapshot"::text LIKE '%audit.resource\_name%'"#,
        columns: &[
            CopyColumn {
                column: "name",
                kind: RewordKind::EvidenceName,
            },
            CopyColumn {
                column: "eventSnapshot",
                kind: RewordKind::EventSnapshot,
            },
        ],
    },
    CopyTable {
        table: "SecurityCaseFeed",
        candidates: r#""securityCaseFeedEventType" = 'Evidence' AND "moreInformationInMarkdown" LIKE '%"%'"#,
        columns: &[CopyColumn {
            column: "moreInformationInMarkdown",
            kind: RewordKind::EachLine,
        }],
    },
];

async fn reword_copy_table(
    pool: &PgPool,
    project_id: Uuid,
    spec: &CopyTable,
) -> Result<usize, String> {
    let mut select_cols = vec![r#""_id""#.to_string()];
    for col in spec.columns {
        select_cols.push(format!(r#""{}""#, col.column));
    }
    let select_sql = format!(
        r#"SELECT {} FROM "{}" WHERE "projectId" = $1 AND "_id" > $2 AND {} ORDER BY "_id" ASC LIMIT {PAGE_SIZE}"#,
        select_cols.join(", "),
        spec.table,
        spec.candidates
    );

    let mut after = FIRST_ID;
    let mut changed_rows = 0usize;

    loop {
        let rows = sqlx::query(sqlx::AssertSqlSafe(select_sql.as_str()))
            .bind(project_id)
            .bind(after)
            .fetch_all(pool)
            .await
            .map_err(error_text)?;

        if rows.is_empty() {
            break;
        }
        let page_len = rows.len();

        for row in rows {
            let id: Uuid = row.try_get("_id").map_err(error_text)?;
            after = id;

            let mut updates: BTreeMap<&str, (bool, Value)> = BTreeMap::new();
            let snapshot_val: Option<Value> = if spec.table == "SecurityCaseEvidence" {
                row.try_get::<Option<Value>, _>("eventSnapshot")
                    .map_err(error_text)?
            } else {
                None
            };

            for col in spec.columns {
                match col.kind {
                    RewordKind::Sentence => {
                        if let Some(before) = row
                            .try_get::<Option<String>, _>(col.column)
                            .map_err(error_text)?
                        {
                            let next = withhold_audit_record_name_in_sentence(&before);
                            if next != before {
                                updates.insert(col.column, (false, Value::String(next)));
                            }
                        }
                    }
                    RewordKind::SampleLines => {
                        if let Some(before) = row
                            .try_get::<Option<String>, _>(col.column)
                            .map_err(error_text)?
                        {
                            let next = withhold_audit_record_names_in_sample_lines(&before);
                            if next != before {
                                updates.insert(col.column, (false, Value::String(next)));
                            }
                        }
                    }
                    RewordKind::EachLine => {
                        if let Some(before) = row
                            .try_get::<Option<String>, _>(col.column)
                            .map_err(error_text)?
                        {
                            let next = withhold_audit_record_names_in_each_line(&before);
                            if next != before {
                                updates.insert(col.column, (false, Value::String(next)));
                            }
                        }
                    }
                    RewordKind::MatchedEvents => {
                        if let Some(before) = row
                            .try_get::<Option<Value>, _>(col.column)
                            .map_err(error_text)?
                        {
                            if let Some(next) = reword_matched_events(&before) {
                                updates.insert(col.column, (true, next));
                            }
                        }
                    }
                    RewordKind::EventSnapshot => {
                        if let Some(ref before) = snapshot_val {
                            if let Some(next) = before.as_object().and_then(withhold_snapshot) {
                                updates.insert(col.column, (true, Value::Object(next)));
                            }
                        }
                    }
                    RewordKind::EvidenceName => {
                        if let Some(before) = row
                            .try_get::<Option<String>, _>(col.column)
                            .map_err(error_text)?
                        {
                            if let Some(withheld) = snapshot_val
                                .as_ref()
                                .and_then(Value::as_object)
                                .and_then(withhold_snapshot)
                            {
                                let next = evidence_name_from_snapshot(&withheld);
                                if next != before {
                                    updates.insert(col.column, (false, Value::String(next)));
                                }
                            }
                        }
                    }
                }
            }

            if updates.is_empty() {
                continue;
            }

            let mut sets = Vec::with_capacity(updates.len());
            let mut vals: Vec<(bool, Value)> = Vec::with_capacity(updates.len());
            for (idx, (col_name, (is_json, val))) in updates.into_iter().enumerate() {
                let cast = if is_json { "::jsonb" } else { "" };
                sets.push(format!(r#""{col_name}" = ${}{cast}"#, idx + 2));
                vals.push((is_json, val));
            }
            let update_sql = format!(
                r#"UPDATE "{}" SET {} WHERE "_id" = $1"#,
                spec.table,
                sets.join(", ")
            );
            let mut q = sqlx::query(sqlx::AssertSqlSafe(update_sql.as_str())).bind(id);
            for (is_json, val) in vals {
                if is_json {
                    q = q.bind(val);
                } else {
                    q = q.bind(val.as_str().unwrap_or_default().to_string());
                }
            }
            q.execute(pool).await.map_err(error_text)?;
            changed_rows += 1;
        }

        if (page_len as i64) < PAGE_SIZE {
            break;
        }
    }

    Ok(changed_rows)
}

fn ch_literal(value: &str) -> String {
    let escaped = value.replace('\\', "\\\\").replace('\'', "\\'");
    format!("'{escaped}'")
}

fn ch_attr(key: &str) -> String {
    format!("attributes[{}]", ch_literal(key))
}

fn ch_last_position(needle: &str) -> String {
    let lit = ch_literal(needle);
    format!("(length(message) - position(reverse(message), reverse({lit})) - length({lit}) + 2)")
}

fn ch_quoted_name_expr() -> String {
    let name = format!("trimBoth({})", ch_attr(ATTR_RESOURCE_NAME));
    format!(
        "concat(' \"', if(lengthUTF8({name}) <= 120, {name}, concat(substringUTF8({name}, 1, 119), '…')), '\"')"
    )
}

/// Builds the ClickHouse `ALTER TABLE ... UPDATE` repair statement
/// (`AuditRecordNamesRepair.repairStatement`).
pub(crate) fn clickhouse_repair_statement(db: &str, cluster: &str) -> String {
    let ty = ch_attr(ATTR_RESOURCE_TYPE);
    let action = ch_attr(ATTR_ACTION);
    let quoted_name = ch_quoted_name_expr();

    let mut branches: Vec<String> = vec![
        format!(
            "{ty} = {} AND {} != ''",
            ch_literal(MCP_CLIENT_AUTHORIZATION),
            ch_attr(ATTR_MCP_CLIENT_NAME)
        ),
        "message".to_string(),
    ];

    for saying in audit_change_sayings() {
        let is_this_change = format!(
            "{ty} = {} AND {action} = {}",
            ch_literal(saying.resource_type),
            ch_literal(saying.action)
        );
        let unnamed = ch_literal(&format!(" {}", saying.unnamed));
        let tail = format!(
            "concat({}, {quoted_name})",
            ch_literal(&format!(" {}", saying.named))
        );
        branches.push(format!("{is_this_change} AND endsWith(message, {tail})"));
        branches.push(format!(
            "concat(substring(message, 1, length(message) - length({tail})), {unnamed})"
        ));

        let needle = named_words_needle(&saying.named);
        let lit = ch_literal(&needle);
        let at = ch_last_position(&needle);
        branches.push(format!(
            "{is_this_change} AND endsWith(message, '\"') AND position(message, {lit}) > 0 AND length(message) > {at} - 1 + length({lit})"
        ));
        branches.push(format!(
            "concat(substring(message, 1, {at} - 1), {unnamed})"
        ));
    }
    branches.push("message".to_string());
    let message_expr = format!("multiIf({})", branches.join(", "));

    let id = ch_attr(ATTR_RESOURCE_ID);
    let target_expr = format!("if({id} != '', concat({ty}, ': ', {id}), {ty})");

    let withheld_list = AUDIT_SECURITY_RESOURCE_TYPES
        .iter()
        .map(|rt| ch_literal(rt))
        .collect::<Vec<_>>()
        .join(", ");
    let condition = [
        format!(
            "time >= {}",
            ch_literal(AUDIT_RECORD_NAMES_EARLIEST_EVENT_TIME)
        ),
        format!(
            "vendorName = {}",
            ch_literal(SECURITY_TELEMETRY_VENDOR_NAME)
        ),
        format!("productName = {}", ch_literal(AUDIT_LOG_PRODUCT_NAME)),
        format!(
            "{} = {}",
            ch_attr(SECURITY_LOG_SOURCE_ATTRIBUTE),
            ch_literal(AUDIT_LOG_SOURCE_KIND)
        ),
        format!("{} != ''", ch_attr(ATTR_RESOURCE_NAME)),
        format!("{ty} IN ({withheld_list})"),
    ]
    .join(" AND ");

    let name_lit = ch_literal(ATTR_RESOURCE_NAME);
    format!(
        "ALTER TABLE {db}.{SECURITY_EVENT_STORAGE_TABLE} ON CLUSTER '{cluster}' \
         UPDATE message = {message_expr}, \
                targetResource = {target_expr}, \
                attributes = mapFilter((key, value) -> key != {name_lit}, attributes), \
                attributeKeys = arrayFilter(key -> key != {name_lit}, attributeKeys) \
         WHERE {condition}"
    )
}

/// `WithholdAuditRecordNamesInSecurityEvents` (`#10663`).
pub(super) async fn withhold_audit_record_names_in_security_events(
    pool: &PgPool,
    ch: Option<ClickHouseMigrationContext<'_>>,
) -> Result<(), String> {
    // 1. Reword PostgreSQL copies for every project that has an AuditLog security source.
    let project_ids: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT DISTINCT "projectId" FROM "SecurityTelemetrySource" WHERE "kind" = $1 AND "projectId" IS NOT NULL"#,
    )
    .bind(AUDIT_LOG_SOURCE_KIND)
    .fetch_all(pool)
    .await
    .map_err(error_text)?;

    let mut reworded_rows = 0usize;
    for project_id in &project_ids {
        for spec in COPY_TABLES {
            match reword_copy_table(pool, *project_id, spec).await {
                Ok(n) => reworded_rows += n,
                Err(err) => {
                    tracing::error!(
                        "WithholdAuditRecordNamesInSecurityEvents: could not reword {} of project {project_id}: {err}",
                        spec.table
                    );
                }
            }
        }
    }

    // 2. Queue ClickHouse mutation on SecurityEventItemV1Local (if ClickHouse and table exist).
    if let Some(ctx) = ch {
        if table_exists(ctx, SECURITY_EVENT_STORAGE_TABLE).await? {
            let sql = clickhouse_repair_statement(ctx.target.database(), ctx.target.cluster());
            ctx.client
                .execute_on_server_with_settings(&sql, &[("mutations_sync", "0")])
                .await
                .map_err(|err| format!("WithholdAuditRecordNamesInSecurityEvents: {err}"))?;
        } else {
            tracing::info!(
                "WithholdAuditRecordNamesInSecurityEvents: {SECURITY_EVENT_STORAGE_TABLE} does not exist; skipping ClickHouse repair."
            );
        }
    }

    tracing::info!(
        "WithholdAuditRecordNamesInSecurityEvents: reworded {reworded_rows} PostgreSQL copy row(s) across {} project(s).",
        project_ids.len()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn rewords_messages_sentences_sample_lines_and_snapshots() {
        assert_eq!(
            withhold_audit_record_name_in_message(
                r#"alice@example.com created the API key "terraform""#,
                API_KEY,
                "Create",
                "terraform",
                "",
            ),
            "alice@example.com created an API key"
        );
        // Preserves actor API key name, only removes target record name.
        assert_eq!(
            withhold_audit_record_name_in_sentence(
                r#"The API key "ci" deleted the API key "deploy-bot""#
            ),
            r#"The API key "ci" deleted an API key"#
        );
        assert_eq!(
            withhold_audit_record_names_in_sample_lines(
                "Heading\nSample event: `alice@example.com created the API key \"prod\"`  "
            ),
            "Heading\nSample event: `alice@example.com created an API key`  "
        );

        let snap = json!({
            "message": r#"alice@example.com created the API key "prod""#,
            "targetResource": "API Key: prod",
            "attributes": {
                "oneuptime.source": "audit-log",
                "audit.resource_type": "API Key",
                "audit.resource_id": "11111111-1111-1111-1111-111111111111",
                "audit.resource_name": "prod",
                "audit.action": "Create"
            }
        });
        let reworded = snap.as_object().and_then(withhold_snapshot);
        assert!(reworded.is_some());
        if let Some(reworded) = reworded {
            assert_eq!(
                reworded.get("message").and_then(Value::as_str),
                Some("alice@example.com created an API key")
            );
            assert_eq!(
                reworded.get("targetResource").and_then(Value::as_str),
                Some("API Key: 11111111-1111-1111-1111-111111111111")
            );
            assert!(reworded
                .get("attributes")
                .and_then(Value::as_object)
                .is_some_and(|a| !a.contains_key(ATTR_RESOURCE_NAME)));
        }
    }

    #[test]
    fn a_sample_event_that_opens_a_code_span_and_never_closes_it_is_reworded_as_plain_text() {
        for (line, reworded) in [
            (
                "Sample event: `alice@example.com created the API key \"prod\"",
                "Sample event: `alice@example.com created an API key",
            ),
            // Cut off in the middle, or a message whose own last letter is not of ASCII.
            (
                "Sample event: `alice@example.com created the API key…",
                "Sample event: `alice@example.com created the API key…",
            ),
            (
                "Sample event: ```sudo``` von Zoë",
                "Sample event: ```sudo``` von Zoë",
            ),
            ("Sample event: `", "Sample event: `"),
            ("Sample event: ``", "Sample event: ``"),
        ] {
            assert_eq!(
                withhold_audit_record_names_in_sample_lines(line),
                reworded,
                "{line}"
            );
        }
    }

    #[test]
    fn clickhouse_repair_statement_targets_security_event_table_and_all_types() {
        let sql = clickhouse_repair_statement("oneuptime", "oneuptime");
        assert!(sql.starts_with(
            "ALTER TABLE oneuptime.SecurityEventItemV1Local ON CLUSTER 'oneuptime' UPDATE message = multiIf("
        ));
        assert!(sql.contains("attributes['oneuptime.source'] = 'audit-log'"));
        assert!(sql.contains("attributes['audit.resource_name'] != ''"));
        assert!(sql.contains("mapFilter((key, value) -> key != 'audit.resource_name', attributes)"));
        for rt in AUDIT_SECURITY_RESOURCE_TYPES {
            assert!(sql.contains(rt), "missing resource type {rt}");
        }
    }
}
