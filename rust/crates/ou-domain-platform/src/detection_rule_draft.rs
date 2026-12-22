//! Drafting a detection rule with OneUptime AI (`POST /detection-rule/draft-with-ai`, Node's
//! `DetectionRuleAPI.ts`, `Utils/AI/Security/DetectionRuleDraft.ts`, and
//! `Types/SecurityEvent/DetectionRuleAiDraft.ts`).
//!
//! Takes a plain-language description ("ten failed sign-ins from one IP address in five minutes"),
//! includes the project's watchlist names/descriptions (never their values), asks OneUptime AI for
//! one Sigma rule file in YAML, and validates it the exact way `DetectionRuleHooks` validates a
//! rule on save (parse whole, no unresolved correlation references, only the project's watchlists,
//! every Sigma rule compiles for ClickHouse). Retries once with the validation error before
//! refusing; nothing is saved.

use crate::caller::RequestHeaders;
use crate::caller_guard::{first_refusal, Check, Envelope};
use crate::sigma_clickhouse::compile;
use crate::state::PlatformDomainState;
use crate::PlatformError;
use axum::body::Bytes;
use axum::extract::State;
use axum::response::{IntoResponse, Response};
use axum::Json;
use ou_ai::prompt_text::field as prompt_field;
use ou_ai::{
    AiLogRequest, LLMMessage, ProjectLlm, AI_DETECTION_RULE_DRAFT_FEATURE,
    INTERACTIVE_AI_GENERATION_TIMEOUT_MS,
};
use ou_db_pg::server_products::ProductKey;
use ou_db_pg::DbError;
use ou_model_hooks::js;
use ou_security::sigma::watchlists::{
    bind as bind_watchlists, definition_references, name_key, SigmaWatchlist, SigmaWatchlists,
};
use ou_security::sigma::{parse_definition, DetectionRuleDefinition};
use ou_wire::ExceptionCode;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;

/// Minimum trimmed UTF-16 length of a description (`DETECTION_RULE_DRAFT_DESCRIPTION_MIN_LENGTH`).
pub const DETECTION_RULE_DRAFT_DESCRIPTION_MIN_LENGTH: usize = 10;

/// Maximum trimmed UTF-16 length of a description (`DETECTION_RULE_DRAFT_DESCRIPTION_MAX_LENGTH`).
pub const DETECTION_RULE_DRAFT_DESCRIPTION_MAX_LENGTH: usize = 2000;

/// Maximum output tokens for a drafted rule (`DRAFT_MAX_OUTPUT_TOKENS`).
const DRAFT_MAX_OUTPUT_TOKENS: u32 = 2000;

/// Maximum attempts: once, and once more to fix a validation error
/// (`DETECTION_RULE_DRAFT_MAX_ATTEMPTS`).
pub const DETECTION_RULE_DRAFT_MAX_ATTEMPTS: usize = 2;

/// Maximum watchlists read for a project (`SECURITY_WATCHLISTS_PER_PROJECT_MAX`).
const SECURITY_WATCHLISTS_PER_PROJECT_MAX: i64 = 100;

/// Maximum characters of a watchlist description sent in the prompt
/// (`DRAFT_WATCHLIST_DESCRIPTION_MAX_LENGTH`).
const DRAFT_WATCHLIST_DESCRIPTION_MAX_LENGTH: usize = 200;

/// System prompt for drafting Sigma rules (`DETECTION_RULE_DRAFT_SYSTEM_PROMPT`).
pub const DETECTION_RULE_DRAFT_SYSTEM_PROMPT: &str = r#"You write Sigma detection rules for OneUptime's Security Events. Write exactly ONE rule file in YAML that detects what the user describes, and nothing else: no prose, no explanation, no Markdown fences.

