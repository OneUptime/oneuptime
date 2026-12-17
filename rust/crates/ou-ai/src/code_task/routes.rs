//! `CodeTaskAPI`'s reads: repositories, tasks, conversations and their progress.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::HeaderMap;
use axum::response::Response;
use chrono::{DateTime, Utc};
use ou_code_host::kind::CodeRepositoryType;
use ou_code_host::task_type::CodeFixTaskType;
use ou_db_pg::{DbError, InteractionProps};
use serde_json::{json, Map, Value};
use uuid::Uuid;

use super::access::{
    connection_summaries, count_repositories_by_connection, holds_any_of, is_code_readable,
    may_read_tasks_without_repository, not_reachable_message, repository_json, ConnectionState,
    ConnectionSummary, Repository, CODE_TASK_ASK_REFUSED_MESSAGE, CODE_TASK_NOT_FOUND_MESSAGE,
};
use super::fix_retry;
use super::host::{HostReader, NotRead};
use super::present::{
    self, change_stats, describe_origin, js_trim, last_activity, person_json, shown_pull_request,
    summary_json, turn_json, utf16_len, work_milliseconds, SummaryFacts, TurnFacts,
};
use super::reads::{
    ListScope, PullRequest, RepositoryStats, Turn, LIST_FILTERS, MAX_STEPS_PER_TURN,
};
use super::source_links::{
    match_frames, normalize_path, read_commit_sha, read_repository, Frame, MAX_REPOSITORIES_PROBED,
};
use super::{
    answer, assert_authenticated_project_member, body_of, caller, is_uuid, next_err, read_id,
    read_number, read_optional_id, CodeTaskApiState,
};
use crate::daily_limits::to_iso_string;

/// `CODE_TASK_BRANCHES_NOT_READ_MESSAGE`: the repository's Git server is on a network only
/// a Runner reaches.
pub const CODE_TASK_BRANCHES_NOT_READ_MESSAGE: &str = "OneUptime does not read this repository's branches: its Git server is on a network only your Runner reaches. A task starts from its main branch.";

/// `CODE_TASK_BRANCHES_UNREADABLE_MESSAGE`: the Git server did not answer.
pub const CODE_TASK_BRANCHES_UNREADABLE_MESSAGE: &str =
    "OneUptime could not read this repository's branches from its Git server. Try again in a moment.";

/// `CODE_TASK_BRANCH_NOT_FOUND_MESSAGE`.
pub const CODE_TASK_BRANCH_NOT_FOUND_MESSAGE: &str =
    "That branch is not in the repository any more. Pick another branch.";

/// The most branches listed for a picker (`CODE_TASK_LIMITS.maxListedBranches`).
const MAX_LISTED_BRANCHES: usize = 100;

/// The most repositories a page lists (`MAX_CODE_REPOSITORIES_PER_PAGE`).
const MAX_CODE_REPOSITORIES_PER_PAGE: i64 = 500;

/// The most tasks one read of summaries takes (`MAX_CODE_TASKS_PER_REQUEST`).
const MAX_CODE_TASKS_PER_REQUEST: usize = 50;

/// A page of tasks, unless the request says (`DEFAULT_PAGE_SIZE`, `MAX_PAGE_SIZE`).
const DEFAULT_PAGE_SIZE: i64 = 20;
const MAX_PAGE_SIZE: i64 = 50;

/// The most earlier turns one read returns (`MAX_EARLIER_TURNS_PER_READ`).
const MAX_EARLIER_TURNS_PER_READ: i64 = 50;

/// The most frames one read of source links takes (`MAX_FRAMES_LOCATED`).
const MAX_FRAMES_LOCATED: usize = 50;

/// The longest a task search is (`MAX_CODE_TASK_SEARCH_LENGTH`).
const MAX_CODE_TASK_SEARCH_LENGTH: usize = 120;

/// The longest a repository search is (`MAX_CODE_REPOSITORY_SEARCH_LENGTH`).
const MAX_CODE_REPOSITORY_SEARCH_LENGTH: usize = 200;

/// The longest a branch name is (`CODE_TASK_LIMITS.maxBranchNameLength`).
const MAX_BRANCH_NAME_LENGTH: usize = 255;

/// JavaScript's `Number.MAX_SAFE_INTEGER`.
const MAX_SAFE_INTEGER: i64 = 9_007_199_254_740_991;

/// Who reads a run's logged content (`canReadLogContent`).
const LOG_CONTENT_READERS: [&str; 2] = ["ProjectOwner", "ProjectAdmin"];

/// The caller, a member of the project, and the request's body - or the answer to a refusal.
async fn member(
    state: &CodeTaskApiState,
    headers: HeaderMap,
    path_params: HashMap<String, String>,
    raw: &Bytes,
) -> Result<(InteractionProps, Uuid, Map<String, Value>), Response> {
    let body = body_of(raw);
    let props = caller(state, headers, path_params, &body).await?;
    match assert_authenticated_project_member(&props) {
        Ok(project_id) => Ok((props, project_id, body)),
        Err(error) => Err(next_err(&error, &props)),
    }
}

/// A route's path parameter, as the caller resolver reads it.
pub(crate) fn param(name: &str, value: &str) -> HashMap<String, String> {
    HashMap::from([(name.to_string(), value.to_string())])
}

/// JavaScript's `text.trim().substring(0, max)`.
fn trimmed_to(text: &str, max: usize) -> String {
    let trimmed = js_trim(text);
    let mut taken = 0;
    let mut end = trimmed.len();
    for (index, character) in trimmed.char_indices() {
        taken += character.len_utf16();
        if taken > max {
            end = index;
            break;
        }
    }
    trimmed[..end].to_string()
}

/// `readCodeRepositorySearch`.
fn read_repository_search(raw: Option<&Value>) -> String {
    raw.and_then(Value::as_str)
        .map(|text| js_trim(&trimmed_to(text, MAX_CODE_REPOSITORY_SEARCH_LENGTH)).to_string())
        .unwrap_or_default()
}

/// `matchesCodeRepositorySearch`: by name, by "organization/repository", or by description.
fn matches_search(repository: &Repository, search: &str) -> bool {
    let needle = js_trim(search).to_lowercase();
    if needle.is_empty() {
        return true;
    }
    let full_name = match (&repository.organization_name, &repository.repository_name) {
        (Some(organization), Some(name)) => format!("{organization}/{name}"),
        _ => String::new(),
    };
    [
        repository.name.as_deref().unwrap_or(""),
        full_name.as_str(),
        repository.description.as_deref().unwrap_or(""),
    ]
    .iter()
    .any(|text| text.to_lowercase().contains(&needle))
}

