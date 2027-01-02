//! What a detection rule skips, as Node's `SecurityEvent/DetectionRuleExceptions.ts` and
//! `Types/SecurityEvent/DetectionRuleException.ts` read it: an entity (a user, a host, an
//! address or range), a value of one field, or a window of time. A run reads only the events no
//! exception of its rule skips: the exceptions that apply to what it reads become one `NOT (...)`
//! its every read ANDs in. Nor does it read the events of **Send a test attack**, which only the
//! test itself judges ([`events_to_judge`]).

use crate::security_value_match::{
    any_element, or_all, searched_column, text_matches_value, WILDCARD,
};
use chrono::{DateTime, Utc};
use ou_db_ch::{format_clickhouse_datetime64, ChParamType, ParamOptions, Statement};
use ou_db_pg::query::escape_like_literal;
use ou_security::sigma::fields::{resolve_field, SigmaField};
use ou_telemetry::security_event_rows::SETUP_TEST_PRODUCT_NAME;
use sqlx::{PgPool, Row};
use std::collections::BTreeMap;
use uuid::Uuid;

/// `DetectionRuleExceptionKind.Entity`.
pub const KIND_ENTITY: &str = "Entity";
/// `DetectionRuleExceptionKind.Value`.
pub const KIND_VALUE: &str = "Value";
/// `DetectionRuleExceptionKind.TimeWindow`.
pub const KIND_TIME_WINDOW: &str = "Time Window";

/// The most API keys one exception of a user names (`MAX_API_KEY_PRINCIPALS_PER_EXCEPTION`).
const MAX_API_KEY_PRINCIPALS_PER_EXCEPTION: usize = 100;

/// One exception of a rule, as a run reads it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DetectionRuleException {
    /// Its kind.
    pub kind: String,
    /// The entity's type, for an entity.
    pub entity_type: Option<String>,
    /// The field, for a value.
    pub field_name: Option<String>,
    /// What it skips, for an entity or a value.
    pub value: Option<String>,
    /// The window's start, for a time window.
    pub starts_at: Option<DateTime<Utc>>,
    /// Its end.
    pub ends_at: Option<DateTime<Utc>>,
    /// When it stops applying, for an entity or a value.
    pub expires_at: Option<DateTime<Utc>>,
    /// The principals of the project's API keys a user exception names by their names.
    pub api_key_principals: Vec<String>,
}

/// `value` as an exception compares it: trimmed, a run of wildcards one
/// (`normalizeDetectionRuleExceptionValue`).
pub fn normalize_exception_value(value: Option<&str>) -> String {
    let mut text = value.map(str::trim).unwrap_or("").to_string();
    while text.contains("**") {
        text = text.replace("**", "*");
    }
    text
}

/// Whether `value` is an address range (`isDetectionRuleExceptionCidr`).
pub fn is_exception_cidr(value: &str) -> bool {
    let text = value.trim();
    let Some(slash) = text.find('/') else {
        return false;
    };
    if slash == 0 || text.rfind('/') != Some(slash) {
        return false;
    }
    let (address, prefix) = (&text[..slash], &text[slash + 1..]);
    if !(1..=3).contains(&prefix.len()) || !prefix.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    if !crate::security_signals::entities::is_ip_address(address) {
        return false;
    }
    let maximum = if address.contains(':') { 128 } else { 32 };
    prefix.parse::<u32>().is_ok_and(|length| length <= maximum)
}

fn entity_fields(entity_type: &str) -> &'static [&'static str] {
    match entity_type {
        "User" => &["principalUser", "targetUser"],
        "Host" => &["principalHost", "targetHost"],
        "IP Address" => &["principalIp", "targetIp"],
        _ => &[],
    }
}

/// The kinds of entity a rule can skip (`DETECTION_RULE_EXCEPTION_ENTITY_TYPES`).
pub(crate) const EXCEPTION_ENTITY_TYPES: [&str; 3] = ["User", "Host", "IP Address"];

fn is_exception_entity_type(entity_type: Option<&str>) -> bool {
    entity_type.is_some_and(|entity_type| EXCEPTION_ENTITY_TYPES.contains(&entity_type))
}

