//! The attributes a scrub rule names become a list
//! (`Repair:ScrubRulesListTheAttributesTheyName`, #18156).
//!
//! An earlier build of this server stored them as the Dashboard's form sent them, in one text.

use ou_telemetry::scrub_rules::scrub_rule_key_texts;
use ou_workers::ExecutorDeps;
use serde_json::Value;
use sqlx::types::Json;
use sqlx::AssertSqlSafe;
use uuid::Uuid;

/// Stores a text of attributes as the list it holds. All of it, also what is more than a rule may
/// name now: whoever edits the rule next is told.
pub(super) async fn list_attributes(deps: &ExecutorDeps) -> Result<(), String> {
    let mut put_right = 0;
    for table in ["LogScrubRule", "TraceScrubRule"] {
        let texts: Vec<(Uuid, Json<Value>)> = sqlx::query_as(AssertSqlSafe(format!(
            r#"SELECT "_id", "attributeKeys" FROM "{table}"
               WHERE jsonb_typeof("attributeKeys") = 'string'"#
        )))
        .fetch_all(&deps.pool)
        .await
        .map_err(|error| error.to_string())?;
        for (rule, Json(text)) in texts {
            // Not over what somebody saved meanwhile.
            put_right += sqlx::query(AssertSqlSafe(format!(
                r#"UPDATE "{table}"
                   SET "attributeKeys" = $2, "updatedAt" = now(), "version" = "version" + 1
                   WHERE "_id" = $1 AND "attributeKeys" = $3"#
            )))
            .bind(rule)
            .bind(Json(scrub_rule_key_texts(Some(&text))))
            .bind(Json(text))
            .execute(&deps.pool)
            .await
            .map_err(|error| error.to_string())?
            .rows_affected();
        }
    }
    tracing::info!(
        rules = put_right,
        "The attributes that scrub rules name are stored as lists."
    );
    Ok(())
}