/// `CodeRepositoryListScope`: which repositories a list is held to.
#[derive(Debug, Clone, Copy, Default)]
struct ListHeldTo {
    askable_only: bool,
    code_readable_only: bool,
}

/// `readRepositoryListScope`.
fn read_list_scope(body: &Map<String, Value>) -> ListHeldTo {
    ListHeldTo {
        askable_only: body.get("askableOnly") == Some(&Value::Bool(true)),
        code_readable_only: body.get("codeReadableOnly") == Some(&Value::Bool(true)),
    }
}

/// `CodeTaskRepositoryList.keepHeldTo`.
async fn keep_held_to(
    state: &CodeTaskApiState,
    props: &InteractionProps,
    project_id: Uuid,
    repositories: Vec<Repository>,
    summaries: &HashMap<Uuid, ConnectionSummary>,
    scope: ListHeldTo,
) -> Result<Vec<Repository>, DbError> {
    let mut held = repositories;
    if scope.code_readable_only {
        held.retain(|repository| is_code_readable(repository, summaries.get(&repository.id)));
    }
    if scope.askable_only {
        let ids: Vec<Uuid> = held.iter().map(|repository| repository.id).collect();
        let askable = if ids.is_empty() {
            HashSet::new()
        } else {
            state
                .access(props, project_id)
                .askable_repository_ids(&ids)
                .await?
        };
        held.retain(|repository| askable.contains(&repository.id));
    }
    Ok(held)
}

/// Whether the repository is connected.
fn is_connected(summaries: &HashMap<Uuid, ConnectionSummary>, id: Uuid) -> bool {
    summaries
        .get(&id)
        .is_some_and(|summary| summary.state == ConnectionState::Connected)
}

/// A repository's stats as Code reads them (`CodeRepositoryTaskStatsJSON`).
fn stats_json(stats: Option<&RepositoryStats>) -> Value {
    let empty = RepositoryStats::default();
    let stats = stats.unwrap_or(&empty);
    let mut json = Map::new();
    json.insert("working".to_string(), json!(stats.working));
    json.insert("waitingForYou".to_string(), json!(stats.waiting_for_you));
    json.insert(
        "openPullRequests".to_string(),
        json!(stats.open_pull_requests),
    );
    json.insert("taskCount".to_string(), json!(stats.task_count));
    if let Some(at) = stats.last_activity_at {
        json.insert("lastActivityAt".to_string(), json!(to_iso_string(at)));
    }
    Value::Object(json)
}

/// `CodeTaskAPI.toRepositoryListItems`: each repository with its stats.
async fn repository_list_items(
    state: &CodeTaskApiState,
    props: &InteractionProps,
    project_id: Uuid,
    repositories: &[Repository],
    connections: &HashMap<Uuid, ConnectionSummary>,
) -> Result<Vec<Value>, DbError> {
    if repositories.is_empty() {
        return Ok(Vec::new());
    }
    let ids: Vec<Uuid> = repositories
        .iter()
        .map(|repository| repository.id)
        .collect();
    let stats = state.runs(project_id).repository_stats(&ids, props).await?;
    let connection_use =
        count_repositories_by_connection(&state.db, project_id, connections).await?;
    Ok(repositories
        .iter()
        .map(|repository| {
            let mut json = repository_json(
                repository,
                connections.get(&repository.id),
                Some(&connection_use),
            );
            json.insert("stats".to_string(), stats_json(stats.get(&repository.id)));
            Value::Object(json)
        })
        .collect())
}

/// `POST /code-task/repositories` (`listRepositories`).
pub(crate) async fn repositories(
    State(state): State<Arc<CodeTaskApiState>>,
    headers: HeaderMap,
    raw: Bytes,
) -> Response {
    let (props, project_id, body) = match member(&state, headers, HashMap::new(), &raw).await {
        Ok(member) => member,
        Err(refusal) => return refusal,
    };
    let result = list_repositories(&state, &props, project_id, &body).await;
    answer(result, &props)
}

async fn list_repositories(
    state: &CodeTaskApiState,
    props: &InteractionProps,
    project_id: Uuid,
    body: &Map<String, Value>,
) -> Result<Value, DbError> {
    let search = read_repository_search(body.get("search"));
    let group = body
        .get("group")
        .and_then(Value::as_str)
        .filter(|group| matches!(*group, "connected" | "notConnected"));
    let by_activity = body.get("order").and_then(Value::as_str) == Some("activity");
    let skip = read_number(body.get("skip"), 0, 0, MAX_SAFE_INTEGER);
    let limit = read_number(
        body.get("limit"),
        MAX_CODE_REPOSITORIES_PER_PAGE,
        1,
        MAX_CODE_REPOSITORIES_PER_PAGE,
    );
    let access = state.access(props, project_id);
    let readable = access.list_readable_repositories().await?;
    let readable_ids: Vec<Uuid> = readable.iter().map(|repository| repository.id).collect();
    let summaries = connection_summaries(&state.db, project_id, &readable_ids).await?;
    let held = keep_held_to(
        state,
        props,
        project_id,
        readable,
        &summaries,
        read_list_scope(body),
    )
    .await?;

    let entries: Vec<(&Repository, bool)> = held
        .iter()
        .map(|repository| (repository, is_connected(&summaries, repository.id)))
        .collect();
    let found: Vec<(&Repository, bool)> = entries
        .iter()
        .copied()
        .filter(|(repository, _)| matches_search(repository, &search))
        .collect();
    let listed: Vec<(&Repository, bool)> = found
        .iter()
        .copied()
        .filter(|(_, connected)| match group {
            Some("connected") => *connected,
            Some(_) => !*connected,
            None => true,
        })
        .collect();

    let last_activity: HashMap<Uuid, DateTime<Utc>> = if by_activity && !listed.is_empty() {
        let ids: Vec<Uuid> = listed.iter().map(|(repository, _)| repository.id).collect();
        state.runs(project_id).last_activity(&ids, props).await?
    } else {
        HashMap::new()
    };
    let mut ordered: Vec<(usize, &Repository, bool)> = listed
        .iter()
        .enumerate()
        .map(|(index, (repository, connected))| (index, *repository, *connected))
        .collect();
    let connected_first = group.is_none();
    ordered.sort_by(|left, right| {
        if connected_first && left.2 != right.2 {
            return right.2.cmp(&left.2);
        }
        if by_activity {
            let activity = |id: &Uuid| {
                last_activity
                    .get(id)
                    .map(DateTime::timestamp_millis)
                    .unwrap_or(0)
            };
            let by = activity(&right.1.id).cmp(&activity(&left.1.id));
            if by != std::cmp::Ordering::Equal {
                return by;
            }
        }
        left.0.cmp(&right.0)
    });
    let start = usize::try_from(skip)
        .unwrap_or(usize::MAX)
        .min(ordered.len());
    let end = start
        .saturating_add(usize::try_from(limit).unwrap_or(0))
        .min(ordered.len());
    let page_ids: Vec<Uuid> = ordered[start..end]
        .iter()
        .map(|(_, repository, _)| repository.id)
        .collect();
    let page = in_order(
        access.readable_repositories_by_ids(&page_ids).await?,
        &page_ids,
    );
    let connections: HashMap<Uuid, ConnectionSummary> = page
        .iter()
        .filter_map(|repository| {
            summaries
                .get(&repository.id)
                .map(|summary| (repository.id, summary.clone()))
        })
        .collect();

    let not_connected: Vec<&(&Repository, bool)> =
        entries.iter().filter(|(_, connected)| !connected).collect();
    let on_github = |repository: &Repository| repository.provider() == CodeRepositoryType::GitHub;
    let facts = json!({
        "total": entries.len(),
        "connected": entries.len() - not_connected.len(),
        "notConnected": not_connected.len(),
        "areAllOnGitHub": entries.iter().all(|(repository, _)| on_github(repository)),
        "isAnyOnGitHub": entries.iter().any(|(repository, _)| on_github(repository)),
        "areAllNotConnectedOnGitHub": not_connected.iter().all(|(repository, _)| on_github(repository)),
        "isAnyNotConnectedOnGitHub": not_connected.iter().any(|(repository, _)| on_github(repository)),
    });
    let found_connected = found.iter().filter(|(_, connected)| *connected).count();
    let matches = json!({
        "connected": found_connected,
        "notConnected": found.len() - found_connected,
    });
    let without_repository = if may_read_tasks_without_repository(props) {
        state
            .runs(project_id)
            .count_tasks_without_repository(props)
            .await?
    } else {
        0
    };
    let items = repository_list_items(state, props, project_id, &page, &connections).await?;
    Ok(json!({
        "repositories": items,
        "count": listed.len(),
        "facts": facts,
        "matches": matches,
        "tasksWithoutRepositoryCount": without_repository,
    }))
}