/// Whether `exception` applies to a read of events that happened from `from` to `until`, at
/// `now`: a window that overlaps it, an entity or value exception not expired
/// (`doesDetectionRuleExceptionApply`).
pub fn does_exception_apply(
    exception: &DetectionRuleException,
    from: DateTime<Utc>,
    until: DateTime<Utc>,
    now: DateTime<Utc>,
) -> bool {
    match exception.kind.as_str() {
        KIND_TIME_WINDOW => match (exception.starts_at, exception.ends_at) {
            (Some(starts), Some(ends)) if ends > starts => starts < until && ends > from,
            _ => false,
        },
        KIND_ENTITY | KIND_VALUE => exception.expires_at.is_none_or(|expires| expires > now),
        _ => false,
    }
}

/// Whether `exception` names users, so the API keys named as it are skipped too
/// (`doesDetectionRuleExceptionNameUsers`).
pub fn does_exception_name_users(exception: &DetectionRuleException) -> bool {
    match exception.kind.as_str() {
        KIND_ENTITY => exception.entity_type.as_deref() == Some("User"),
        KIND_VALUE => {
            let field = exception.field_name.as_deref().map(str::trim).unwrap_or("");
            !field.is_empty() && resolve_field(field) == SigmaField::Text("principalUser")
        }
        _ => false,
    }
}

/// Whether the exception's `value` - a name, or a pattern with `*` - is `text`, case aside
/// (`doesDetectionRuleExceptionValueMatchText`).
pub fn does_exception_value_match_text(value: Option<&str>, text: &str) -> bool {
    let pattern = normalize_exception_value(value).to_lowercase();
    let candidate = text.to_lowercase();
    if pattern.is_empty() || pattern == WILDCARD || candidate.is_empty() {
        return false;
    }
    if !pattern.contains(WILDCARD) {
        return candidate == pattern;
    }
    let pieces: Vec<&str> = pattern.split(WILDCARD).collect();
    let (first, rest) = match pieces.split_first() {
        Some(split) => split,
        None => return false,
    };
    let Some(mut remaining) = candidate.strip_prefix(first) else {
        return false;
    };
    let Some((last, middle)) = rest.split_last() else {
        return true;
    };
    for piece in middle {
        match remaining.find(piece) {
            Some(index) => remaining = &remaining[index + piece.len()..],
            None => return false,
        }
    }
    remaining.len() >= last.len() && remaining.ends_with(last)
}

/// What PostgreSQL is asked for to find the API keys `exception` may name, as a pattern of `ILIKE`;
/// `None` for one that names none. It asks for too many rather than too few, and
/// [`does_exception_value_match_text`] decides: the spaces around a key's name do not count, and
/// how a database folds the case of a letter that is not English depends on its locale.
fn api_key_name_pattern(exception: &DetectionRuleException) -> Option<String> {
    let value = normalize_exception_value(exception.value.as_deref());
    if value.is_empty() || value == WILDCARD || !does_exception_name_users(exception) {
        return None;
    }
    let name: String = escape_like_literal(&value)
        .chars()
        .map(|c| if c == '*' || !c.is_ascii() { '%' } else { c })
        .collect();
    Some(format!("%{name}%"))
}

/// The principals of the API keys whose names `exception` names (`getApiKeyPrincipalsNamedBy`).
pub fn api_key_principals_named_by(
    exception: &DetectionRuleException,
    api_keys: &[(Uuid, String)],
) -> Vec<String> {
    if !does_exception_name_users(exception) {
        return Vec::new();
    }
    let mut principals: Vec<String> = Vec::new();
    for (id, name) in api_keys {
        let principal = format!("api-key:{id}");
        if !principals.contains(&principal)
            && does_exception_value_match_text(exception.value.as_deref(), name)
        {
            principals.push(principal);
        }
        if principals.len() >= MAX_API_KEY_PRINCIPALS_PER_EXCEPTION {
            break;
        }
    }
    principals
}

fn principal_is_one_of(principals: &[String]) -> Statement {
    let lowered: Vec<String> = principals.iter().map(|p| p.to_lowercase()).collect();
    let mut stmt = Statement::from_sql("lowerUTF8(principalUser) IN ");
    stmt.push_param(ChParamType::ArrayString, ou_db_ch::to_array_text(&lowered));
    stmt
}

fn api_key_principals_of(exception: &DetectionRuleException) -> &[String] {
    let len = exception
        .api_key_principals
        .len()
        .min(MAX_API_KEY_PRINCIPALS_PER_EXCEPTION);
    &exception.api_key_principals[..len]
}

