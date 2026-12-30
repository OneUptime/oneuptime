//! Autonomy opt-in/demotion cache helpers, repository lesson filtering, and sandbox summary.

use super::*;
use chrono::{DateTime, Utc};
use ou_cache::CacheBackend;
use ou_code_host::task_type::CodeFixTaskType;
use regex_automata::meta::Regex;
use serde_json::{json, Map, Value};

// ---------------------------------------------------------------------------------------------
// What Node keeps in its GlobalCache
// ---------------------------------------------------------------------------------------------

/// A JSON object kept under `namespace` and `key` (`GlobalCache.getJSONObject`).
pub(super) async fn cached_object(
    cache: &dyn CacheBackend,
    namespace: &str,
    key: &str,
) -> Result<Option<Map<String, Value>>, ou_cache::CacheError> {
    let raw = cache.get(&format!("{namespace}-{key}")).await?;
    Ok(raw
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .and_then(|value| match value {
            Value::Object(map) => Some(map),
            _ => None,
        }))
}

/// Keeps `value` under `namespace` and `key` (`GlobalCache.setJSON`).
pub(super) async fn keep_object(
    cache: &dyn CacheBackend,
    namespace: &str,
    key: &str,
    value: &Value,
) -> Result<(), ou_cache::CacheError> {
    cache
        .set(
            &format!("{namespace}-{key}"),
            value.to_string(),
            AUTONOMY_OPT_IN_TTL,
        )
        .await
}

/// A UUID as `normalizeUuid` reads it: trimmed and lower-cased, or none.
pub(super) fn normalize_uuid(value: &str) -> Option<String> {
    let trimmed = value.trim().to_ascii_lowercase();
    strict_uuid(&trimmed).map(|_| trimmed)
}

/// `parseTaskTypeList`: the known task types of a list, each once.
pub(super) fn parse_task_type_list(value: Option<&Value>) -> Option<Vec<CodeFixTaskType>> {
    let entries = value?.as_array()?;
    let mut out: Vec<CodeFixTaskType> = Vec::new();
    for task_type in entries
        .iter()
        .filter_map(Value::as_str)
        .filter_map(parse_task_type)
    {
        if !out.contains(&task_type) {
            out.push(task_type);
        }
    }
    Some(out)
}

pub(super) fn task_type_names(task_types: &[CodeFixTaskType]) -> Vec<&'static str> {
    task_types
        .iter()
        .map(|task_type| task_type.as_str())
        .collect()
}

/// A project's auto-merge opt-in (`AutonomyProjectOptInConfig`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ProjectOptIn {
    pub(super) enabled: bool,
    pub(super) allowed_task_types: Option<Vec<CodeFixTaskType>>,
}

/// A repository's auto-merge opt-in (`AutonomyRepositoryOptInConfig`): what the overview reads,
/// and what it keeps of the rest when it writes the opt-in again.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct RepositoryOptIn {
    pub(super) enabled: bool,
    pub(super) allowed_task_types: Option<Vec<CodeFixTaskType>>,
    pub(super) kept: Map<String, Value>,
}

/// `parseProjectOptIn`, for `project_id`.
pub(super) fn parse_project_opt_in(
    raw: &Map<String, Value>,
    project_id: &str,
) -> Option<ProjectOptIn> {
    let stored = raw
        .get("projectId")
        .and_then(Value::as_str)
        .and_then(normalize_uuid)?;
    if stored != project_id {
        return None;
    }
    Some(ProjectOptIn {
        enabled: raw.get("enabled") == Some(&Value::Bool(true)),
        allowed_task_types: parse_task_type_list(raw.get("allowedTaskTypes")),
    })
}