/// `repositories` in the order `ids` names them.
fn in_order(repositories: Vec<Repository>, ids: &[Uuid]) -> Vec<Repository> {
    let mut by_id: HashMap<Uuid, Repository> = repositories
        .into_iter()
        .map(|repository| (repository.id, repository))
        .collect();
    ids.iter().filter_map(|id| by_id.remove(id)).collect()
}

/// `CodeTaskAPI.readIds`: up to `MAX_CODE_TASKS_PER_REQUEST` distinct UUIDs from the list.
pub(crate) fn read_ids(raw: Option<&Value>) -> Result<Vec<Uuid>, DbError> {
    let Some(list) = raw.and_then(Value::as_array) else {
        return Err(DbError::BadData(
            "Send the tasks to read as a list of their ids.".to_string(),
        ));
    };
    let mut seen = HashSet::new();
    let mut ids = Vec::new();
    for value in list.iter().take(MAX_CODE_TASKS_PER_REQUEST * 4) {
        if ids.len() >= MAX_CODE_TASKS_PER_REQUEST {
            break;
        }
        let Some(text) = value.as_str().filter(|text| is_uuid(text)) else {
            continue;
        };
        if let Ok(id) = Uuid::parse_str(text) {
            if seen.insert(id) {
                ids.push(id);
            }
        }
    }
    Ok(ids)
}

/// `POST /code-task/repositories-by-id` (`getRepositoriesById`).
pub(crate) async fn repositories_by_id(
    State(state): State<Arc<CodeTaskApiState>>,
    headers: HeaderMap,
    raw: Bytes,
) -> Response {
    let (props, project_id, body) = match member(&state, headers, HashMap::new(), &raw).await {
        Ok(member) => member,
        Err(refusal) => return refusal,
    };
    let result = async {
        if !body.get("repositoryIds").is_some_and(Value::is_array) {
            return Err(DbError::BadData(
                "Send the repositories to read as a list of their ids.".to_string(),
            ));
        }
        let ids = read_ids(body.get("repositoryIds"))?;
        if ids.is_empty() {
            return Ok(json!({ "repositories": [] }));
        }
        let access = state.access(&props, project_id);
        let readable = in_order(access.readable_repositories_by_ids(&ids).await?, &ids);
        let readable_ids: Vec<Uuid> = readable.iter().map(|repository| repository.id).collect();
        let connections = connection_summaries(&state.db, project_id, &readable_ids).await?;
        let held = keep_held_to(
            &state,
            &props,
            project_id,
            readable,
            &connections,
            read_list_scope(&body),
        )
        .await?;
        let items = repository_list_items(&state, &props, project_id, &held, &connections).await?;
        Ok(json!({ "repositories": items }))
    }
    .await;
    answer(result, &props)
}

/// `POST /code-task/repository/:repositoryId` (`getRepository`).
pub(crate) async fn repository(
    State(state): State<Arc<CodeTaskApiState>>,
    Path(repository_id): Path<String>,
    headers: HeaderMap,
    raw: Bytes,
) -> Response {
    let params = param("repositoryId", &repository_id);
    let (props, project_id, _) = match member(&state, headers, params, &raw).await {
        Ok(member) => member,
        Err(refusal) => return refusal,
    };
    let result = async {
        let repository_id = read_id(Some(&json!(repository_id)), "repository")?;
        let access = state.access(&props, project_id);
        let repository = access.get_readable_repository(repository_id).await?;
        let can_ask = access.can_ask(repository_id).await?;
        let blocker = state
            .gate()
            .blocker(&props, project_id, Some(&repository), can_ask)
            .await;
        let stats = state
            .runs(project_id)
            .repository_stats(&[repository_id], &props)
            .await?;
        let connections = connection_summaries(&state.db, project_id, &[repository_id]).await?;
        let connection_use =
            count_repositories_by_connection(&state.db, project_id, &connections).await?;
        Ok(json!({
            "repository": Value::Object(repository_json(
                &repository,
                connections.get(&repository_id),
                Some(&connection_use),
            )),
            "stats": stats_json(stats.get(&repository_id)),
            "canAsk": can_ask,
            "blocker": blocker.map(|blocker| blocker.to_json()).unwrap_or(Value::Null),
        }))
    }
    .await;
    answer(result, &props)
}

