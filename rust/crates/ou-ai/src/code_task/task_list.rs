//! A page of the code tasks a reader may read in a project, summarized as Code lists them, for
//! MCP's `list_code_tasks` (Node's `ClosedLoopTools.handleListCodeTasks`, over `CodeTaskAccess`,
//! `CodeTaskListQuery` and `CodeTaskPresenter.summarize`).
//!
//! The reader is held as the Code page holds them: to the repositories they may read, labels and
//! all; to the tasks asked in no repository only when they read the project's code-fix runs; and
//! to the runs they may read (`AIRunOutputReadFilter`).

use ou_db_pg::{DbError, InteractionProps, PgService};
use serde_json::{Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

use super::access::{may_read_tasks_without_repository, Access};
use super::reads::{ListScope, Runs, Turn, LIST_FILTERS};
use super::routes::{summarize, trimmed_to, MAX_CODE_TASK_SEARCH_LENGTH};

/// The filters a task list takes (`CodeTaskListFilter`), by the bucket each task falls in.
pub const TASK_LIST_FILTERS: [&str; 6] = LIST_FILTERS;

/// The filter of a list that is not filtered (`CodeTaskListFilter.All`).
pub const ALL_TASKS: &str = "all";

/// Which repositories' tasks a list reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskListRepositories {
    /// This repository's alone, once the reader may read it: one they may not read is "not
    /// found" (`CodeTaskAccess.getReadableRepository`).
    One(Uuid),
    /// Every repository the reader may read, and the tasks asked in none when they read those
    /// (`readReadableRepositoryIds`, `mayReadTasksWithoutRepository`).
    Readable,
}

/// What a reader asks of a project's code tasks.
#[derive(Debug, Clone)]
pub struct TaskListRequest {
    pub repositories: TaskListRepositories,
    /// One of [`TASK_LIST_FILTERS`].
    pub filter: &'static str,
    /// A title or a task number, as [`read_task_search`] reads it.
    pub search: String,
    /// The pull requests' production reviews, rather than the tasks.
    pub is_production_reviews: bool,
    pub limit: i64,
    pub skip: i64,
}

/// A page of tasks, or why there is none.
#[derive(Debug, Clone, PartialEq)]
pub enum TaskList {
    /// The reader may read no repository, nor the tasks asked in none: nothing was read.
    NothingReadable,
    /// The page's tasks, summarized as Code lists them (`CodeTaskSummaryJSON`), and how many
    /// the request matches in all.
    Page {
        tasks: Vec<Map<String, Value>>,
        total_count: i64,
    },
}

/// `CodeTaskListQuery.readSearch`: a search is text, trimmed, of at most
/// `MAX_CODE_TASK_SEARCH_LENGTH` characters; anything else searches nothing.
pub fn read_task_search(raw: Option<&Value>) -> String {
    raw.and_then(Value::as_str)
        .map(|search| trimmed_to(search, MAX_CODE_TASK_SEARCH_LENGTH))
        .unwrap_or_default()
}

/// The page of `project_id`'s code tasks `request` asks for, as `props` may read them: read
/// with their permissions (`db`), and by the statements Node writes by hand (`pool`).
pub async fn read_task_list(
    db: &PgService,
    pool: &PgPool,
    props: &InteractionProps,
    project_id: Uuid,
    request: TaskListRequest,
) -> Result<TaskList, DbError> {
    let access = Access {
        db,
        props,
        project_id,
    };
    let (repository_ids, include_without_repository) = match request.repositories {
        TaskListRepositories::One(repository_id) => {
            access.get_readable_repository(repository_id).await?;
            (vec![repository_id], false)
        }
        TaskListRepositories::Readable => {
            let ids = access.readable_repository_ids().await?;
            if may_read_tasks_without_repository(props) {
                (ids, true)
            } else if !ids.is_empty() {
                (ids, false)
            } else {
                return Ok(TaskList::NothingReadable);
            }
        }
    };
    let scope = ListScope {
        reader: props,
        repository_ids,
        include_without_repository,
        is_production_reviews: request.is_production_reviews,
        search: request.search,
    };
    let runs = Runs { pool, project_id };
    let is_filtered = request.filter != ALL_TASKS || !scope.search.is_empty();
    let (tasks, total_count): (Vec<Turn>, i64) = if is_filtered {
        let ids = runs
            .list_page(&scope, request.filter, request.limit, request.skip)
            .await?;
        let counts = runs.list_counts(&scope).await?;
        let total_count = counts
            .get(request.filter)
            .copied()
            .unwrap_or_else(|| i64::try_from(ids.len()).unwrap_or(i64::MAX));
        // The page's runs are read again held to what the reader may read, as Node read them
        // (`AIRunOutputReadFilter.applyToRunRow` on the read by id).
        let tasks = runs.tasks_in_order(&ids, Some(props), false).await?;
        (tasks, total_count)
    } else {
        runs.list_unfiltered(&scope, request.limit, request.skip)
            .await?
    };
    let tasks = summarize(db, pool, props, project_id, &tasks).await?;
    Ok(TaskList::Page { tasks, total_count })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_search_is_text_trimmed_to_its_longest() {
        assert_eq!(read_task_search(Some(&json!("  #12 "))), "#12");
        assert_eq!(read_task_search(Some(&json!(12))), "");
        assert_eq!(read_task_search(None), "");
        let long = "x".repeat(MAX_CODE_TASK_SEARCH_LENGTH + 5);
        assert_eq!(
            read_task_search(Some(&json!(long))).len(),
            MAX_CODE_TASK_SEARCH_LENGTH
        );
    }

    #[test]
    fn the_filters_are_codes() {
        assert_eq!(
            TASK_LIST_FILTERS,
            [
                "all",
                "inProgress",
                "waitingForYou",
                "pullRequestOpen",
                "failed",
                "done"
            ]
        );
        assert_eq!(ALL_TASKS, TASK_LIST_FILTERS[0]);
    }
}

#[cfg(test)]
#[path = "task_list_tests.rs"]
mod coverage_tests;