/// The events `exception` skips, as a condition; `None` for one that skips nothing
/// (`buildDetectionRuleExceptionMatch`).
pub fn exception_match(exception: &DetectionRuleException) -> Option<Statement> {
    if exception.kind == KIND_TIME_WINDOW {
        let (starts, ends) = (exception.starts_at?, exception.ends_at?);
        if ends <= starts {
            return None;
        }
        let mut stmt = Statement::from_sql("(time >= ");
        stmt.push_param(
            ChParamType::DateTime64,
            format_clickhouse_datetime64(starts),
        );
        stmt.push_sql(" AND time < ");
        stmt.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(ends));
        stmt.push_sql(")");
        return Some(stmt);
    }
    let value = normalize_exception_value(exception.value.as_deref());
    if value.is_empty() || value == WILDCARD {
        return None;
    }
    if exception.kind == KIND_ENTITY {
        let entity_type = exception.entity_type.as_deref();
        if !is_exception_entity_type(entity_type) {
            return None;
        }
        let entity_type = entity_type.unwrap_or("");
        let is_address_range = entity_type == "IP Address" && is_exception_cidr(&value);
        let mut parts: Vec<Statement> = entity_fields(entity_type)
            .iter()
            .map(|field| text_matches_value(&Statement::from_sql(*field), &value, is_address_range))
            .collect();
        parts.push(any_element(
            &Statement::from_sql("observables"),
            |element| text_matches_value(element, &value, is_address_range),
        ));
        if entity_type == "User" {
            let principals = api_key_principals_of(exception);
            if !principals.is_empty() {
                parts.push(principal_is_one_of(principals));
            }
        }
        return Some(or_all(&parts));
    }
    if exception.kind == KIND_VALUE {
        let field = exception.field_name.as_deref().map(str::trim).unwrap_or("");
        if field.is_empty() {
            return None;
        }
        let matches = |expression: &Statement| text_matches_value(expression, &value, false);
        return Some(match resolve_field(field) {
            SigmaField::Attribute(key) => {
                let mut expression = Statement::from_sql("attributes[");
                expression.push_text_param(&key, ParamOptions::plain());
                expression.push_sql("]");
                matches(&expression)
            }
            SigmaField::Number(name) => matches(&Statement::from_sql(format!("toString({name})"))),
            SigmaField::Array(name) => any_element(&Statement::from_sql(name), matches),
            SigmaField::Text(name) => {
                let matched = if value.contains(WILDCARD) {
                    matches(&searched_column(name))
                } else {
                    matches(&Statement::from_sql(name))
                };
                let principals = if name == "principalUser" {
                    api_key_principals_of(exception)
                } else {
                    &[]
                };
                if principals.is_empty() {
                    matched
                } else {
                    or_all(&[matched, principal_is_one_of(principals)])
                }
            }
        });
    }
    None
}

/// The events any of `exceptions` skips; `None` when none skips anything
/// (`buildDetectionRuleExceptionsMatch`).
pub fn exceptions_match(exceptions: &[DetectionRuleException]) -> Option<Statement> {
    let matches: Vec<Statement> = exceptions.iter().filter_map(exception_match).collect();
    (!matches.is_empty()).then(|| or_all(&matches))
}

/// What a run ANDs into its reads: `NOT` the events any exception skips; `None` when none skips
/// anything (`buildDetectionRuleExceptionsFilter`).
pub fn exceptions_filter(exceptions: &[DetectionRuleException]) -> Option<Statement> {
    exceptions_match(exceptions).map(|skipped| {
        let mut stmt = Statement::from_sql("NOT ");
        stmt.append(&skipped);
        stmt
    })
}

/// The condition that an event is none of **Send a test attack**, whose own rule reads the others
/// (`security_setup`).
pub fn is_no_test_event() -> Statement {
    Statement::from_sql(format!("productName != '{SETUP_TEST_PRODUCT_NAME}'"))
}

/// The events a rule judges, whenever it runs: those that no exception skips, and none of a test
/// attack.
pub fn events_to_judge(exceptions: &[DetectionRuleException]) -> Statement {
    let mut stmt = is_no_test_event();
    if let Some(filter) = exceptions_filter(exceptions) {
        stmt.push_sql(" AND ").append(&filter);
    }
    stmt
}