/// The task the route names, read as the caller may read it, with its repository
/// (`getReadableTask`).
pub(crate) async fn readable_task(
    state: &CodeTaskApiState,
    props: &InteractionProps,
    project_id: Uuid,
    raw_task_id: &str,
) -> Result<(Turn, Option<Repository>), DbError> {
    let task_id = read_id(Some(&json!(raw_task_id)), "task")?;
    let not_found = || DbError::NotFound(CODE_TASK_NOT_FOUND_MESSAGE.to_string());
    let task = state
        .runs(project_id)
        .find_task(task_id, Some(props), true)
        .await?
        .ok_or_else(not_found)?;
    let Some(repository_id) = task.code_repository_id else {
        if !may_read_tasks_without_repository(props) {
            return Err(not_found());
        }
        return Ok((task, None));
    };
    let repository = state
        .access(props, project_id)
        .find_readable_repository(repository_id)
        .await?
        .ok_or_else(not_found)?;
    Ok((task, Some(repository)))
}

/// `CodeTaskPresenter.summarize`: each task as a list row shows it.
async fn summarize(
    state: &CodeTaskApiState,
    props: &InteractionProps,
    project_id: Uuid,
    tasks: &[Turn],
) -> Result<Vec<Map<String, Value>>, DbError> {
    if tasks.is_empty() {
        return Ok(Vec::new());
    }
    let runs = state.runs(project_id);
    let ids: Vec<Uuid> = tasks.iter().map(|task| task.id).collect();
    let replies = runs.replies_read(&ids).await?;
    let outcomes = runs.outcomes_read(&ids).await?;
    let pull_requests = runs.shown_pull_requests(&ids).await?;
    let subjects = present::load_subjects(
        &state.db,
        project_id,
        &tasks.iter().collect::<Vec<_>>(),
        props,
    )
    .await;
    let user_ids: Vec<Uuid> = tasks.iter().filter_map(|task| task.user_id).collect();
    let people = runs.people(&user_ids).await?;
    let review_ids: Vec<Uuid> = tasks
        .iter()
        .filter(|task| CodeFixTaskType::is_production_review(task.code_fix_task_type.as_deref()))
        .map(|task| task.id)
        .collect();
    let mut reviews: Vec<Turn> = runs
        .outcomes_of(&review_ids)
        .await?
        .into_iter()
        .map(|(id, outcome)| Turn {
            id,
            task_outcome: Some(outcome),
            ..Turn::default()
        })
        .collect();
    let had_report: HashSet<Uuid> = reviews
        .iter()
        .filter(|review| has_report(review.task_outcome.as_ref()))
        .map(|review| review.id)
        .collect();
    present::keep_reviews_for_reader(&state.db, project_id, &mut reviews, props).await;
    let reviews: HashMap<Uuid, Option<Value>> = reviews
        .into_iter()
        .map(|review| (review.id, review.task_outcome))
        .collect();

    Ok(tasks
        .iter()
        .map(|task| {
            let read = replies.get(&task.id);
            let latest = read.and_then(|read| read.newest.as_ref()).unwrap_or(task);
            let review = reviews.get(&task.id).and_then(Option::as_ref);
            let is_withheld = had_report.contains(&task.id) && !has_report(review);
            let review_reply = review
                .and_then(|outcome| outcome.get("summary"))
                .and_then(Value::as_str)
                .filter(|reply| !reply.is_empty())
                .map(str::to_string);
            let last_reply = if is_withheld {
                None
            } else {
                review_reply.or_else(|| {
                    outcomes
                        .get(&task.id)
                        .and_then(|outcome| outcome.last_reply.clone())
                })
            };
            let name = task.user_id.and_then(|user| people.get(&user));
            summary_json(SummaryFacts {
                task,
                latest,
                turn_count: 1 + read.map(|read| read.count).unwrap_or(0),
                last_activity_at: last_activity(
                    task,
                    [
                        task.created_at,
                        task.completed_at,
                        read.and_then(|read| read.last_activity_at),
                    ]
                    .into_iter(),
                ),
                pull_request: pull_requests.get(&task.id),
                changes: outcomes.get(&task.id).and_then(|outcome| outcome.changes),
                last_reply,
                origin: describe_origin(
                    task,
                    &subjects,
                    task.task_context.as_ref(),
                    name.map(String::as_str),
                ),
                requested_by: task
                    .user_id
                    .and_then(|user| people.get(&user).map(|name| person_json(user, name))),
            })
        })
        .collect())
}

/// Whether an outcome holds a production review's report.
fn has_report(outcome: Option<&Value>) -> bool {
    outcome
        .and_then(|outcome| outcome.get("productionReview"))
        .is_some_and(|report| !report.is_null())
}

/// `POST /code-task/list` (`listTasks`).
pub(crate) async fn list(
    State(state): State<Arc<CodeTaskApiState>>,
    headers: HeaderMap,
    raw: Bytes,
) -> Response {
    let (props, project_id, body) = match member(&state, headers, HashMap::new(), &raw).await {
        Ok(member) => member,
        Err(refusal) => return refusal,
    };
    let result = list_tasks(&state, &props, project_id, &body).await;
    answer(result, &props)
}

async fn list_tasks(
    state: &CodeTaskApiState,
    props: &InteractionProps,
    project_id: Uuid,
    body: &Map<String, Value>,
) -> Result<Value, DbError> {
    let without_repository = body.get("withoutRepository") == Some(&Value::Bool(true));
    let all_repositories = body.get("allRepositories") == Some(&Value::Bool(true));
    let limit = read_number(body.get("limit"), DEFAULT_PAGE_SIZE, 1, MAX_PAGE_SIZE);
    let skip = read_number(body.get("skip"), 0, 0, 100_000);
    let access = state.access(props, project_id);
    let (repository_ids, include_without_repository) = if all_repositories {
        let ids = access.readable_repository_ids().await?;
        if may_read_tasks_without_repository(props) {
            (ids, true)
        } else if !ids.is_empty() {
            (ids, false)
        } else {
            return Ok(json!({ "tasks": [], "totalCount": 0, "skip": skip, "limit": limit }));
        }
    } else if without_repository {
        if !may_read_tasks_without_repository(props) {
            return Err(DbError::NotFound(CODE_TASK_NOT_FOUND_MESSAGE.to_string()));
        }
        (Vec::new(), true)
    } else {
        let repository_id = read_id(body.get("repositoryId"), "repository")?;
        access.get_readable_repository(repository_id).await?;
        (vec![repository_id], false)
    };
    let filter = body
        .get("filter")
        .and_then(Value::as_str)
        .and_then(|filter| LIST_FILTERS.iter().copied().find(|known| *known == filter))
        .unwrap_or("all");
    let search = body
        .get("search")
        .and_then(Value::as_str)
        .map(|search| trimmed_to(search, MAX_CODE_TASK_SEARCH_LENGTH))
        .unwrap_or_default();
    let scope = ListScope {
        reader: props,
        repository_ids,
        include_without_repository,
        is_production_reviews: body.get("kind").and_then(Value::as_str)
            == Some("productionReviews"),
        search,
    };
    let is_filtered = filter != "all" || !scope.search.is_empty();
    let runs = state.runs(project_id);
    let counts = if body.get("withCounts") == Some(&Value::Bool(true)) || is_filtered {
        Some(runs.list_counts(&scope).await?)
    } else {
        None
    };
    let (tasks, total_count) = if is_filtered {
        let ids = runs.list_page(&scope, filter, limit, skip).await?;
        let tasks = runs.tasks_in_order(&ids, None, false).await?;
        let total = counts
            .as_ref()
            .and_then(|counts| counts.get(filter).copied())
            .unwrap_or_else(|| i64::try_from(tasks.len()).unwrap_or(0));
        (tasks, total)
    } else {
        runs.list_unfiltered(&scope, limit, skip).await?
    };
    let mut summaries = summarize(state, props, project_id, &tasks).await?;
    if all_repositories {
        name_row_repositories(state, props, project_id, &mut summaries).await?;
    }
    let mut answer = json!({
        "tasks": summaries.into_iter().map(Value::Object).collect::<Vec<_>>(),
        "totalCount": total_count,
        "skip": skip,
        "limit": limit,
    });
    if let (Some(counts), Some(object)) = (counts, answer.as_object_mut()) {
        let counts: Map<String, Value> = LIST_FILTERS
            .iter()
            .map(|filter| {
                (
                    (*filter).to_string(),
                    json!(counts.get(filter).copied().unwrap_or(0)),
                )
            })
            .collect();
        object.insert("counts".to_string(), Value::Object(counts));
    }
    Ok(answer)
}