The events are OCSF-normalized, with these typed fields (use them by these names):
- text: className (e.g. Authentication, Process Activity, Network Activity, DNS Activity, Account Change, Detection Finding), activityName, categoryName, statusName (Success, Failure), severityName, message, vendorName, productName, ruleName, principalUser, principalHost, principalIp, principalProcess, processName, processPath, processCommandLine, parentProcessName, parentProcessPath, parentProcessCommandLine, targetUser, targetHost, targetIp, targetResource
- numbers: classUid, categoryUid, severityId, targetPort
- arrays: mitreTactics, mitreTechniques, observables
Common spellings work too (CommandLine, Image, ParentImage, User, src_ip, dst_ip, DestinationPort). Any other field name is read from the event's original attributes by its exact path (e.g. eventType for Okta, outcome.result).

Matching is case-insensitive. Modifiers: |contains, |startswith, |endswith, |all, |re, |cidr, |gt, |gte, |lt, |lte, |cased, and |expand, which matches a field against one of the project's watchlists, written alone as principalUser|expand: '%vip_users%'. Read a watchlist only when the request lists one that fits what the user describes.

A rule with one detection fires on every matching event. To count, sequence or find something new, write a Sigma correlation in the SAME file - the correlation first, then each rule it reads, separated by "---", each read rule with its own "name:" - of one of these types:
- event_count: at least N matching events per group within a timespan (condition: gte: N)
- value_count: at least N distinct values of a field per group (condition: field: <field>, gte: N)
- temporal: all of the named rules match for the same group within a timespan
- temporal_ordered: the named rules match in that order within a timespan
- new_value: a value of a field never seen for the group in the timespan before (condition: field: <field>)
group-by takes the typed fields above. A timespan is at most 24h, except new_value's history, at most 30d.

Always write: title, id (a new random UUID v4), description (one sentence), level (informational, low, medium, high or critical) and, when you know them, MITRE ATT&CK tags (attack.<tactic>, attack.t<number>).

Examples of valid rules:"#;

const DRAFT_INSTRUCTION: &str = "Write the Sigma rule file for this. Answer with the YAML only.";

/// The three Rule Library examples included in the system prompt (`EXAMPLE_RULE_IDS`):
/// a single rule, a counting sequence, and a first-seen correlation.
const EXAMPLE_RULES: &[(&str, &str)] = &[
    (
        "Encoded PowerShell command",
        r#"title: Encoded PowerShell command
id: 50e60fa4-eddb-4138-b68b-1f928a8f1f10
description: PowerShell started with a base64-encoded command.
level: high
tags:
  - attack.execution
  - attack.stealth
  - attack.t1059.001
  - attack.t1027
detection:
  selection_powershell:
    CommandLine|contains:
      - powershell
      - pwsh
  selection_encoded:
    CommandLine|contains:
      - ' -enc '
      - ' -encodedcommand '
      - ' -ec '
      - ' -e JAB'
  condition: selection_powershell and selection_encoded"#,
    ),
    (
        "Failed sign-ins, then a success from the same address",
        r#"title: Failed sign-ins, then a success from the same address
id: 1e112332-583d-4fd9-b688-9b5d715d5896
description: Many failed sign-ins from one IP address, then one from it that worked.
level: high
tags:
  - attack.credential_access
  - attack.t1110
  - attack.initial_access
  - attack.t1078
correlation:
  type: temporal_ordered
  rules:
    - failed_sign_ins
    - successful_sign_in
  group-by:
    - principalIp
  timespan: 10m
---
title: Five failed sign-ins
name: failed_sign_ins
correlation:
  type: event_count
  rules:
    - failed_sign_in
  group-by:
    - principalIp
  timespan: 10m
  condition:
    gte: 5
---
title: Failed sign-in
name: failed_sign_in
detection:
  selection:
    className: Authentication
    statusName: Failure
  condition: selection
---
title: Successful sign-in
name: successful_sign_in
detection:
  selection:
    className: Authentication
    statusName: Success
  condition: selection"#,
    ),
    (
        "Sign-in from an address the account never used",
        r#"title: Sign-in from an address the account never used
id: e65a43a0-6eb3-4441-beff-ecdfc5f0b8f4
description: The first sign-in of an account from an IP address in two weeks.
level: low
tags:
  - attack.initial_access
  - attack.t1078
correlation:
  type: new_value
  rules:
    - successful_sign_in
  group-by:
    - principalUser
  timespan: 14d
  condition:
    field: principalIp
---
title: Successful sign-in
name: successful_sign_in
detection:
  selection:
    className: Authentication
    statusName: Success
  condition: selection"#,
    ),
];

