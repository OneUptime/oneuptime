use std::sync::Arc;

use ou_db_pg::{
    InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor, UserPermission,
    UserTenantAccessPermission, UserType,
};
use uuid::Uuid;

use super::*;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn user_props(project_id: Uuid, perms: &[&str]) -> InteractionProps {
    let mut props = InteractionProps {
        user_type: UserType::User,
        tenant_id: Some(project_id.to_string()),
        user_id: Some(Uuid::new_v4().to_string()),
        ..InteractionProps::default()
    };
    props.user_tenant_access_permission.insert(
        project_id.to_string(),
        UserTenantAccessPermission {
            permissions: perms.iter().map(|p| UserPermission::allow(*p)).collect(),
            is_sso_sign_in_awaited: false,
        },
    );
    props
}

#[tokio::test]
async fn read_task_list_covers_nothing_readable_single_repo_readable_and_filtered_pages(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    );

    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'TaskListProj', $2)"#,
    )
    .bind(project_id)
    .bind(format!("tl-{}", project_id.simple()))
    .execute(&pool)
    .await?;

    let repo_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CodeRepository" (
               "_id", "version", "projectId", "name", "slug", "organizationName",
               "repositoryName", "mainBranchName", "repositoryHostedAt"
           ) VALUES ($1, 1, $2, 'api', 'api', 'acme', 'api', 'main', 'GitHub')"#,
    )
    .bind(repo_id)
    .bind(project_id)
    .execute(&pool)
    .await?;

    // Seed two CodeFix AIRun rows: one in repo, one without repo
    let run_repo = Uuid::new_v4();
    let run_norepo = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AIRun" (
               "_id", "version", "projectId", "runType", "status", "codeRepositoryId",
               "title", "codeFixTaskType"
           ) VALUES
               ($1, 1, $3, 'CodeFix', 'Completed', $4, 'Fix checkout timeout', 'CodeRequest'),
               ($2, 1, $3, 'CodeFix', 'Error', NULL, 'Investigate orphan task', 'CodeRequest')"#,
    )
    .bind(run_repo)
    .bind(run_norepo)
    .bind(project_id)
    .bind(repo_id)
    .execute(&pool)
    .await?;

    // 1. User with label-restricted ReadCodeRepository matching no repos -> NothingReadable
    let mut no_repos = user_props(project_id, &[]);
    no_repos.user_tenant_access_permission.insert(
        project_id.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission {
                label_ids: vec![Uuid::new_v4().to_string()],
                ..UserPermission::allow("ReadCodeRepository")
            }],
            is_sso_sign_in_awaited: false,
        },
    );
    let empty_list = read_task_list(
        &service,
        &pool,
        &no_repos,
        project_id,
        TaskListRequest {
            repositories: TaskListRepositories::Readable,
            filter: ALL_TASKS,
            search: String::new(),
            is_production_reviews: false,
            limit: 10,
            skip: 0,
        },
    )
    .await?;
    assert_eq!(empty_list, TaskList::NothingReadable);

    // 2. Repo-only reader (cannot read tasks without repository) -> sees repo task only
    let repo_only = user_props(project_id, &["ReadCodeRepository"]);
    let repo_only_list = read_task_list(
        &service,
        &pool,
        &repo_only,
        project_id,
        TaskListRequest {
            repositories: TaskListRepositories::Readable,
            filter: ALL_TASKS,
            search: String::new(),
            is_production_reviews: false,
            limit: 10,
            skip: 0,
        },
    )
    .await?;
    match repo_only_list {
        TaskList::Page { tasks, total_count } => {
            assert_eq!(total_count, 1);
            assert_eq!(tasks.len(), 1);
        }
        TaskList::NothingReadable => return Err("expected Page for repo_only".into()),
    }

    // 3. ProjectOwner: unfiltered Readable (includes without repo) + filtered by "failed" + search + One(repo_id)
    let owner = user_props(project_id, &["ProjectOwner"]);
    let all = read_task_list(
        &service,
        &pool,
        &owner,
        project_id,
        TaskListRequest {
            repositories: TaskListRepositories::Readable,
            filter: ALL_TASKS,
            search: String::new(),
            is_production_reviews: false,
            limit: 10,
            skip: 0,
        },
    )
    .await?;
    match all {
        TaskList::Page { total_count, .. } => assert_eq!(total_count, 2),
        TaskList::NothingReadable => return Err("expected Page for owner".into()),
    }

    let filtered = read_task_list(
        &service,
        &pool,
        &owner,
        project_id,
        TaskListRequest {
            repositories: TaskListRepositories::Readable,
            filter: "failed",
            search: "orphan".to_string(),
            is_production_reviews: false,
            limit: 10,
            skip: 0,
        },
    )
    .await?;
    match filtered {
        TaskList::Page { tasks, total_count } => {
            assert_eq!(total_count, 1);
            assert_eq!(tasks.len(), 1);
        }
        TaskList::NothingReadable => return Err("expected filtered Page".into()),
    }

    let one_repo = read_task_list(
        &service,
        &pool,
        &owner,
        project_id,
        TaskListRequest {
            repositories: TaskListRepositories::One(repo_id),
            filter: ALL_TASKS,
            search: String::new(),
            is_production_reviews: false,
            limit: 10,
            skip: 0,
        },
    )
    .await?;
    match one_repo {
        TaskList::Page { tasks, total_count } => {
            assert_eq!(total_count, 1);
            assert_eq!(tasks.len(), 1);
        }
        TaskList::NothingReadable => return Err("expected One(repo) Page".into()),
    }

    Ok(())
}