/// `nameRowRepositories`: each row's repository by name and host, on a list across
/// repositories.
async fn name_row_repositories(
    state: &CodeTaskApiState,
    props: &InteractionProps,
    project_id: Uuid,
    summaries: &mut [Map<String, Value>],
) -> Result<(), DbError> {
    let ids: Vec<Uuid> = summaries
        .iter()
        .filter_map(|summary| summary.get("codeRepositoryId").and_then(Value::as_str))
        .filter_map(|id| Uuid::parse_str(id).ok())
        .collect();
    if ids.is_empty() {
        return Ok(());
    }
    let repositories = state
        .access(props, project_id)
        .readable_repositories_by_ids(&ids)
        .await?;
    let repository_ids: Vec<Uuid> = repositories
        .iter()
        .map(|repository| repository.id)
        .collect();
    let connections = connection_summaries(&state.db, project_id, &repository_ids).await?;
    let rows: HashMap<Uuid, Value> = repositories
        .iter()
        .map(|repository| {
            let mut row = Map::new();
            row.insert(
                "name".to_string(),
                json!(repository.name.clone().unwrap_or_default()),
            );
            row.insert(
                "provider".to_string(),
                json!(repository.provider().as_str()),
            );
            if let Some(product) = connections
                .get(&repository.id)
                .and_then(|summary| summary.host_product.as_deref())
                .filter(|product| !product.is_empty())
            {
                row.insert("hostProduct".to_string(), json!(product));
            }
            (repository.id, Value::Object(row))
        })
        .collect();
    for summary in summaries.iter_mut() {
        let row = summary
            .get("codeRepositoryId")
            .and_then(Value::as_str)
            .and_then(|id| Uuid::parse_str(id).ok())
            .and_then(|id| rows.get(&id).cloned());
        if let Some(row) = row {
            summary.insert("repository".to_string(), row);
        }
    }
    Ok(())
}

/// `POST /code-task/summaries` (`summarizeTasks`).
pub(crate) async fn summaries(
    State(state): State<Arc<CodeTaskApiState>>,
    headers: HeaderMap,
    raw: Bytes,
) -> Response {
    let (props, project_id, body) = match member(&state, headers, HashMap::new(), &raw).await {
        Ok(member) => member,
        Err(refusal) => return refusal,
    };
    let result = async {
        let ids = read_ids(body.get("taskIds"))?;
        if ids.is_empty() {
            return Ok(json!({ "tasks": [] }));
        }
        let rows = state
            .runs(project_id)
            .tasks_in_order(&ids, Some(&props), true)
            .await?;
        let repository_ids: Vec<Uuid> = rows
            .iter()
            .filter_map(|task| task.code_repository_id)
            .collect();
        let readable: HashSet<Uuid> = state
            .access(&props, project_id)
            .readable_repositories_by_ids(&repository_ids)
            .await?
            .into_iter()
            .map(|repository| repository.id)
            .collect();
        let may_read_without = may_read_tasks_without_repository(&props);
        let tasks: Vec<Turn> = rows
            .into_iter()
            .filter(|task| match task.code_repository_id {
                Some(id) => readable.contains(&id),
                None => may_read_without,
            })
            .collect();
        let summaries = summarize(&state, &props, project_id, &tasks).await?;
        Ok(json!({ "tasks": summaries.into_iter().map(Value::Object).collect::<Vec<_>>() }))
    }
    .await;
    answer(result, &props)
}

/// `readBranchSearch`.
fn read_branch_search(raw: Option<&Value>) -> Result<String, DbError> {
    let search = match raw {
        None | Some(Value::Null) => return Ok(String::new()),
        Some(Value::String(text)) => js_trim(text).to_string(),
        Some(_) => {
            return Err(DbError::BadData(
                "A branch search must be text.".to_string(),
            ))
        }
    };
    if search.is_empty() {
        return Ok(search);
    }
    if utf16_len(&search) > MAX_BRANCH_NAME_LENGTH
        || !present::is_valid_branch_name(&format!("{search}x"))
    {
        return Err(DbError::BadData(
            "A branch search can only hold what a branch's name can.".to_string(),
        ));
    }
    Ok(search)
}

/// The reader of `repository`, when OneUptime reads it from its Git server
/// (`getReachableReader`): none when only a project's own Runner reaches the server; refused,
/// saying why, when the repository is not connected; and the Git server's trouble, said in
/// `CODE_TASK_BRANCHES_UNREADABLE_MESSAGE`.
async fn reachable_reader<'a>(
    state: &'a CodeTaskApiState,
    project_id: Uuid,
    repository: &Repository,
) -> Result<Option<HostReader<'a>>, DbError> {
    let summaries = connection_summaries(&state.db, project_id, &[repository.id]).await?;
    match summaries.get(&repository.id) {
        Some(summary) if summary.state == ConnectionState::Connected => {
            if !summary.is_reachable_from_server {
                return Ok(None);
            }
            let reader = state.readers.reader(project_id, repository).await;
            reader.map(Some).map_err(|error| unreadable(&error))
        }
        summary => Err(DbError::BadData(not_reachable_message(summary))),
    }
}