/// A watchlist as the draft prompt names it: never its values (`DetectionRuleDraftWatchlist`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetectionRuleDraftWatchlist {
    /// Watchlist name.
    pub name: String,
    /// Entity type (`holds`).
    pub holds: String,
    /// Watchlist description.
    pub description: String,
}

/// Validated draft returned by OneUptime AI (`DetectionRuleDraftResult`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetectionRuleDraftResult {
    /// Validated Sigma YAML.
    pub sigma_rule_yaml: String,
    /// Title from the parsed Sigma rule or correlation.
    pub title: String,
    /// Whether the drafted rule is a Sigma correlation.
    pub is_correlation: bool,
}

impl DetectionRuleDraftResult {
    /// Serializes to Node's wire shape.
    pub fn to_json(&self) -> Value {
        json!({
            "sigmaRuleYaml": self.sigma_rule_yaml,
            "title": self.title,
            "isCorrelation": self.is_correlation,
        })
    }
}

/// Whether `description` is within bounds for drafting (`isDetectionRuleDraftDescription`).
pub fn is_detection_rule_draft_description(description: &str) -> bool {
    let trimmed = js::trim(description);
    let len = js::length(trimmed);
    (DETECTION_RULE_DRAFT_DESCRIPTION_MIN_LENGTH..=DETECTION_RULE_DRAFT_DESCRIPTION_MAX_LENGTH)
        .contains(&len)
}

/// Extracts the YAML from a model's answer: inside the first Markdown code fence when it wrote
/// one, else the whole trimmed answer (`extractDraftYaml`).
pub fn extract_draft_yaml(answer: &str) -> String {
    let text = js::trim(answer);
    let fence = "```";
    let Some(open) = text.find(fence) else {
        return text.to_string();
    };
    let Some(rel_line_end) = text[open..].find('\n') else {
        return text.to_string();
    };
    let after_open_line = open + rel_line_end + 1;
    let body = match text[after_open_line..].find(fence) {
        Some(rel_close) => &text[after_open_line..after_open_line + rel_close],
        None => &text[after_open_line..],
    };
    js::trim(body).to_string()
}

/// Validates a drafted Sigma YAML rule the exact way `DetectionRule` validates on save
/// (`validateDraftYaml`).
///
/// # Errors
///
/// Human-readable validation problem (returned to the model for retry or to the caller as 400).
pub fn validate_draft_yaml(
    yaml: &str,
    watchlist_names: &[String],
) -> Result<DetectionRuleDraftResult, String> {
    let mut definition = parse_definition(yaml, None)?;

    if let DetectionRuleDefinition::Correlation {
        unresolved_references,
        ..
    } = &definition
    {
        if !unresolved_references.is_empty() {
            return Err(format!(
                "the correlation reads rules the file does not hold: {}. Write each rule it reads into the same file, with its name.",
                unresolved_references.join(", ")
            ));
        }
    }

    let references = definition_references(&definition);
    if !references.is_empty() {
        let mut available = SigmaWatchlists::new();
        for name in watchlist_names {
            available.insert(
                name_key(name),
                SigmaWatchlist {
                    name: name.clone(),
                    entity_type: "Other".to_string(),
                    exact_values: Vec::new(),
                    patterns: Vec::new(),
                    ranges: Vec::new(),
                    feed: None,
                },
            );
        }
        let missing: Vec<String> = references
            .iter()
            .filter(|(key, _)| !available.contains_key(key))
            .map(|(_, name)| name.clone())
            .collect();
        if !missing.is_empty() {
            return Err(format!(
                "the rule reads watchlists the project does not have: {}. Read only the watchlists the request lists, or match the values in the rule itself.",
                missing.join(", ")
            ));
        }
        definition = bind_watchlists(definition, &available)?;
    }

    for rule in definition.rules() {
        compile(rule)?;
    }

    let is_correlation = matches!(definition, DetectionRuleDefinition::Correlation { .. });
    let title = definition.header().title.clone();

    Ok(DetectionRuleDraftResult {
        sigma_rule_yaml: yaml.to_string(),
        title,
        is_correlation,
    })
}