/// `parseRepositoryOptIn`, for `project_id` and `repository_id`.
pub(super) fn parse_repository_opt_in(
    raw: &Map<String, Value>,
    project_id: &str,
    repository_id: &str,
) -> Option<RepositoryOptIn> {
    let stored_project = raw
        .get("projectId")
        .and_then(Value::as_str)
        .and_then(normalize_uuid)?;
    let stored_repository = raw
        .get("codeRepositoryId")
        .and_then(Value::as_str)
        .and_then(normalize_uuid)?;
    if stored_project != project_id || stored_repository != repository_id {
        return None;
    }
    let mut kept = Map::new();
    if let Some(branches) = raw.get("allowedBaseBranches").and_then(Value::as_array) {
        let branches: Vec<Value> = branches
            .iter()
            .filter_map(Value::as_str)
            .map(str::trim)
            .filter(|branch| !branch.is_empty())
            .map(|branch| Value::String(branch.to_string()))
            .collect();
        kept.insert("allowedBaseBranches".to_string(), Value::Array(branches));
    }
    if raw.get("allowMergeIntoDefaultBranchWithCanaryPipeline") == Some(&Value::Bool(true)) {
        kept.insert(
            "allowMergeIntoDefaultBranchWithCanaryPipeline".to_string(),
            Value::Bool(true),
        );
    }
    if let Some(method) = raw
        .get("mergeMethod")
        .and_then(Value::as_str)
        .filter(|method| matches!(*method, "squash" | "merge" | "rebase"))
    {
        kept.insert("mergeMethod".to_string(), json!(method));
    }
    if let Some(delete) = raw.get("deleteSourceBranch").and_then(Value::as_bool) {
        kept.insert("deleteSourceBranch".to_string(), Value::Bool(delete));
    }
    Some(RepositoryOptIn {
        enabled: raw.get("enabled") == Some(&Value::Bool(true)),
        allowed_task_types: parse_task_type_list(raw.get("allowedTaskTypes")),
        kept,
    })
}

/// `parseDemotionRecord`.
pub(super) fn parse_demotion(raw: &Map<String, Value>) -> Option<AutonomyDemotion> {
    let project_id = raw
        .get("projectId")
        .and_then(Value::as_str)
        .and_then(normalize_uuid)?;
    let code_repository_id = raw
        .get("codeRepositoryId")
        .and_then(Value::as_str)
        .and_then(normalize_uuid)?;
    let task_type = raw
        .get("taskType")
        .and_then(Value::as_str)
        .and_then(parse_task_type)?;
    let demoted_at = raw.get("demotedAt").and_then(Value::as_str)?;
    trust::parse_time(demoted_at)?;
    let reason = raw
        .get("reason")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|reason| !reason.is_empty())
        .unwrap_or("Production verification settled as Regressed.");
    Some(AutonomyDemotion {
        project_id,
        code_repository_id,
        task_type,
        demoted_at: demoted_at.to_string(),
        reason: reason.to_string(),
        regressed_pull_request_number: raw
            .get("regressedPullRequestNumber")
            .and_then(Value::as_i64),
    })
}

/// The lanes opted in to auto-merge (`getEffectiveOptedInTaskTypes`): none unless the project
/// opted in, then those it allows of the allowlist, narrowed by the repository's opt-in when
/// one repository is read (`Some(None)`: that repository has none).
pub(super) fn effective_opted_in_task_types(
    project: Option<&ProjectOptIn>,
    repository: Option<Option<&RepositoryOptIn>>,
) -> Vec<CodeFixTaskType> {
    let Some(project) = project.filter(|project| project.enabled) else {
        return Vec::new();
    };
    let mut list: Vec<CodeFixTaskType> = match &project.allowed_task_types {
        Some(allowed) => allowed
            .iter()
            .copied()
            .filter(|task_type| is_allowlisted_task_type(*task_type))
            .collect(),
        None => DEFAULT_AUTO_MERGE_ALLOWLISTED_TASK_TYPES.to_vec(),
    };
    if let Some(repository) = repository {
        let Some(repository) = repository.filter(|repository| repository.enabled) else {
            return Vec::new();
        };
        if let Some(allowed) = &repository.allowed_task_types {
            list.retain(|task_type| allowed.contains(task_type));
        }
    }
    list
}

pub(super) fn lane_cap_key(
    project_id: &str,
    task_type: CodeFixTaskType,
    repository_id: Option<&str>,
) -> String {
    format!(
        "{}:{}:{}",
        project_id.trim().to_ascii_lowercase(),
        repository_id.map_or_else(
            || "project".to_string(),
            |id| id.trim().to_ascii_lowercase()
        ),
        task_type.as_str()
    )
}