/// The refusal of a read its Git server did not answer.
fn unreadable(error: &NotRead) -> DbError {
    tracing::error!("Could not read a repository's branches: {error}");
    DbError::BadData(CODE_TASK_BRANCHES_UNREADABLE_MESSAGE.to_string())
}

/// `assertBranchExists`: the branch `name` is on the repository's Git server now. A repository
/// whose server OneUptime does not reach is not asked: its Runner checks the branch out, and
/// stops when it is not there.
pub(crate) async fn assert_branch_exists(
    state: &CodeTaskApiState,
    project_id: Uuid,
    repository: &Repository,
    name: &str,
) -> Result<(), DbError> {
    let Some(mut reader) = reachable_reader(state, project_id, repository).await? else {
        return Ok(());
    };
    if reader
        .has_branch(name)
        .await
        .map_err(|error| unreadable(&error))?
    {
        return Ok(());
    }
    Err(DbError::BadData(
        CODE_TASK_BRANCH_NOT_FOUND_MESSAGE.to_string(),
    ))
}

/// `POST /code-task/branches/:repositoryId` (`listBranches`): a repository's branches, for the
/// person picking the one a task starts from - its main branch first, then those its Git server
/// lists, or those whose names start with `search`. Only for those who may ask AI in it.
pub(crate) async fn branches(
    State(state): State<Arc<CodeTaskApiState>>,
    Path(repository_id): Path<String>,
    headers: HeaderMap,
    raw: Bytes,
) -> Response {
    let params = param("repositoryId", &repository_id);
    let (props, project_id, body) = match member(&state, headers, params, &raw).await {
        Ok(member) => member,
        Err(refusal) => return refusal,
    };
    let result: Result<Value, DbError> = async {
        let repository_id = read_id(Some(&json!(repository_id)), "repository")?;
        let access = state.access(&props, project_id);
        let repository = access.get_readable_repository(repository_id).await?;
        if !access.can_ask(repository_id).await? {
            return Err(DbError::NotAuthorized(
                CODE_TASK_ASK_REFUSED_MESSAGE.to_string(),
            ));
        }
        let search = read_branch_search(body.get("search"))?;
        let Some(mut reader) = reachable_reader(&state, project_id, &repository).await? else {
            return Err(DbError::BadData(
                CODE_TASK_BRANCHES_NOT_READ_MESSAGE.to_string(),
            ));
        };
        let listed = reader
            .branch_names(&search, MAX_LISTED_BRANCHES)
            .await
            .map_err(|error| unreadable(&error))?;
        // The main branch first - where a task starts unless the person picks another - when
        // it is one of the branches asked for.
        let main = repository.main_branch_name.unwrap_or_default();
        let branches: Vec<&str> = Some(main.as_str())
            .filter(|main| !main.is_empty() && main.starts_with(&search))
            .into_iter()
            .chain(
                listed
                    .names
                    .iter()
                    .map(String::as_str)
                    .filter(|name| *name != main && present::is_valid_branch_name(name)),
            )
            .collect();
        Ok(json!({
            "branches": branches,
            "defaultBranch": main,
            "isComplete": listed.is_complete,
        }))
    }
    .await;
    answer(result, &props)
}

/// The frames a page asks for (`getSourceLinks`): each with its file, and its line when it
/// names one.
fn read_frames(raw: &[Value]) -> Vec<Frame> {
    raw.iter()
        .take(MAX_FRAMES_LOCATED)
        .filter_map(|frame| {
            let file_name = frame
                .get("fileName")
                .and_then(Value::as_str)
                .filter(|name| !name.is_empty() && utf16_len(name) <= 1000)?;
            let line = match frame.get("lineNumber") {
                Some(Value::Number(line)) => line.as_f64(),
                Some(Value::String(line)) => line.trim().parse().ok(),
                _ => None,
            };
            Some(Frame {
                file_name: file_name.to_string(),
                line_number: line
                    .filter(|line| line.is_finite() && *line > 0.0)
                    .map_or(0, |line| line.floor() as i64),
            })
        })
        .collect()
}

/// `POST /code-task/source-links` (`getSourceLinks`): where each frame's file lives in the
/// repositories the person may read, with a link to its line on its Git server.
pub(crate) async fn source_links(
    State(state): State<Arc<CodeTaskApiState>>,
    headers: HeaderMap,
    raw: Bytes,
) -> Response {
    let (props, project_id, body) = match member(&state, headers, HashMap::new(), &raw).await {
        Ok(member) => member,
        Err(refusal) => return refusal,
    };
    let result = async {
        let Some(frames) = body.get("frames").and_then(Value::as_array) else {
            return Err(DbError::BadData(
                "Send the frames to find as a list, each with its file name and line number."
                    .to_string(),
            ));
        };
        let frames = read_frames(frames);
        // Nothing is read for frames that are all a library's, or the runtime's.
        if frames
            .iter()
            .all(|frame| normalize_path(&frame.file_name).is_none())
        {
            return Ok(json!({ "links": [] }));
        }
        let commit_sha = read_commit_sha(body.get("commitSha"));
        let says_ref = body
            .get("commitSha")
            .and_then(Value::as_str)
            .is_some_and(|sha| !sha.trim().is_empty() && utf16_len(sha.trim()) <= 64);
        let repositories = state
            .access(&props, project_id)
            .list_readable_repositories()
            .await?;
        let ids: Vec<Uuid> = repositories
            .iter()
            .map(|repository| repository.id)
            .collect();
        let summaries = connection_summaries(&state.db, project_id, &ids).await?;
        let mut read = Vec::new();
        for repository in repositories
            .into_iter()
            .filter(|repository| is_code_readable(repository, summaries.get(&repository.id)))
            .take(MAX_REPOSITORIES_PROBED)
        {
            // One whose files cannot be read is passed over: the rest still count.
            match state.readers.reader(project_id, &repository).await {
                Ok(mut reader) => {
                    read.extend(
                        read_repository(repository, &mut reader, commit_sha.as_deref()).await,
                    );
                }
                Err(error) => tracing::debug!("Could not read a repository's files: {error}"),
            }
        }
        Ok(json!({ "links": match_frames(&frames, &read, says_ref) }))
    }
    .await;
    answer(result, &props)
}

/// The turns of a conversation as Code shows them, with what they need read.
struct Shown<'a> {
    people: &'a HashMap<Uuid, String>,
    pull_requests: &'a [PullRequest],
    events: &'a HashMap<Uuid, Vec<super::reads::Event>>,
    can_see_changes: bool,
}