/// Builds the system and user messages for drafting a Sigma rule (`buildDraftMessages`).
pub fn build_draft_messages(
    description: &str,
    watchlists: &[DetectionRuleDraftWatchlist],
) -> Vec<LLMMessage> {
    let examples: Vec<String> = EXAMPLE_RULES
        .iter()
        .map(|(title, yaml)| format!("# {title}\n{}", yaml.trim()))
        .collect();
    let system_content = format!(
        "{DETECTION_RULE_DRAFT_SYSTEM_PROMPT}\n\n{}",
        examples.join("\n\n# ---- next example ----\n\n")
    );

    let sanitized_description = prompt_field(
        Some(description),
        DETECTION_RULE_DRAFT_DESCRIPTION_MAX_LENGTH,
        None,
    );
    let mut user_content = format!(
        "{DRAFT_INSTRUCTION}\n\nWhat to detect: {}",
        json!(sanitized_description)
    );
    if !watchlists.is_empty() {
        let listed: Vec<Value> = watchlists
            .iter()
            .map(|watchlist| {
                json!({
                    "name": watchlist.name,
                    "holds": watchlist.holds,
                    "description": prompt_field(
                        Some(&watchlist.description),
                        DRAFT_WATCHLIST_DESCRIPTION_MAX_LENGTH,
                        None,
                    ),
                })
            })
            .collect();
        user_content.push_str(&format!(
            "\n\nThe project's watchlists (a rule reads one as field|expand: '%name%'): {}",
            Value::Array(listed)
        ));
    }

    vec![
        LLMMessage::system(system_content),
        LLMMessage::user(user_content),
    ]
}

async fn read_draft_watchlists(
    pool: &PgPool,
    project_id: Uuid,
) -> Vec<DetectionRuleDraftWatchlist> {
    let rows = sqlx::query(
        r#"SELECT "name", "entityType", "description"
           FROM "SecurityWatchlist"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
           ORDER BY "name" ASC
           LIMIT $2"#,
    )
    .bind(project_id)
    .bind(SECURITY_WATCHLISTS_PER_PROJECT_MAX)
    .fetch_all(pool)
    .await;

    let rows = match rows {
        Ok(rows) => rows,
        Err(error) => {
            tracing::warn!(
                %project_id,
                %error,
                "DetectionRuleDraft: could not read the project's watchlists; drafting without them"
            );
            return Vec::new();
        }
    };

    rows.iter()
        .filter_map(|row| {
            let name: String = row
                .try_get::<Option<String>, _>("name")
                .ok()
                .flatten()
                .filter(|name| !name.is_empty())?;
            let holds = row
                .try_get::<Option<String>, _>("entityType")
                .ok()
                .flatten()
                .filter(|holds| !holds.is_empty())
                .unwrap_or_else(|| "Other".to_string());
            let description = row
                .try_get::<Option<String>, _>("description")
                .ok()
                .flatten()
                .unwrap_or_default();
            Some(DetectionRuleDraftWatchlist {
                name,
                holds,
                description,
            })
        })
        .collect()
}