/// `(first) AND (second)`, either alone when the other is none (`andRestrictions`).
pub fn and_restrictions(
    first: Option<&Statement>,
    second: Option<&Statement>,
) -> Option<Statement> {
    match (first, second) {
        (None, None) => None,
        (Some(only), None) | (None, Some(only)) => Some(only.clone()),
        (Some(first), Some(second)) => {
            let mut stmt = Statement::from_sql("(");
            stmt.append(first);
            stmt.push_sql(") AND (");
            stmt.append(second);
            stmt.push_sql(")");
            Some(stmt)
        }
    }
}

/// The exceptions of the project's rules `rule_ids` that apply to a read of events that happened
/// from `from` to `until`, at `now`, by rule (`DetectionRuleExceptions.loadForProject`).
///
/// # Errors
///
/// When PostgreSQL cannot be read: no rule runs blind to the exceptions somebody added.
pub async fn load_exceptions_for_project(
    pool: &PgPool,
    project_id: Uuid,
    rule_ids: &[Uuid],
    from: DateTime<Utc>,
    until: DateTime<Utc>,
    now: DateTime<Utc>,
) -> Result<BTreeMap<Uuid, Vec<DetectionRuleException>>, String> {
    let mut by_rule: BTreeMap<Uuid, Vec<DetectionRuleException>> = BTreeMap::new();
    if rule_ids.is_empty() {
        return Ok(by_rule);
    }
    let rows = sqlx::query(
        r#"SELECT "detectionRuleId", "kind", "entityType", "fieldName", "value",
                  "startsAt", "endsAt", "expiresAt"
           FROM "DetectionRuleException"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "detectionRuleId" = ANY($2)
           ORDER BY "_id" ASC"#,
    )
    .bind(project_id)
    .bind(rule_ids)
    .fetch_all(pool)
    .await
    .map_err(|e| format!("The detection rules' exceptions could not be read: {e}"))?;
    let mut applying: Vec<(Uuid, DetectionRuleException)> = Vec::new();
    for row in rows {
        let Some(rule_id) = row
            .try_get::<Option<Uuid>, _>("detectionRuleId")
            .ok()
            .flatten()
        else {
            continue;
        };
        let text = |column: &str| row.try_get::<Option<String>, _>(column).ok().flatten();
        let date = |column: &str| {
            row.try_get::<Option<DateTime<Utc>>, _>(column)
                .ok()
                .flatten()
        };
        let exception = DetectionRuleException {
            kind: text("kind").unwrap_or_default(),
            entity_type: text("entityType"),
            field_name: text("fieldName"),
            value: text("value"),
            starts_at: date("startsAt"),
            ends_at: date("endsAt"),
            expires_at: date("expiresAt"),
            api_key_principals: Vec::new(),
        };
        if does_exception_apply(&exception, from, until, now) {
            applying.push((rule_id, exception));
        }
    }
    let patterns: Vec<String> = applying
        .iter()
        .filter_map(|(_, exception)| api_key_name_pattern(exception))
        .collect();
    let api_keys: Vec<(Uuid, String)> = if patterns.is_empty() {
        Vec::new()
    } else {
        sqlx::query(
            r#"SELECT "_id", "name" FROM "ApiKey"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "name" ILIKE ANY($2)
               ORDER BY "_id" ASC"#,
        )
        .bind(project_id)
        .bind(&patterns)
        .fetch_all(pool)
        .await
        .map_err(|e| format!("The project's API keys could not be read: {e}"))?
        .iter()
        .filter_map(|row| {
            let id: Uuid = row.try_get("_id").ok()?;
            let name = row
                .try_get::<Option<String>, _>("name")
                .ok()
                .flatten()?
                .trim()
                .to_string();
            (!name.is_empty()).then_some((id, name))
        })
        .collect()
    };
    for (rule_id, mut exception) in applying {
        exception.api_key_principals = api_key_principals_named_by(&exception, &api_keys);
        by_rule.entry(rule_id).or_default().push(exception);
    }
    Ok(by_rule)
}

/// The most exceptions one rule keeps (`DETECTION_RULE_EXCEPTIONS_PER_RULE_MAX`).
pub const DETECTION_RULE_EXCEPTIONS_PER_RULE_MAX: u64 = 100;
const VALUE_MAX_LENGTH: usize = 500;
const FIELD_MAX_LENGTH: usize = 100;
const REASON_MAX_LENGTH: usize = 500;
const WINDOW_MAX_IN_DAYS: i64 = 30;