impl Shown<'_> {
    fn turn(&self, turn: &Turn, is_first: bool, origin: Option<&Value>) -> Value {
        turn_json(TurnFacts {
            turn,
            is_first,
            origin,
            people: self.people,
            pull_requests: self
                .pull_requests
                .iter()
                .filter(|pull_request| pull_request.ai_run_id == Some(turn.id))
                .collect(),
            events: self
                .events
                .get(&turn.id)
                .map(Vec::as_slice)
                .unwrap_or_default(),
            can_see_changes: self.can_see_changes,
        })
    }
}

/// `POST /code-task/get/:taskId` (`getTask`).
pub(crate) async fn get_task(
    State(state): State<Arc<CodeTaskApiState>>,
    Path(task_id): Path<String>,
    headers: HeaderMap,
    raw: Bytes,
) -> Response {
    let params = param("taskId", &task_id);
    let (props, project_id, body) = match member(&state, headers, params, &raw).await {
        Ok(member) => member,
        Err(refusal) => return refusal,
    };
    let result = conversation(&state, &props, project_id, &task_id, &body).await;
    answer(result, &props)
}

async fn conversation(
    state: &CodeTaskApiState,
    props: &InteractionProps,
    project_id: Uuid,
    task_id: &str,
    body: &Map<String, Value>,
) -> Result<Value, DbError> {
    let (task, repository) = readable_task(state, props, project_id, task_id).await?;
    let linked_turn_id = read_optional_id(body.get("turn"), "turn")?;
    let can_ask = match &repository {
        Some(repository) => {
            state
                .access(props, project_id)
                .can_ask(repository.id)
                .await?
        }
        None => false,
    };
    let runs = state.runs(project_id);
    let (mut turns, left_out) = runs.turns(&task, true).await?;
    let mut not_shown = if left_out > 0 {
        runs.turns_left_out(task.id, &turns[1..]).await?
    } else {
        Vec::new()
    };
    let mut linked = match linked_turn_id {
        Some(id) if !turns.iter().any(|turn| turn.id == id) => runs.find_reply(task.id, id).await?,
        _ => None,
    };
    present::keep_reviews_for_reader(&state.db, project_id, &mut turns, props).await;
    present::keep_reviews_for_reader(&state.db, project_id, &mut not_shown, props).await;
    if let Some((turn, _)) = linked.as_mut() {
        present::keep_reviews_for_reader(&state.db, project_id, std::slice::from_mut(turn), props)
            .await;
    }

    let mut sent_ids: Vec<Uuid> = turns.iter().map(|turn| turn.id).collect();
    if let Some((turn, _)) = &linked {
        sent_ids.push(turn.id);
    }
    let mut pull_request_runs = sent_ids.clone();
    pull_request_runs.extend(not_shown.iter().map(|turn| turn.id));
    let mut seen = HashSet::new();
    pull_request_runs.retain(|id| seen.insert(*id));
    let pull_requests = runs.pull_requests(&pull_request_runs).await?;
    let first = &turns[0];
    let subjects = present::load_subjects(&state.db, project_id, &[first], props).await;
    let mut user_ids: Vec<Uuid> = turns.iter().filter_map(|turn| turn.user_id).collect();
    if let Some((turn, _)) = &linked {
        user_ids.extend(turn.user_id);
    }
    let people = runs.people(&user_ids).await?;
    let events = runs.events(&sent_ids).await?;
    let requester = first.user_id.and_then(|user| people.get(&user));
    let origin = describe_origin(
        first,
        &subjects,
        first.task_context.as_ref(),
        requester.map(String::as_str),
    );

    let all_turns: Vec<&Turn> = std::iter::once(first)
        .chain(not_shown.iter())
        .chain(turns[1..].iter())
        .collect();
    let latest = all_turns.last().copied().unwrap_or(first);
    let moments = all_turns
        .iter()
        .flat_map(|turn| [turn.created_at, turn.completed_at]);
    let last_reply = all_turns.iter().rev().find_map(|turn| {
        turn.task_outcome
            .as_ref()
            .and_then(|outcome| outcome.get("summary"))
            .and_then(Value::as_str)
            .filter(|reply| !js_trim(reply).is_empty())
            .map(str::to_string)
    });
    let changes = change_stats(all_turns.iter().map(|turn| turn.task_outcome.as_ref()));
    let summary = summary_json(SummaryFacts {
        task: first,
        latest,
        turn_count: i64::try_from(turns.len()).unwrap_or(0) + left_out,
        last_activity_at: last_activity(first, moments),
        pull_request: shown_pull_request(&pull_requests),
        changes,
        last_reply,
        origin: origin.clone(),
        requested_by: first
            .user_id
            .and_then(|user| people.get(&user).map(|name| person_json(user, name))),
    });
    let shown = Shown {
        people: &people,
        pull_requests: &pull_requests,
        events: &events,
        can_see_changes: can_ask,
    };
    let turn_list: Vec<Value> = turns
        .iter()
        .enumerate()
        .map(|(index, turn)| shown.turn(turn, index == 0, (index == 0).then_some(&origin)))
        .collect();

    let blocker = match &repository {
        Some(repository) => {
            state
                .gate()
                .blocker(props, project_id, Some(repository), can_ask)
                .await
        }
        None => None,
    };
    let connections = match &repository {
        Some(repository) => connection_summaries(&state.db, project_id, &[repository.id]).await?,
        None => HashMap::new(),
    };
    // A fix OneUptime started whose latest turn failed or was stopped, for a reader who could
    // ask it again: why it is not, when it may already have written - said where Try again
    // would be.
    let latest_shown = turns.last().unwrap_or(first);
    let try_again_refusal = if can_ask
        && blocker.is_none()
        && matches!(present::turn_state(latest_shown), "Failed" | "Stopped")
    {
        fix_retry::refusal(
            &state.pool,
            first.id,
            latest_shown.id,
            latest_shown.code_fix_task_type.as_deref(),
        )
        .await?
    } else {
        None
    };
    let mut answer = Map::new();
    answer.insert("task".to_string(), Value::Object(summary));
    answer.insert("turns".to_string(), Value::Array(turn_list));
    if let Some(refusal) = try_again_refusal {
        answer.insert("tryAgainRefusal".to_string(), json!(refusal));
    }
    if left_out > 0 {
        answer.insert(
            "turnsNotShown".to_string(),
            json!({ "count": left_out, "workMilliseconds": work_milliseconds(&not_shown) }),
        );
    }
    if let Some((turn, number)) = &linked {
        answer.insert(
            "linkedTurn".to_string(),
            json!({ "number": number, "turn": shown.turn(turn, false, None) }),
        );
    }
    answer.insert(
        "repository".to_string(),
        repository
            .as_ref()
            .map(|repository| {
                Value::Object(repository_json(
                    repository,
                    connections.get(&repository.id),
                    None,
                ))
            })
            .unwrap_or(Value::Null),
    );
    answer.insert("canAsk".to_string(), json!(can_ask));
    answer.insert("canSeeChanges".to_string(), json!(can_ask));
    answer.insert(
        "canReadLogContent".to_string(),
        json!(holds_any_of(
            props,
            &project_id.to_string(),
            &LOG_CONTENT_READERS
        )),
    );
    answer.insert(
        "blocker".to_string(),
        blocker
            .map(|blocker| blocker.to_json())
            .unwrap_or(Value::Null),
    );
    Ok(Value::Object(answer))
}