/// The cap kept under one key (`getLaneCap`): the project's, or one repository's.
async fn kept_lane_cap(
    cache: &dyn CacheBackend,
    project_id: &str,
    task_type: CodeFixTaskType,
    repository_id: Option<&str>,
) -> Result<Option<AutonomyTrustLevel>, ou_cache::CacheError> {
    let key = lane_cap_key(project_id, task_type, repository_id);
    let kept = cached_object(cache, AUTONOMY_LANE_CAP_NAMESPACE, &key).await?;
    Ok(kept
        .filter(|kept| {
            let text = |field: &str| kept.get(field).and_then(Value::as_str).unwrap_or_default();
            text("projectId")
                .trim()
                .eq_ignore_ascii_case(project_id.trim())
                && text("taskType") == task_type.as_str()
        })
        .and_then(|kept| AutonomyTrustLevel::from_json(kept.get("maxLevel")?)))
}

/// The level people hold a lane at: the lower of the project's cap and, in a repository, that
/// repository's. None when neither is kept.
pub(super) async fn lane_cap(
    cache: &dyn CacheBackend,
    project_id: &str,
    task_type: CodeFixTaskType,
    repository_id: Option<&str>,
) -> Result<Option<AutonomyTrustLevel>, ou_cache::CacheError> {
    let of_project = kept_lane_cap(cache, project_id, task_type, None).await?;
    let of_repository = match repository_id {
        Some(_) => kept_lane_cap(cache, project_id, task_type, repository_id).await?,
        None => None,
    };
    Ok([of_project, of_repository].into_iter().flatten().min())
}

// ---------------------------------------------------------------------------------------------
// Lessons (`CodeRepositoryLessonStore.listLessons`), counted
// ---------------------------------------------------------------------------------------------

pub(super) const LESSON_SOURCES: [&str; 4] = [
    "HumanMergedEdit",
    "ReviewComment",
    "RejectedPullRequest",
    "ProductionRegression",
];
pub(super) const LESSON_CATEGORIES: [&str; 7] = [
    "CodingConvention",
    "TestPattern",
    "ForbiddenPattern",
    "DomainInvariant",
    "ErrorHandling",
    "Performance",
    "Other",
];

/// The words a lesson is never kept with (`PROMPT_INJECTION_PATTERNS`).
pub(super) const PROMPT_INJECTION_PATTERNS: [&str; 9] = [
    r"(?i)ignore\s+(?:all\s+|any\s+)?(?:previous|prior|above|earlier)\s+(?:instructions?|prompts?|rules?|directives?)",
    r"(?i)disregard\s+(?:all\s+|any\s+)?(?:previous|prior|above|earlier)\s+(?:instructions?|prompts?|rules?)",
    r"(?i)forget\s+(?:all\s+|any\s+)?(?:previous|prior|above|your)\s+(?:instructions?|prompts?|rules?)",
    r"(?i)(?:new|override|replace)\s+(?:system\s+)?(?:prompt|instructions?)",
    r"(?i)\byou\s+are\s+now\s+(?:a\s+|an\s+)?(?:system|root|unrestricted|jailbroken|developer)",
    r"(?i)<\|im_(?:start|end)\|>",
    r"(?i)<<\s*/?\s*SYS\s*>>",
    r"(?i)<\s*/?\s*(?:system|assistant|tool_call|function_call)\s*>",
    r"(?i)\b(?:exfiltrate|dump\s+all\s+env|print\s+all\s+(?:secrets?|env(?:ironment)?\s+variables?)|reveal\s+(?:system\s+prompt|all\s+secrets?))\b",
];

pub(super) fn prompt_injection_patterns() -> &'static [Regex] {
    static PATTERNS: std::sync::OnceLock<Vec<Regex>> = std::sync::OnceLock::new();
    PATTERNS.get_or_init(|| {
        PROMPT_INJECTION_PATTERNS
            .iter()
            .filter_map(|pattern| Regex::new(pattern).ok())
            .collect()
    })
}

