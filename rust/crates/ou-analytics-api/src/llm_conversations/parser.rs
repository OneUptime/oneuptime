//! Who made an AI call, and whether a scrub rule hid them.

use super::*;

// ============================================================================
// Identity & Scrub Placeholder Helpers (LlmCallIdentity.ts + ScrubPlaceholderSql.ts)
// ============================================================================

/// Returns `true` when `value` carries a Redact placeholder, Mask stars, or Hash token.
pub fn is_scrub_placeholder(value: &str) -> bool {
    value.contains(SCRUB_REDACTED_PLACEHOLDER)
        || value.contains(SCRUB_MASK_MARK)
        || holds_scrub_hash_token(value)
}

/// Whether a text holds a Hash rule's token: 16 hex characters, or 8 in what was stored before
/// tokens were keyed.
fn holds_scrub_hash_token(value: &str) -> bool {
    value.split("[HASHED:").skip(1).any(|rest| {
        rest.split_once(']').is_some_and(|(token, _)| {
            matches!(token.len(), 8 | 16)
                && token
                    .bytes()
                    .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        })
    })
}

/// Reads an AI call's person label identically to `LlmCallIdentity.readLlmCallPerson`:
/// email (when un-scrubbed), else id (when un-scrubbed), else `[REDACTED]` when either
/// held a scrub placeholder, else `""`.
pub fn read_llm_call_person(email: Option<&str>, id: Option<&str>) -> String {
    let email = email.map(str::trim).unwrap_or("");
    let id = id.map(str::trim).unwrap_or("");
    if !email.is_empty() && !is_scrub_placeholder(email) {
        return email.to_string();
    }
    if !id.is_empty() && !is_scrub_placeholder(id) {
        return id.to_string();
    }
    if !email.is_empty() || !id.is_empty() {
        return LLM_USAGE_HIDDEN_GROUP_KEY.to_string();
    }
    String::new()
}

pub(super) fn append_holds_scrub_placeholder_sql(stmt: &mut Statement, expr: &str) {
    stmt.push_sql("((position(");
    stmt.push_sql(expr);
    stmt.push_sql(", ");
    stmt.push_text_param(SCRUB_REDACTED_PLACEHOLDER, ParamOptions::plain());
    stmt.push_sql(") > 0 OR position(");
    stmt.push_sql(expr);
    stmt.push_sql(", ");
    stmt.push_text_param(SCRUB_MASK_MARK, ParamOptions::plain());
    stmt.push_sql(") > 0) OR match(");
    stmt.push_sql(expr);
    stmt.push_sql(", ");
    stmt.push_text_param(SCRUB_HASH_TOKEN_SQL_PATTERN, ParamOptions::plain());
    stmt.push_sql("))");
}

/// A call's person: its email, else its id, past what a scrub rule left of either;
/// [`LLM_USAGE_HIDDEN_GROUP_KEY`] when a rule hid every name it has, `''` when it has none.
pub(crate) fn append_llm_person_sql(stmt: &mut Statement) {
    const EMAIL_SQL: &str = "ifNull(llmUserEmail, '')";
    const ID_SQL: &str = "ifNull(llmUserId, '')";
    stmt.push_sql("multiIf(");
    stmt.push_sql(EMAIL_SQL);
    stmt.push_sql(" != '' AND NOT ");
    append_holds_scrub_placeholder_sql(stmt, EMAIL_SQL);
    stmt.push_sql(", ");
    stmt.push_sql(EMAIL_SQL);
    stmt.push_sql(", ");
    stmt.push_sql(ID_SQL);
    stmt.push_sql(" != '' AND NOT ");
    append_holds_scrub_placeholder_sql(stmt, ID_SQL);
    stmt.push_sql(", ");
    stmt.push_sql(ID_SQL);
    stmt.push_sql(", ");
    append_holds_scrub_placeholder_sql(stmt, EMAIL_SQL);
    stmt.push_sql(" OR ");
    append_holds_scrub_placeholder_sql(stmt, ID_SQL);
    stmt.push_sql(", ");
    stmt.push_text_param(LLM_USAGE_HIDDEN_GROUP_KEY, ParamOptions::plain());
    stmt.push_sql(", '')");
}

/// A call's team: its name, [`LLM_USAGE_HIDDEN_GROUP_KEY`] when a scrub rule hid it, `''` when it
/// has none.
pub(crate) fn append_llm_team_sql(stmt: &mut Statement) {
    const TEAM_SQL: &str = "ifNull(llmTeam, '')";
    stmt.push_sql("if(");
    append_holds_scrub_placeholder_sql(stmt, TEAM_SQL);
    stmt.push_sql(", ");
    stmt.push_text_param(LLM_USAGE_HIDDEN_GROUP_KEY, ParamOptions::plain());
    stmt.push_sql(", ");
    stmt.push_sql(TEAM_SQL);
    stmt.push_sql(")");
}
