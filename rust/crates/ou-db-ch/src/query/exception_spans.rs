//! The spans that one exception was recorded in (`exceptionScope`): for the list of spans, and
//! for the counts and charts beside it.

use super::*;

/// Longer than any fingerprint: one has 64 characters.
const MAX_FINGERPRINT_CHARS: usize = 512;
/// How many of the exceptions merged into it a request names.
const MAX_MERGED_FINGERPRINTS: usize = 100;

/// An exception whose spans a request asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExceptionSpanScope {
    /// Its own fingerprint, then those of the exceptions merged into it.
    fingerprints: Vec<String>,
    /// The service it is of: two services may have the same fingerprint.
    primary_entity_id: Option<String>,
}

impl ExceptionSpanScope {
    /// The exception that `value` names (`ExceptionSpanScope.ts`); None when it names none.
    pub fn read(value: &Value) -> Option<Self> {
        let scope = value.as_object()?;
        let mut fingerprints = vec![scope.get("fingerprint").and_then(read_fingerprint)?];
        let merged = scope.get("mergedFingerprints").and_then(Value::as_array);
        for merged in merged.into_iter().flatten().take(MAX_MERGED_FINGERPRINTS) {
            let merged = read_fingerprint(merged).filter(|merged| !fingerprints.contains(merged));
            fingerprints.extend(merged);
        }
        let primary_entity_id = scope
            .get("primaryEntityId")
            .and_then(|id| wire_value_to_string(id).ok())
            .map(|id| id.trim().to_string())
            .filter(|id| !id.is_empty());
        Some(Self {
            fingerprints,
            primary_entity_id,
        })
    }

    /// The service the exception is of, when the request says it.
    pub fn primary_entity_id(&self) -> Option<&str> {
        self.primary_entity_id.as_deref()
    }

    /// Keeps the project's spans that the exception was recorded in, for a read of the spans that
    /// started between `start` and `end`. An exception comes after the start of its span, so it is
    /// looked for some minutes longer.
    pub fn append_to(
        &self,
        stmt: &mut Statement,
        table_alias: Option<&str>,
        project_id: &str,
        start: DateTime<Utc>,
        end: DateTime<Utc>,
    ) {
        stmt.push_sql(" AND (");
        stmt.push_column_ref("traceId", table_alias);
        stmt.push_sql(", ");
        stmt.push_column_ref("spanId", table_alias);
        stmt.push_sql(
            ") GLOBAL IN (SELECT traceId, spanId FROM ExceptionItemV3 WHERE projectId = ",
        );
        stmt.push_param(ChParamType::String, project_id.to_string());
        match self.fingerprints.as_slice() {
            [fingerprint] => {
                stmt.push_sql(" AND fingerprint = ");
                stmt.push_text_param(fingerprint, ParamOptions::plain());
            }
            fingerprints => {
                stmt.push_sql(" AND fingerprint IN (");
                stmt.push_text_array_param(fingerprints, ParamOptions::plain());
                stmt.push_sql(")");
            }
        }
        if let Some(id) = &self.primary_entity_id {
            stmt.push_sql(" AND primaryEntityId = ");
            stmt.push_param(ChParamType::String, id.clone());
        }
        let slack = ChronoDuration::minutes(EXCEPTION_SCOPE_TIME_SLACK_MINUTES);
        stmt.push_sql(" AND time >= ");
        stmt.push_param(
            ChParamType::DateTime,
            format_clickhouse_datetime(start - slack),
        );
        stmt.push_sql(" AND time <= ");
        stmt.push_param(
            ChParamType::DateTime,
            format_clickhouse_datetime(end + slack),
        );
        stmt.push_sql(&format!(
            " AND retentionDate >= now() ORDER BY time DESC LIMIT {EXCEPTION_SCOPE_MAX_OCCURRENCES})"
        ));
    }
}

fn read_fingerprint(value: &Value) -> Option<String> {
    let text = value.as_str()?.trim();
    (!text.is_empty() && text.chars().count() <= MAX_FINGERPRINT_CHARS).then(|| text.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_request_names_an_exception_by_its_fingerprint() {
        let own_and_merged: Vec<String> = std::iter::once("own".to_string())
            .chain((0..100).map(|n| format!("merged-{n}")))
            .collect();
        let many: Vec<String> = (0..150).map(|n| format!("merged-{n}")).collect();
        for (asked, found) in [
            (
                json!({ "fingerprint": " own " }),
                Some((vec!["own".to_string()], None)),
            ),
            (
                json!({ "fingerprint": "own", "primaryEntityId": { "_type": "ObjectID", "value": "s-1" },
                    "mergedFingerprints": ["a", "own", " a ", "", 5, null] }),
                Some((vec!["own".to_string(), "a".to_string()], Some("s-1"))),
            ),
            (
                json!({ "fingerprint": "own", "primaryEntityId": "", "mergedFingerprints": many }),
                Some((own_and_merged, None)),
            ),
            (json!({ "fingerprint": "" }), None),
            (json!({ "fingerprint": "f".repeat(513) }), None),
            (json!({ "fingerprint": 5 }), None),
            (json!({ "mergedFingerprints": ["a"] }), None),
            (json!(["own"]), None),
            (json!("own"), None),
        ] {
            let read = ExceptionSpanScope::read(&asked);
            assert_eq!(
                read.as_ref()
                    .map(|scope| (scope.fingerprints.clone(), scope.primary_entity_id())),
                found,
                "{asked}"
            );
        }
    }
}