/// An exception as a person writes it, before it is checked (`DetectionRuleExceptionShape`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ExceptionShape {
    /// `kind`.
    pub kind: Option<String>,
    /// `entityType`.
    pub entity_type: Option<String>,
    /// `fieldName`.
    pub field_name: Option<String>,
    /// `value`.
    pub value: Option<String>,
    /// `startsAt`, read as a moment; `Err(())` when written but no moment.
    pub starts_at: Option<DateTime<Utc>>,
    /// `endsAt`.
    pub ends_at: Option<DateTime<Utc>>,
    /// `expiresAt`.
    pub expires_at: Option<DateTime<Utc>>,
    /// Whether `expiresAt` was written but is no moment.
    pub expires_at_unreadable: bool,
    /// `reason`.
    pub reason: Option<String>,
}

fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

fn value_problem(value: Option<&str>, missing: &'static str) -> Option<&'static str> {
    let text = normalize_exception_value(value);
    if text == WILDCARD {
        return Some("A value of only * would skip everything. To stop the rule, turn it off.");
    }
    if text.is_empty() {
        return Some(missing);
    }
    if utf16_len(&text) > VALUE_MAX_LENGTH {
        return Some("A value is at most 500 characters.");
    }
    None
}

fn reason_problem(shape: &ExceptionShape) -> Option<&'static str> {
    let reason = shape.reason.as_deref().map(str::trim).unwrap_or("");
    if reason.is_empty() {
        return Some("Say why it is safe for the rule to skip this.");
    }
    if utf16_len(reason) > REASON_MAX_LENGTH {
        return Some("A reason is at most 500 characters.");
    }
    None
}

fn expiry_problem(
    shape: &ExceptionShape,
    now: DateTime<Utc>,
    is_expiry_new: bool,
) -> Option<&'static str> {
    if !is_expiry_new {
        return None;
    }
    if shape.expires_at_unreadable {
        return Some("Enter when the exception expires, or leave it empty.");
    }
    match shape.expires_at {
        Some(expires) if expires <= now => {
            Some("An exception expires in the future. To stop one now, delete it.")
        }
        _ => None,
    }
}

/// The first thing wrong with `shape`, in Node's order and words; `None` for an exception that
/// can be saved (`getDetectionRuleExceptionProblem`). `is_expiry_new`: the expiry was written by
/// this save, so it must lie ahead.
pub fn exception_problem(
    shape: &ExceptionShape,
    now: DateTime<Utc>,
    is_expiry_new: bool,
) -> Option<&'static str> {
    let kind = shape.kind.as_deref().unwrap_or("");
    match kind {
        KIND_ENTITY => {
            if !is_exception_entity_type(shape.entity_type.as_deref()) {
                return Some("Choose the kind of entity: a user, a host or an IP address.");
            }
            if let Some(problem) = value_problem(
                shape.value.as_deref(),
                "Enter the user, host or address the rule skips.",
            ) {
                return Some(problem);
            }
            let value = normalize_exception_value(shape.value.as_deref());
            if shape.entity_type.as_deref() == Some("IP Address")
                && value.contains('/')
                && !is_exception_cidr(&value)
            {
                return Some(
                    "Enter an address, a range such as 10.20.0.0/16, or a pattern with *.",
                );
            }
            expiry_problem(shape, now, is_expiry_new).or_else(|| reason_problem(shape))
        }
        KIND_VALUE => {
            let field = shape.field_name.as_deref().map(str::trim).unwrap_or("");
            if field.is_empty() {
                return Some("Enter the event field to match, such as processName.");
            }
            if utf16_len(field) > FIELD_MAX_LENGTH {
                return Some("A field name is at most 100 characters.");
            }
            if field.chars().any(char::is_whitespace) {
                return Some("A field name has no spaces: principalUser, processName or an attribute key such as http.user_agent.");
            }
            value_problem(shape.value.as_deref(), "Enter the value the rule skips.")
                .or_else(|| expiry_problem(shape, now, is_expiry_new))
                .or_else(|| reason_problem(shape))
        }
        KIND_TIME_WINDOW => {
            match (shape.starts_at, shape.ends_at) {
                (None, _) => return Some("Enter when the window starts."),
                (_, None) => return Some("Enter when the window ends."),
                (Some(starts), Some(ends)) => {
                    if ends <= starts {
                        return Some("The window must end after it starts.");
                    }
                    if ends - starts > chrono::Duration::days(WINDOW_MAX_IN_DAYS) {
                        return Some(
                            "A window is at most 30 days. To stop a rule for longer, turn it off.",
                        );
                    }
                }
            }
            reason_problem(shape)
        }
        _ => Some("Choose what the rule skips: an entity, a value or a time window."),
    }
}