/// Drafts a Sigma detection rule from `description` using `llm` (`DetectionRuleDraft.draft`).
///
/// # Errors
///
/// Returns `DbError::BadData` on invalid descriptions or un-runnable drafts after 2 attempts, or
/// propagates project AI kill-switch / LLM errors.
pub async fn draft_detection_rule(
    llm: &dyn ProjectLlm,
    pool: &PgPool,
    project_id: Uuid,
    user_id: Option<Uuid>,
    description: &str,
) -> Result<DetectionRuleDraftResult, DbError> {
    let description = js::trim(description);
    if !is_detection_rule_draft_description(description) {
        return Err(DbError::BadData(
            "Describe what the rule should detect, in a sentence or two.".to_string(),
        ));
    }

    // Project AI kill switch before any token is spent.
    llm.assert_project_ai_enabled(project_id).await?;

    let watchlists = read_draft_watchlists(pool, project_id).await;
    let watchlist_names: Vec<String> = watchlists.iter().map(|w| w.name.clone()).collect();
    let mut messages = build_draft_messages(description, &watchlists);
    let mut last_error = String::new();

    for _attempt in 0..DETECTION_RULE_DRAFT_MAX_ATTEMPTS {
        let mut request = AiLogRequest::new(
            project_id,
            AI_DETECTION_RULE_DRAFT_FEATURE,
            messages.clone(),
        );
        request.user_id = user_id;
        request.max_tokens = Some(DRAFT_MAX_OUTPUT_TOKENS);
        request.temperature = Some(0.2);
        // The person waits on the form: one attempt, within the proxy's budget.
        request.request_timeout_in_ms = Some(INTERACTIVE_AI_GENERATION_TIMEOUT_MS);
        request.request_retries = Some(0);
        // The description may name the project's systems: no previews kept.
        request.store_content_previews = false;

        let response = llm.execute_with_logging(request).await?;
        let yaml = extract_draft_yaml(&response.content);

        match validate_draft_yaml(&yaml, &watchlist_names) {
            Ok(draft) => return Ok(draft),
            Err(error) => {
                last_error = error;
                // Once more, told what was wrong; the answer is the model's own YAML.
                messages.push(LLMMessage::assistant(yaml, None));
                messages.push(LLMMessage::user(format!(
                    "That rule cannot be saved: {last_error}. Write the corrected rule file. Answer with the YAML only."
                )));
            }
        }
    }

    Err(DbError::BadData(format!(
        "OneUptime AI could not write a rule OneUptime can run for that description ({last_error}). Try describing it differently, or write the rule yourself."
    )))
}

static DRAFT_WITH_AI_CHECKS: [Check; 4] = [
    Check::SignedIn,
    Check::ProductOn(ProductKey::SecurityEvents),
    Check::Member,
    Check::CanCreate(
        "DetectionRule",
        "Drafting a detection rule takes a role that can create detection rules.",
    ),
];