/// `POST /code-task/turns/:taskId` (`getEarlierTurns`).
pub(crate) async fn turns(
    State(state): State<Arc<CodeTaskApiState>>,
    Path(task_id): Path<String>,
    headers: HeaderMap,
    raw: Bytes,
) -> Response {
    let params = param("taskId", &task_id);
    let (props, project_id, body) = match member(&state, headers, params, &raw).await {
        Ok(member) => member,
        Err(refusal) => return refusal,
    };
    let result = async {
        let (task, repository) = readable_task(&state, &props, project_id, &task_id).await?;
        let before = read_id(body.get("before"), "turn")?;
        let limit = read_number(
            body.get("limit"),
            MAX_EARLIER_TURNS_PER_READ,
            1,
            MAX_EARLIER_TURNS_PER_READ,
        );
        let can_see_changes = match &repository {
            Some(repository) => {
                state
                    .access(&props, project_id)
                    .can_ask(repository.id)
                    .await?
            }
            None => false,
        };
        let runs = state.runs(project_id);
        let (mut earlier, first_number) = runs
            .replies_before(task.id, before, limit)
            .await?
            .ok_or_else(|| DbError::NotFound(CODE_TASK_NOT_FOUND_MESSAGE.to_string()))?;
        present::keep_reviews_for_reader(&state.db, project_id, &mut earlier, &props).await;
        let ids: Vec<Uuid> = earlier.iter().map(|turn| turn.id).collect();
        let pull_requests = runs.pull_requests(&ids).await?;
        let user_ids: Vec<Uuid> = earlier.iter().filter_map(|turn| turn.user_id).collect();
        let people = runs.people(&user_ids).await?;
        let events = runs.events(&ids).await?;
        let shown = Shown {
            people: &people,
            pull_requests: &pull_requests,
            events: &events,
            can_see_changes,
        };
        Ok(json!({
            "turns": earlier.iter().map(|turn| shown.turn(turn, false, None)).collect::<Vec<_>>(),
            "firstNumber": first_number,
        }))
    }
    .await;
    answer(result, &props)
}

/// `POST /code-task/progress/:taskId` (`getTurnProgress`): a turn's steps after the ones
/// the page has.
pub(crate) async fn progress(
    State(state): State<Arc<CodeTaskApiState>>,
    Path(task_id): Path<String>,
    headers: HeaderMap,
    raw: Bytes,
) -> Response {
    let params = param("taskId", &task_id);
    let (props, project_id, body) = match member(&state, headers, params, &raw).await {
        Ok(member) => member,
        Err(refusal) => return refusal,
    };
    let result = async {
        let (task, _) = readable_task(&state, &props, project_id, &task_id).await?;
        let run_id = read_id(body.get("runId"), "turn")?;
        let after_sequence = read_number(body.get("afterSequence"), -1, -1, MAX_SAFE_INTEGER);
        let runs = state.runs(project_id);
        let not_found = || DbError::NotFound(CODE_TASK_NOT_FOUND_MESSAGE.to_string());
        let turn = runs
            .find_turn(task.id, run_id, false)
            .await?
            .ok_or_else(not_found)?;
        let events = runs
            .events_from(run_id, after_sequence.max(0), MAX_STEPS_PER_TURN + 1)
            .await?;
        let has_more = i64::try_from(events.len()).unwrap_or(0) > MAX_STEPS_PER_TURN;
        let kept = &events[..events
            .len()
            .min(usize::try_from(MAX_STEPS_PER_TURN).unwrap_or(usize::MAX))];
        let steps: Vec<Value> = present::steps_from_events(kept)
            .into_iter()
            .filter(|step| {
                step.get("sequence")
                    .and_then(Value::as_i64)
                    .is_some_and(|sequence| sequence > after_sequence)
            })
            .collect();
        let status = turn
            .status
            .clone()
            .filter(|status| !status.is_empty())
            .unwrap_or_else(|| "Queued".to_string());
        let mut progress = Map::new();
        progress.insert("runId".to_string(), json!(turn.id.to_string()));
        progress.insert("status".to_string(), json!(status));
        progress.insert("state".to_string(), json!(present::turn_state(&turn)));
        progress.insert("isQueued".to_string(), json!(status == "Queued"));
        progress.insert("steps".to_string(), Value::Array(steps));
        progress.insert("hasMore".to_string(), json!(has_more));
        if let Some(at) = turn.started_at {
            progress.insert("startedAt".to_string(), json!(to_iso_string(at)));
        }
        if let Some(retry) = present::retry_json(&turn) {
            progress.insert("retry".to_string(), retry);
        }
        Ok(Value::Object(progress))
    }
    .await;
    answer(result, &props)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_read_once_each_and_only_when_valid() -> Result<(), DbError> {
        let id = Uuid::new_v4().to_string();
        let ids = read_ids(Some(&json!([id, id.to_uppercase(), "nope", 7])))?;
        assert_eq!(ids.len(), 1);
        assert!(read_ids(Some(&json!("x"))).is_err());
        Ok(())
    }

    #[test]
    fn a_branch_search_is_held_to_what_git_takes() {
        assert_eq!(read_branch_search(None).ok(), Some(String::new()));
        assert_eq!(
            read_branch_search(Some(&json!(" feat/"))).ok(),
            Some("feat/".to_string())
        );
        assert!(read_branch_search(Some(&json!("a..b"))).is_err());
        assert!(read_branch_search(Some(&json!(3))).is_err());
    }

    #[test]
    fn repositories_match_by_name_full_name_or_description() {
        let repository = Repository {
            name: Some("Web".to_string()),
            organization_name: Some("acme".to_string()),
            repository_name: Some("web-app".to_string()),
            description: Some("The storefront".to_string()),
            ..Repository::default()
        };
        assert!(matches_search(&repository, "ACME/WEB"));
        assert!(matches_search(&repository, "store"));
        assert!(!matches_search(&repository, "billing"));
        assert!(matches_search(&repository, "  "));
    }
}