/// The columns an exception is saved with: its kind's own fields tidied, the other kinds'
/// cleared (`getDetectionRuleExceptionColumns`).
pub fn exception_columns(shape: &ExceptionShape) -> serde_json::Map<String, serde_json::Value> {
    use serde_json::{json, Value};
    let date = |at: Option<DateTime<Utc>>| {
        at.map_or(Value::Null, |at| {
            json!(at.to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
        })
    };
    let text = |value: String| {
        if value.is_empty() {
            Value::Null
        } else {
            json!(value)
        }
    };
    let reason = shape
        .reason
        .as_deref()
        .map(str::trim)
        .unwrap_or("")
        .to_string();
    let mut columns = serde_json::Map::new();
    if shape.kind.as_deref() == Some(KIND_TIME_WINDOW) {
        columns.insert("entityType".into(), Value::Null);
        columns.insert("fieldName".into(), Value::Null);
        columns.insert("value".into(), Value::Null);
        columns.insert("startsAt".into(), date(shape.starts_at));
        columns.insert("endsAt".into(), date(shape.ends_at));
        columns.insert("expiresAt".into(), Value::Null);
        columns.insert("reason".into(), json!(reason));
        return columns;
    }
    let is_entity = shape.kind.as_deref() == Some(KIND_ENTITY);
    columns.insert(
        "entityType".into(),
        match shape.entity_type.as_deref() {
            Some(entity) if is_entity && is_exception_entity_type(Some(entity)) => json!(entity),
            _ => Value::Null,
        },
    );
    columns.insert(
        "fieldName".into(),
        if is_entity {
            Value::Null
        } else {
            text(
                shape
                    .field_name
                    .as_deref()
                    .map(str::trim)
                    .unwrap_or("")
                    .to_string(),
            )
        },
    );
    columns.insert(
        "value".into(),
        text(normalize_exception_value(shape.value.as_deref())),
    );
    columns.insert("startsAt".into(), Value::Null);
    columns.insert("endsAt".into(), Value::Null);
    columns.insert("expiresAt".into(), date(shape.expires_at));
    columns.insert("reason".into(), json!(reason));
    columns
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration;

    fn exception(kind: &str) -> DetectionRuleException {
        DetectionRuleException {
            kind: kind.to_string(),
            ..DetectionRuleException::default()
        }
    }

    #[test]
    fn an_exception_applies_while_it_has_not_expired_or_its_window_overlaps_the_read() {
        let now = Utc::now();
        let mut entity = exception(KIND_ENTITY);
        assert!(does_exception_apply(&entity, now, now, now));
        entity.expires_at = Some(now - Duration::minutes(1));
        assert!(!does_exception_apply(&entity, now, now, now));
        let mut window = exception(KIND_TIME_WINDOW);
        window.starts_at = Some(now - Duration::hours(2));
        window.ends_at = Some(now - Duration::hours(1));
        assert!(does_exception_apply(
            &window,
            now - Duration::hours(3),
            now,
            now
        ));
        assert!(!does_exception_apply(
            &window,
            now - Duration::minutes(30),
            now,
            now
        ));
        assert!(!does_exception_apply(&exception("Other"), now, now, now));
    }

    #[test]
    fn a_value_pattern_matches_names_case_aside() {
        assert!(does_exception_value_match_text(
            Some("scanner*"),
            "Scanner-Prod"
        ));
        assert!(does_exception_value_match_text(
            Some("*-prod"),
            "scanner-PROD"
        ));
        assert!(does_exception_value_match_text(Some("a*b*c"), "aXXbYYc"));
        assert!(!does_exception_value_match_text(Some("a*b*c"), "aXXcYYb"));
        assert!(!does_exception_value_match_text(Some("*"), "anything"));
        assert!(does_exception_value_match_text(Some("ci"), "CI"));
    }

    #[test]
    fn a_range_is_an_address_and_a_prefix_in_range() {
        assert!(is_exception_cidr("10.20.0.0/16"));
        assert!(is_exception_cidr("2001:db8::/32"));
        assert!(!is_exception_cidr("10.20.0.0/33"));
        assert!(!is_exception_cidr("host/16"));
        assert!(!is_exception_cidr("10.0.0.0/8/8"));
    }

    #[test]
    fn exceptions_become_one_not_of_what_they_skip() {
        let mut user = exception(KIND_ENTITY);
        user.entity_type = Some("User".into());
        user.value = Some("svc-*".into());
        user.api_key_principals = vec!["api-key:abc".into()];
        let mut empty = exception(KIND_VALUE);
        empty.field_name = Some("processName".into());
        empty.value = Some("*".into());
        let filter = exceptions_filter(&[user, empty]);
        let sql = filter.map(|f| f.sql).unwrap_or_default();
        assert!(sql.starts_with("NOT (("), "{sql}");
        assert!(sql.contains("principalUser"), "{sql}");
        assert!(sql.contains("targetUser"), "{sql}");
        assert!(sql.contains("arrayExists"), "{sql}");
        assert!(sql.contains("IN "), "{sql}");
        assert!(exceptions_filter(&[exception(KIND_VALUE)]).is_none());
    }

    #[test]
    fn a_rule_judges_no_test_attack_whether_or_not_it_has_exceptions() {
        let no_test = "productName != 'OneUptime setup test'";
        assert_eq!(events_to_judge(&[]).sql, no_test);
        let mut user = exception(KIND_ENTITY);
        user.entity_type = Some("User".into());
        user.value = Some("svc-backup".into());
        let judged = events_to_judge(std::slice::from_ref(&user));
        let skipped = exceptions_filter(&[user]).unwrap_or_default();
        assert_eq!(judged.sql, format!("{no_test} AND {}", skipped.sql));
        assert_eq!(judged.params, skipped.params);
        assert!(!judged.params.is_empty());
    }

    #[test]
    fn a_saved_exception_is_checked_in_nodes_order_and_words() {
        let now = Utc::now();
        let shape = |kind: &str| ExceptionShape {
            kind: Some(kind.to_string()),
            reason: Some("ours".into()),
            ..ExceptionShape::default()
        };
        assert_eq!(
            exception_problem(&ExceptionShape::default(), now, true),
            Some("Choose what the rule skips: an entity, a value or a time window.")
        );
        let mut entity = shape(KIND_ENTITY);
        assert_eq!(
            exception_problem(&entity, now, true),
            Some("Choose the kind of entity: a user, a host or an IP address.")
        );
        entity.entity_type = Some("IP Address".into());
        entity.value = Some("**".into());
        assert_eq!(
            exception_problem(&entity, now, true),
            Some("A value of only * would skip everything. To stop the rule, turn it off.")
        );
        entity.value = Some("10.0.0.0/99".into());
        assert_eq!(
            exception_problem(&entity, now, true),
            Some("Enter an address, a range such as 10.20.0.0/16, or a pattern with *.")
        );
        entity.value = Some("10.0.0.0/8".into());
        entity.expires_at = Some(now - chrono::Duration::minutes(1));
        assert_eq!(
            exception_problem(&entity, now, true),
            Some("An exception expires in the future. To stop one now, delete it.")
        );
        assert_eq!(exception_problem(&entity, now, false), None);
        let mut value = shape(KIND_VALUE);
        value.field_name = Some("http user".into());
        value.value = Some("x".into());
        assert_eq!(
            exception_problem(&value, now, true),
            Some("A field name has no spaces: principalUser, processName or an attribute key such as http.user_agent.")
        );
        let mut window = shape(KIND_TIME_WINDOW);
        window.starts_at = Some(now);
        window.ends_at = Some(now + chrono::Duration::days(31));
        assert_eq!(
            exception_problem(&window, now, true),
            Some("A window is at most 30 days. To stop a rule for longer, turn it off.")
        );
        window.ends_at = Some(now + chrono::Duration::days(1));
        window.reason = Some("  ".into());
        assert_eq!(
            exception_problem(&window, now, true),
            Some("Say why it is safe for the rule to skip this.")
        );
    }

    #[test]
    fn a_saved_exception_keeps_its_kinds_fields_tidied_and_clears_the_rest() {
        let shape = ExceptionShape {
            kind: Some(KIND_ENTITY.into()),
            entity_type: Some("User".into()),
            field_name: Some("processName".into()),
            value: Some("  svc-** ".into()),
            starts_at: Some(Utc::now()),
            reason: Some(" our scanner ".into()),
            ..ExceptionShape::default()
        };
        let columns = exception_columns(&shape);
        assert_eq!(columns.get("value"), Some(&serde_json::json!("svc-*")));
        assert_eq!(columns.get("fieldName"), Some(&serde_json::Value::Null));
        assert_eq!(columns.get("startsAt"), Some(&serde_json::Value::Null));
        assert_eq!(
            columns.get("reason"),
            Some(&serde_json::json!("our scanner"))
        );

        let value_shape = ExceptionShape {
            kind: Some(KIND_VALUE.into()),
            entity_type: Some("User".into()),
            field_name: Some(" http.user_agent ".into()),
            value: Some("  bot-** ".into()),
            reason: Some(" health check ".into()),
            ..ExceptionShape::default()
        };
        let value_cols = exception_columns(&value_shape);
        assert_eq!(
            value_cols.get("fieldName"),
            Some(&serde_json::json!("http.user_agent"))
        );
        assert_eq!(value_cols.get("value"), Some(&serde_json::json!("bot-*")));
        assert_eq!(value_cols.get("entityType"), Some(&serde_json::Value::Null));

        let now = Utc::now();
        let window_shape = ExceptionShape {
            kind: Some(KIND_TIME_WINDOW.into()),
            starts_at: Some(now),
            ends_at: Some(now + Duration::hours(2)),
            value: Some("ignored".into()),
            reason: Some(" deploy window ".into()),
            ..ExceptionShape::default()
        };
        let window_cols = exception_columns(&window_shape);
        assert_eq!(window_cols.get("value"), Some(&serde_json::Value::Null));
        assert!(window_cols.get("startsAt").is_some_and(|v| !v.is_null()));
        assert!(window_cols.get("endsAt").is_some_and(|v| !v.is_null()));
    }

    #[test]
    fn exception_match_builds_predicates_for_time_windows_cidrs_and_all_value_field_kinds() {
        let now = Utc::now();
        let mut window = exception(KIND_TIME_WINDOW);
        window.starts_at = Some(now);
        window.ends_at = Some(now);
        assert!(exception_match(&window).is_none());
        window.ends_at = Some(now + Duration::hours(1));
        let win_sql = exception_match(&window).map(|s| s.sql).unwrap_or_default();
        assert!(
            win_sql.contains("time >= ") && win_sql.contains("AND time < "),
            "{win_sql}"
        );

        let mut cidr = exception(KIND_ENTITY);
        cidr.entity_type = Some("IP Address".into());
        cidr.value = Some("198.51.100.0/24".into());
        let cidr_sql = exception_match(&cidr).map(|s| s.sql).unwrap_or_default();
        assert!(
            cidr_sql.contains("principalIp") && cidr_sql.contains("targetIp"),
            "{cidr_sql}"
        );

        // Value on Attribute, Number, Array, Text (other), and Text (principalUser + API key).
        let mut attr = exception(KIND_VALUE);
        attr.field_name = Some("http.user_agent".into());
        attr.value = Some("probe/*".into());
        let attr_sql = exception_match(&attr).map(|s| s.sql).unwrap_or_default();
        assert!(attr_sql.contains("attributes["), "{attr_sql}");

        let mut num = exception(KIND_VALUE);
        num.field_name = Some("severityId".into());
        num.value = Some("4".into());
        let num_sql = exception_match(&num).map(|s| s.sql).unwrap_or_default();
        assert!(num_sql.contains("toString(severityId)"), "{num_sql}");

        let mut arr = exception(KIND_VALUE);
        arr.field_name = Some("observables".into());
        arr.value = Some("scanner*".into());
        let arr_sql = exception_match(&arr).map(|s| s.sql).unwrap_or_default();
        assert!(arr_sql.contains("arrayExists"), "{arr_sql}");

        let mut user_val = exception(KIND_VALUE);
        user_val.field_name = Some("principalUser".into());
        user_val.value = Some("ci-bot".into());
        user_val.api_key_principals = vec!["api-key:001".into()];
        let user_sql = exception_match(&user_val)
            .map(|s| s.sql)
            .unwrap_or_default();
        assert!(
            user_sql.contains("lowerUTF8(principalUser) IN "),
            "{user_sql}"
        );

        let mut proc_val = exception(KIND_VALUE);
        proc_val.field_name = Some("processName".into());
        proc_val.value = Some("curl".into());
        let proc_sql = exception_match(&proc_val)
            .map(|s| s.sql)
            .unwrap_or_default();
        assert!(proc_sql.contains("processName"), "{proc_sql}");
    }
}