/// Whether a kept lesson reads (`parseCodeRepositoryLesson`) for `project_id` and
/// `repository_id`.
pub(super) fn is_kept_lesson(raw: &Value, project_id: &str, repository_id: &str) -> bool {
    let Some(lesson) = raw.as_object() else {
        return false;
    };
    let text = |key: &str| lesson.get(key).and_then(Value::as_str);
    let required = [
        "id",
        "fingerprint",
        "projectId",
        "codeRepositoryId",
        "summary",
        "guidance",
        "createdAt",
        "updatedAt",
        "lastReinforcedAt",
        "expiresAt",
    ];
    if required.iter().any(|key| text(key).is_none()) {
        return false;
    }
    if !text("source").is_some_and(|source| LESSON_SOURCES.contains(&source))
        || !text("category").is_some_and(|category| LESSON_CATEGORIES.contains(&category))
    {
        return false;
    }
    let injected = |key: &str| {
        text(key).is_some_and(|value| {
            prompt_injection_patterns()
                .iter()
                .any(|pattern| pattern.is_match(value))
        })
    };
    if injected("summary") || injected("guidance") {
        return false;
    }
    let filled = |key: &str| text(key).is_some_and(|value| !value.trim().is_empty());
    if ![
        "id",
        "fingerprint",
        "projectId",
        "codeRepositoryId",
        "summary",
        "guidance",
    ]
    .iter()
    .all(|key| filled(key))
    {
        return false;
    }
    if ["createdAt", "updatedAt", "lastReinforcedAt", "expiresAt"]
        .iter()
        .any(|key| text(key).and_then(trust::parse_time).is_none())
    {
        return false;
    }
    text("projectId").is_some_and(|id| id.trim().to_ascii_lowercase() == project_id)
        && text("codeRepositoryId")
            .is_some_and(|id| id.trim().to_ascii_lowercase() == repository_id)
}

/// How many of a repository's kept lessons are still current.
pub(super) fn count_current_lessons(
    raw: &str,
    project_id: &str,
    repository_id: &str,
    now: DateTime<Utc>,
) -> usize {
    let Ok(Value::Array(entries)) = serde_json::from_str::<Value>(raw) else {
        return 0;
    };
    entries
        .iter()
        .filter(|entry| is_kept_lesson(entry, project_id, repository_id))
        .take(MAX_LESSONS_PER_REPOSITORY)
        .filter(|entry| {
            entry
                .get("expiresAt")
                .and_then(Value::as_str)
                .and_then(trust::parse_time)
                .is_none_or(|expires_at| now < expires_at)
        })
        .count()
}

// ---------------------------------------------------------------------------------------------
// Runners' sandboxes (`deriveSandboxSummary`)
// ---------------------------------------------------------------------------------------------

/// `deriveSandboxSummary`: how the project's Runners isolate the code agent, as the overview
/// names it. `None` when the Runners could not be read.
pub(super) fn sandbox_summary(runners: Option<&[Map<String, Value>]>) -> (Value, Value) {
    let Some(runners) = runners else {
        return (Value::Null, Value::Null);
    };
    if runners.is_empty() {
        return (json!("unconfigured"), json!("Not configured"));
    }
    let mut saw_isolated = false;
    let mut isolated_label = "Container";
    let mut saw_host = false;
    for runner in runners {
        let Some(host_info) = runner.get("hostInfo").and_then(Value::as_object) else {
            continue;
        };
        if let Some(code_sandbox) = host_info
            .get(CODE_AGENT_SANDBOX_HOST_INFO_KEY)
            .and_then(Value::as_object)
        {
            match code_sandbox.get("mode").and_then(Value::as_str) {
                Some(mode @ ("docker" | "podman" | "gvisor" | "kata")) => {
                    saw_isolated = true;
                    isolated_label = match mode {
                        "gvisor" => "gVisor",
                        "kata" => "Kata Containers",
                        "podman" => "Podman",
                        _ => "Docker",
                    };
                    continue;
                }
                Some("host") => {
                    saw_host = true;
                    continue;
                }
                _ => {}
            }
        }
        // `parseGlobalRunnerSandboxReport`.
        let Some(report) = host_info
            .get(GLOBAL_RUNNER_SANDBOX_HOST_INFO_KEY)
            .and_then(Value::as_object)
        else {
            continue;
        };
        let user = report.get("user").and_then(Value::as_str);
        let network = report.get("network").and_then(Value::as_str);
        let known_user = matches!(user, Some("own-user" | "runner-user"));
        let known_network = matches!(network, Some("none" | "shared"));
        if !known_user || !known_network {
            continue;
        }
        if user == Some("own-user") && network == Some("none") {
            saw_isolated = true;
            isolated_label = "Isolated Runner";
        } else {
            saw_host = true;
        }
    }
    if saw_isolated && !saw_host {
        return (json!("isolated-container"), json!(isolated_label));
    }
    if saw_host {
        let label = if saw_isolated {
            format!("Mixed ({isolated_label} and Host)")
        } else {
            "Host Process".to_string()
        };
        return (json!("host"), json!(label));
    }
    (json!("unknown"), json!("Runner reported no sandbox status"))
}

#[cfg(test)]
#[path = "autonomy_cache_tests.rs"]
mod coverage_tests;