/// `POST /detection-rule/draft-with-ai` with `{ description }`.
pub(crate) async fn post_draft_with_ai(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    body: Bytes,
) -> Response {
    let body: Value = serde_json::from_slice(&body).unwrap_or_default();
    let no_params = HashMap::new();
    if let Some(refused) = first_refusal(
        &DRAFT_WITH_AI_CHECKS,
        Envelope::Thrown,
        &state,
        &headers,
        &no_params,
        &body,
    )
    .await
    {
        return refused;
    }

    let props = match headers.props() {
        Ok(props) => props,
        Err(refused) => return refused.into_response(),
    };
    let Some(project_id) = props
        .normalized_tenant_id()
        .and_then(|id| Uuid::parse_str(&id).ok())
    else {
        return PlatformError::Thrown {
            code: ExceptionCode::BadDataException,
            message: "Project ID is required".to_string(),
        }
        .into_response();
    };
    let user_id = props
        .user_id
        .as_deref()
        .and_then(|id| Uuid::parse_str(id).ok());
    let description = body
        .get("description")
        .and_then(Value::as_str)
        .unwrap_or_default();

    // Validate description before checking LLM/DB availability so invalid inputs always get 400.
    if !is_detection_rule_draft_description(description) {
        return PlatformError::Thrown {
            code: ExceptionCode::BadDataException,
            message: "Describe what the rule should detect, in a sentence or two.".to_string(),
        }
        .into_response();
    }

    let Some(pool) = state.store.pg_pool() else {
        return PlatformError::Thrown {
            code: ExceptionCode::ServerException,
            message: "The project's database is not reachable.".to_string(),
        }
        .into_response();
    };
    let Some(llm) = state.project_llm.as_deref() else {
        return PlatformError::Thrown {
            code: ExceptionCode::ServerException,
            message: "OneUptime AI is not configured on this server.".to_string(),
        }
        .into_response();
    };

    match draft_detection_rule(llm, pool, project_id, user_id, description).await {
        Ok(draft) => Json(draft.to_json()).into_response(),
        Err(error) => PlatformError::Thrown {
            code: error.exception_code(),
            message: error.to_string(),
        }
        .into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn description_bounds_match_node() {
        assert!(!is_detection_rule_draft_description(""));
        assert!(!is_detection_rule_draft_description("   ssh   "));
        assert!(is_detection_rule_draft_description("ssh brute force"));
        assert!(is_detection_rule_draft_description(&"a".repeat(10)));
        assert!(is_detection_rule_draft_description(&"a".repeat(2000)));
        assert!(!is_detection_rule_draft_description(&"a".repeat(2001)));
    }

    #[test]
    fn extract_draft_yaml_strips_code_fence_or_returns_trimmed_text() {
        assert_eq!(extract_draft_yaml("  title: Foo\n  "), "title: Foo");
        assert_eq!(
            extract_draft_yaml("Here is the rule:\n```yaml\ntitle: Foo\nlevel: high\n```\nDone."),
            "title: Foo\nlevel: high"
        );
        assert_eq!(
            extract_draft_yaml("```\ntitle: Unclosed\nlevel: low"),
            "title: Unclosed\nlevel: low"
        );
    }

    #[test]
    fn example_rules_all_validate_cleanly() {
        for (title, yaml) in EXAMPLE_RULES {
            let validated = validate_draft_yaml(yaml, &[]);
            assert!(
                validated.is_ok(),
                "example `{title}` failed validation: {:?}",
                validated.err()
            );
            if let Ok(result) = validated {
                assert_eq!(result.title, *title);
            }
        }
    }

    #[test]
    fn validate_draft_yaml_enforces_self_contained_correlations_and_watchlists() {
        let unresolved = r#"title: Broken correlation
id: 11111111-1111-4111-8111-111111111111
level: high
correlation:
  type: event_count
  rules:
    - missing_base
  group-by:
    - principalIp
  timespan: 5m
  condition:
    gte: 5
"#;
        let err = validate_draft_yaml(unresolved, &[])
            .err()
            .unwrap_or_default();
        assert!(
            err.contains("the correlation reads rules the file does not hold: missing_base"),
            "{err}"
        );

        let with_watchlist = r#"title: VIP login
id: 22222222-2222-4222-8222-222222222222
level: medium
detection:
  selection:
    className: Authentication
    principalUser|expand: '%vip_users%'
  condition: selection
"#;
        let err = validate_draft_yaml(with_watchlist, &[])
            .err()
            .unwrap_or_default();
        assert!(
            err.contains("the rule reads watchlists the project does not have: vip_users"),
            "{err}"
        );
        assert!(validate_draft_yaml(with_watchlist, &["vip_users".to_string()]).is_ok());
    }

    #[test]
    fn build_draft_messages_includes_examples_and_watchlists() {
        let watchlists = vec![DetectionRuleDraftWatchlist {
            name: "vip_users".to_string(),
            holds: "User".to_string(),
            description: "Executives and admins".to_string(),
        }];
        let messages = build_draft_messages("VIP sign-in failures", &watchlists);
        assert_eq!(messages.len(), 2);
        assert!(messages[0].content.contains("# Encoded PowerShell command"));
        assert!(messages[0].content.contains("# ---- next example ----"));
        assert!(messages[1]
            .content
            .contains("What to detect: \"VIP sign-in failures\""));
        assert!(messages[1]
            .content
            .contains("The project's watchlists (a rule reads one as field|expand: '%name%'):"));
        assert!(messages[1].content.contains("\"vip_users\""));
    }
}
