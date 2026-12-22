//! A pull request linked to a security case as its fix (`SecurityCasePullRequestService`), through
//! `PgService` on the test PostgreSQL as the Dashboard writes one: kept with what its host said
//! of it, refused saying why and what to do, and said on the case's timeline when it is linked
//! and taken off, the case's steps checked each time; one merged already is followed to the
//! deploy that shipped it at once (`FixProductionVerifier` on the test ClickHouse). The host is a
//! fake that answers as a repository's reader does (`LinkedPullRequestReader`); what is asked of
//! it is checked too.

use async_trait::async_trait;
use chrono::{DateTime, TimeZone, Utc};
use ou_ai::code_fix::fix_production::verifier::FixProductionVerifier;
use ou_code_host::linked_pull_requests::{
    LinkedPullRequestReadProblem, LinkedPullRequestState, LinkedPullRequestStates, LinkedRepository,
};
use ou_code_host::pull_request_state::PullRequestState;
use ou_db_ch::ClickHouseClient;
use ou_db_pg::{
    CreateResult, DbError, InteractionProps, PgHookRegistry, PgService, PgServiceConfig,
    SqlxPgExecutor, UserPermission, UserTenantAccessPermission, UserType,
};
use ou_domain_platform::security_case_pull_request_follower::ShippedLinkDeploys;
use ou_domain_platform::security_data_hooks::security_case_pull_request as links;
use ou_domain_platform::security_data_hooks::{register_model_hooks, SecurityDataHookDeps};
use ou_jobs::PgJobQueue;
use ou_schema_ir::PgTableDescriptor;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

type Answer = Result<LinkedPullRequestState, LinkedPullRequestReadProblem>;

/// The repositories' hosts: what each pull request is, by number, and what was asked.
#[derive(Debug, Default)]
struct FakeHosts {
    answers: Mutex<HashMap<i64, Answer>>,
    asked: Mutex<Vec<(Uuid, i64)>>,
}

impl FakeHosts {
    fn answer(&self, number: i64, answer: Answer) {
        if let Ok(mut answers) = self.answers.lock() {
            answers.insert(number, answer);
        }
    }

    fn asked(&self) -> Vec<(Uuid, i64)> {
        self.asked
            .lock()
            .map(|asked| asked.clone())
            .unwrap_or_default()
    }
}

#[async_trait]
impl LinkedPullRequestStates for FakeHosts {
    async fn read_state(&self, repository: &LinkedRepository, number: i64) -> Answer {
        if let Ok(mut asked) = self.asked.lock() {
            asked.push((repository.id, number));
        }
        self.answers
            .lock()
            .ok()
            .and_then(|answers| answers.get(&number).cloned())
            .unwrap_or(Err(LinkedPullRequestReadProblem::NotFound))
    }
}

fn open() -> Answer {
    Ok(LinkedPullRequestState {
        state: PullRequestState::Open,
        merge_commit_sha: None,
        merged_at: None,
    })
}

/// A project with an open case worked by Ana, its GitHub repository acme/search (connected
/// through the project's GitHub App) and its GitLab repository acme/platform/search.
struct Project {
    pool: PgPool,
    service: PgService,
    hosts: Arc<FakeHosts>,
    id: Uuid,
    case: Uuid,
    ana: Uuid,
    github: Uuid,
    gitlab: Uuid,
}

fn table(name: &str) -> TestResult<&'static PgTableDescriptor> {
    Ok(ou_db_pg::metadata::find_table(name).ok_or_else(|| format!("no table {name}"))?)
}

fn record(entries: Value) -> Map<String, Value> {
    entries.as_object().cloned().unwrap_or_default()
}

fn id_of(created: &CreateResult) -> TestResult<Uuid> {
    let id = created.record.get("_id").and_then(Value::as_str);
    Ok(Uuid::parse_str(id.ok_or("no id")?)?)
}

/// What a write was refused with.
fn refusal<T>(result: Result<T, DbError>) -> String {
    match result {
        Err(DbError::BadData(message)) => message,
        Err(other) => format!("unexpected error: {other}"),
        Ok(_) => "saved".to_string(),
    }
}

impl Project {
    async fn new(pool: PgPool) -> TestResult<Self> {
        Self::finding_deploys(pool, None).await
    }

    /// The project, its links' deploys found with `deploys` when there is a finder.
    async fn finding_deploys(
        pool: PgPool,
        deploys: Option<Arc<dyn ShippedLinkDeploys>>,
    ) -> TestResult<Self> {
        let [id, case, ana, github, gitlab] = [(); 5].map(|()| Uuid::new_v4());
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "version", "createdByActorType", "createdAt", "updatedAt", "gitHubAppInstallationId")
               VALUES ('{id}', 'Links', 'links-{s}', 1, 'System', NOW(), NOW(), '77');
               INSERT INTO "User" ("_id", "version", "email", "name", "slug", "createdAt", "updatedAt")
               VALUES ('{ana}', 1, 'ana-{s}@example.com', 'Ana', 'ana-{s}', NOW(), NOW());
               INSERT INTO "SecurityCaseStatus" ("_id", "projectId", "name", "slug", "color", "order", "isNewStatus", "version", "createdByActorType", "createdAt", "updatedAt")
               VALUES (gen_random_uuid(), '{id}', 'New', 'new-{s}', '#ef4444', 1, true, 1, 'System', NOW(), NOW());
               INSERT INTO "SecurityCasePriority" ("_id", "projectId", "name", "slug", "color", "order", "isMediumPriority", "version", "createdByActorType", "createdAt", "updatedAt")
               VALUES (gen_random_uuid(), '{id}', 'Medium', 'medium-{s}', '#eab308', 3, true, 1, 'System', NOW(), NOW());
               INSERT INTO "SecurityCase" ("_id", "projectId", "title", "source", "securityCaseStatusId", "securityCasePriorityId", "version", "createdByActorType", "createdAt", "updatedAt")
               SELECT '{case}', '{id}', 'SQL injection on search', 'Manual', status."_id", priority."_id", 1, 'System', NOW(), NOW()
               FROM "SecurityCaseStatus" status, "SecurityCasePriority" priority
               WHERE status."projectId" = '{id}' AND priority."projectId" = '{id}';
               INSERT INTO "CodeRepository" ("_id", "version", "projectId", "name", "slug", "repositoryHostedAt", "organizationName", "repositoryName", "gitHubAppInstallationId")
               VALUES ('{github}', 1, '{id}', 'search', 'search-{s}', 'GitHub', 'acme', 'search', '77');
               INSERT INTO "CodeRepository" ("_id", "version", "projectId", "name", "slug", "repositoryHostedAt", "organizationName", "repositoryName", "repositoryUrl")
               VALUES ('{gitlab}', 1, '{id}', 'platform search', 'platform-search-{s}', 'GitLab', 'acme/platform', 'search', 'https://gitlab.com/acme/platform/search.git');"#,
            s = id.simple()
        )))
        .execute(&pool)
        .await?;
        PgJobQueue::new(pool.clone()).ensure_schema().await?;
        let hosts = Arc::new(FakeHosts::default());
        let mut hooks = PgHookRegistry::new();
        let mut deps = SecurityDataHookDeps::new(Some(pool.clone()), None)
            .with_linked_pull_requests(Arc::clone(&hosts) as Arc<dyn LinkedPullRequestStates>);
        if let Some(deploys) = deploys {
            deps = deps.with_linked_fix_deploys(deploys);
        }
        register_model_hooks(&mut hooks, &deps)?;
        let service = PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig {
                hooks,
                ..PgServiceConfig::default()
            },
        );
        Ok(Self {
            pool,
            service,
            hosts,
            id,
            case,
            ana,
            github,
            gitlab,
        })
    }

    /// OneUptime, writing for Ana.
    fn as_ana(&self) -> InteractionProps {
        InteractionProps {
            user_id: Some(self.ana.to_string()),
            ..InteractionProps::root()
        }
    }

    /// Ana herself, signed in, holding `permissions` in the project.
    fn ana_holding(&self, permissions: &[&str]) -> InteractionProps {
        let mut props = InteractionProps {
            user_type: UserType::User,
            user_id: Some(self.ana.to_string()),
            tenant_id: Some(self.id.to_string()),
            ..Default::default()
        };
        props.user_tenant_access_permission.insert(
            self.id.to_string(),
            UserTenantAccessPermission {
                permissions: permissions
                    .iter()
                    .map(|permission| UserPermission::allow(*permission))
                    .collect(),
                is_sso_sign_in_awaited: false,
            },
        );
        props
    }

    async fn link_as(
        &self,
        address: Value,
        props: &InteractionProps,
    ) -> Result<CreateResult, DbError> {
        let data = record(json!({
            "projectId": self.id,
            "securityCaseId": self.case,
            "pullRequestUrl": address,
        }));
        let table = table("SecurityCasePullRequest")
            .map_err(|error| DbError::Database(error.to_string()))?;
        self.service.create(table, data, props, Vec::new()).await
    }

    async fn link(&self, address: &str) -> Result<CreateResult, DbError> {
        self.link_as(json!(address), &self.as_ana()).await
    }

    /// The link `id` as its row holds it.
    async fn row(&self, id: Uuid) -> TestResult<Value> {
        Ok(sqlx::query_scalar(
            r#"SELECT json_build_object(
                   'pullRequestUrl', "pullRequestUrl", 'codeRepositoryId', "codeRepositoryId",
                   'pullRequestNumber', "pullRequestNumber", 'repoOrganizationName', "repoOrganizationName",
                   'repoName', "repoName", 'pullRequestState', "pullRequestState",
                   'mergeCommitSha', "mergeCommitSha", 'mergedAt', "mergedAt",
                   'isFollowed', "followedAt" IS NOT NULL, 'createdByUserId', "createdByUserId")
               FROM "SecurityCasePullRequest" WHERE "_id" = $1"#,
        )
        .bind(id)
        .fetch_one(&self.pool)
        .await?)
    }

    async fn links(&self) -> TestResult<i64> {
        Ok(sqlx::query_scalar(
            r#"SELECT COUNT(*) FROM "SecurityCasePullRequest" WHERE "securityCaseId" = $1"#,
        )
        .bind(self.case)
        .fetch_one(&self.pool)
        .await?)
    }

    /// The case's response lines, with who each is credited to.
    async fn lines(&self) -> TestResult<Vec<(String, Option<Uuid>, Option<String>)>> {
        Ok(sqlx::query_as(
            r#"SELECT "feedInfoInMarkdown", "userId", "displayColor" FROM "SecurityCaseFeed"
               WHERE "securityCaseId" = $1 AND "securityCaseFeedEventType" = 'ResponseAction'
               ORDER BY "createdAt", "_id""#,
        )
        .bind(self.case)
        .fetch_all(&self.pool)
        .await?)
    }

    /// The checks of the case's steps queued.
    async fn step_checks(&self) -> TestResult<Vec<Value>> {
        Ok(sqlx::query_scalar(
            r#"SELECT "payload"->'data' FROM "ou_jobs"
               WHERE "payload"->>'jobName' = 'SecurityCases:CheckResponseStepsNow'
                 AND "payload"->'data'->>'projectId' = $1 ORDER BY "id""#,
        )
        .bind(self.id.to_string())
        .fetch_all(&self.pool)
        .await?)
    }

    async fn forget_step_checks(&self) -> TestResult {
        sqlx::query(r#"DELETE FROM "ou_jobs" WHERE "payload"->'data'->>'projectId' = $1"#)
            .bind(self.id.to_string())
            .execute(&self.pool)
            .await?;
        Ok(())
    }
}

#[tokio::test]
async fn a_link_is_kept_with_what_its_host_said_and_is_on_the_case_s_timeline() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = Project::new(pool).await?;
    project.hosts.answer(482, open());
    let merged_at: DateTime<Utc> = Utc
        .with_ymd_and_hms(2026, 12, 1, 9, 30, 0)
        .single()
        .ok_or("no date")?;
    project.hosts.answer(
        17,
        Ok(LinkedPullRequestState {
            state: PullRequestState::Merged,
            merge_commit_sha: Some("1a2b3c4d5e6f7a8b9c0d1e2f3a4b5c6d7e8f9a0b".to_string()),
            merged_at: Some(merged_at),
        }),
    );

    // Pasted without its scheme, on its Files tab: kept as its page's own address.
    let github = id_of(
        &project
            .link("github.com/Acme/Search/pull/482/files")
            .await?,
    )?;
    assert_eq!(
        project.row(github).await?,
        json!({
            "pullRequestUrl": "https://github.com/Acme/Search/pull/482",
            "codeRepositoryId": project.github.to_string(),
            "pullRequestNumber": 482,
            "repoOrganizationName": "acme",
            "repoName": "search",
            "pullRequestState": "open",
            "mergeCommitSha": null,
            "mergedAt": null,
            "isFollowed": true,
            "createdByUserId": project.ana.to_string(),
        })
    );
    // A merged one, with the commit it merged as and when.
    let gitlab = id_of(
        &project
            .link_as(
                json!({"_type": "URL", "value": "https://gitlab.com/acme/platform/search/-/merge_requests/17"}),
                &project.as_ana(),
            )
            .await?,
    )?;
    let row = project.row(gitlab).await?;
    assert_eq!(row["codeRepositoryId"], json!(project.gitlab.to_string()));
    assert_eq!(row["repoOrganizationName"], json!("acme/platform"));
    assert_eq!(row["pullRequestState"], json!("merged"));
    assert_eq!(
        row["mergeCommitSha"],
        json!("1a2b3c4d5e6f7a8b9c0d1e2f3a4b5c6d7e8f9a0b")
    );
    let stored_merge = row["mergedAt"]
        .as_str()
        .and_then(|at| DateTime::parse_from_rfc3339(at).ok())
        .map(|at| at.with_timezone(&Utc));
    assert_eq!(stored_merge, Some(merged_at));
    // Each was read from its own repository.
    assert_eq!(
        project.hosts.asked(),
        vec![(project.github, 482), (project.gitlab, 17)]
    );

    let indigo = Some("#6366f1".to_string());
    assert_eq!(
        project.lines().await?,
        vec![
            (
                "🔗 Linked the pull request [Acme/Search#482](https://github.com/Acme/Search/pull/482) as this case's fix. OneUptime follows it to its deploy, then checks the attack is turned away.".to_string(),
                Some(project.ana),
                indigo.clone(),
            ),
            (
                "🔗 Linked the pull request [acme/platform/search#17](https://gitlab.com/acme/platform/search/-/merge_requests/17) as this case's fix. OneUptime follows it to its deploy, then checks the attack is turned away.".to_string(),
                Some(project.ana),
                indigo,
            ),
        ]
    );
    let check =
        json!({ "projectId": project.id.to_string(), "securityCaseId": project.case.to_string() });
    // The case's steps checked at once: one check, however many changes ask for it together.
    assert_eq!(project.step_checks().await?, vec![check.clone()]);

    // Taken off: said by name, and the case's steps checked again.
    project.forget_step_checks().await?;
    project
        .service
        .delete_one_by_id(
            table("SecurityCasePullRequest")?,
            github,
            false,
            &project.as_ana(),
        )
        .await?;
    let lines = project.lines().await?;
    assert_eq!(
        lines.last(),
        Some(&(
            "🔗 Took the pull request **acme/search#482** off this case.".to_string(),
            Some(project.ana),
            Some("#6b7280".to_string()),
        ))
    );
    assert_eq!(project.step_checks().await?, vec![check]);
    assert_eq!(project.links().await?, 1);
    Ok(())
}

#[tokio::test]
async fn a_link_is_refused_saying_why_and_what_to_do() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = Project::new(pool).await?;
    let hosts = &project.hosts;
    hosts.answer(2, Err(LinkedPullRequestReadProblem::NotFollowed));
    hosts.answer(3, Err(LinkedPullRequestReadProblem::NotFound));
    hosts.answer(
        4,
        Err(LinkedPullRequestReadProblem::ReadFailed(
            "GitHub did not answer".to_string(),
        )),
    );
    hosts.answer(
        5,
        Ok(LinkedPullRequestState {
            state: PullRequestState::Closed,
            merge_commit_sha: None,
            merged_at: None,
        }),
    );
    for number in 6..=15 {
        hosts.answer(number, open());
    }

    // A case that is not there, or not the project's: the create refuses the reference as it
    // refuses one to any record of another project (Node's `ProjectScopedReferenceRefusal`),
    // before the link's own checks.
    let missing_case = Uuid::new_v4();
    let mut elsewhere = record(json!({
        "projectId": project.id,
        "securityCaseId": missing_case,
        "pullRequestUrl": "https://github.com/acme/search/pull/6",
    }));
    assert_eq!(
        refusal(
            project
                .service
                .create(
                    table("SecurityCasePullRequest")?,
                    elsewhere.clone(),
                    &project.as_ana(),
                    Vec::new()
                )
                .await
        ),
        format!(
            "This security case pull request references records that are not in this project: Security Case \"{missing_case}\". Please pick values from this project and try again."
        )
    );
    // Without a case named at all, the link's own check refuses it.
    elsewhere.remove("securityCaseId");
    assert_eq!(
        refusal(
            project
                .service
                .create(
                    table("SecurityCasePullRequest")?,
                    elsewhere,
                    &project.as_ana(),
                    Vec::new()
                )
                .await
        ),
        links::CASE_NOT_FOUND
    );
    for (address, says) in [
        (
            "https://github.com/acme/search/issues/4",
            links::NOT_AN_ADDRESS.to_string(),
        ),
        ("not a link", links::NOT_AN_ADDRESS.to_string()),
        (
            "https://github.com/acme/other/pull/1",
            "acme/other is not connected to this project. Connect it under Code, so OneUptime can follow its pull requests.".to_string(),
        ),
        (
            "https://github.com/acme/search/pull/2",
            "OneUptime cannot read the pull requests of acme/search: it has no pull requests of its own there, or its connection is not working. Check it under Code.".to_string(),
        ),
        (
            "https://github.com/acme/search/pull/3",
            "acme/search#3 does not exist, or the repository's connection cannot see it."
                .to_string(),
        ),
        (
            "https://github.com/acme/search/pull/4",
            "OneUptime could not read acme/search#4 just now. Try again in a minute.".to_string(),
        ),
        (
            "https://github.com/acme/search/pull/5",
            "acme/search#5 was closed without merging, so it is no fix to follow.".to_string(),
        ),
    ] {
        assert_eq!(refusal(project.link(address).await), says, "{address}");
    }
    assert_eq!(project.links().await?, 0);

    // Linked once.
    project
        .link("https://github.com/acme/search/pull/6")
        .await?;
    assert_eq!(
        refusal(
            project
                .link("https://github.com/acme/search/pull/6#discussion")
                .await
        ),
        "acme/search#6 is linked to this case already."
    );
    // At most ten on a case.
    for number in 7..=15 {
        project
            .link(&format!("https://github.com/acme/search/pull/{number}"))
            .await?;
    }
    hosts.answer(16, open());
    assert_eq!(
        refusal(project.link("https://github.com/acme/search/pull/16").await),
        links::TOO_MANY
    );
    assert_eq!(project.links().await?, 10);
    // Nothing refused is on the case's timeline.
    assert_eq!(project.lines().await?.len(), 10);
    Ok(())
}

#[tokio::test]
async fn a_person_links_only_pull_requests_of_repositories_they_may_read() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = Project::new(pool).await?;
    project.hosts.answer(21, open());

    // A Security Member works the case's response, but cannot read the project's code.
    let member = project.ana_holding(&["SecurityMember"]);
    assert_eq!(
        refusal(
            project
                .link_as(json!("https://github.com/acme/search/pull/21"), &member)
                .await
        ),
        "You cannot read acme/search in OneUptime, so you cannot link its pull requests. Ask someone who can."
    );
    assert!(project.hosts.asked().is_empty());

    // One who reads it too links it, and OneUptime writes the rest.
    let reader = project.ana_holding(&["SecurityMember", "ReadCodeRepository"]);
    let link = id_of(
        &project
            .link_as(json!("https://github.com/acme/search/pull/21"), &reader)
            .await?,
    )?;
    let row = project.row(link).await?;
    assert_eq!(row["codeRepositoryId"], json!(project.github.to_string()));
    assert_eq!(row["pullRequestState"], json!("open"));
    assert_eq!(row["isFollowed"], json!(true));
    Ok(())
}

/// A deploy of `project` recorded at `at`, of `commit` in `version`, as a CI pipeline records it.
async fn record_deploy(
    clickhouse: &ClickHouseClient,
    project: Uuid,
    at: DateTime<Utc>,
    (commit, version): (&str, &str),
) -> TestResult {
    let row = json!({
        "_id": Uuid::new_v4().to_string(),
        "projectId": project.to_string(),
        "primaryEntityId": null,
        "primaryEntityType": null,
        "time": at.format("%Y-%m-%d %H:%M:%S%.9f").to_string(),
        "eventType": "deployment",
        "title": "Deploy",
        "attributes": { "git.commit.sha": commit, "service.version": version },
        "retentionDate": (at + chrono::Duration::days(365)).format("%Y-%m-%d %H:%M:%S").to_string(),
        "createdAt": at.format("%Y-%m-%d %H:%M:%S").to_string(),
    });
    clickhouse
        .insert_json_each_row_bytes("ChangeEventV1Local", format!("{row}\n").as_bytes())
        .await?;
    Ok(())
}

#[tokio::test]
async fn a_link_merged_already_is_followed_to_the_deploy_that_shipped_it_at_once() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch, clickhouse) =
        ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse_tables(&["ChangeEventV1"]).await?);
    let reads = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let deploys = FixProductionVerifier::new(pool.clone(), reads, clickhouse.clone());
    let project =
        Project::finding_deploys(pool, Some(Arc::new(deploys) as Arc<dyn ShippedLinkDeploys>))
            .await?;
    // To the millisecond: a timeline line is posted at its deploy's time as a date keeps it.
    let now = DateTime::from_timestamp_millis(Utc::now().timestamp_millis()).ok_or("now")?;
    let merged_at = now - chrono::Duration::hours(2);
    let shipped = "1a2b3c4d5e6f7a8b9c0d1e2f3a4b5c6d7e8f9a0b";
    let unshipped = "ffeeddccbbaa99887766554433221100ffeeddcc";
    for (number, commit) in [(482, shipped), (17, unshipped)] {
        project.hosts.answer(
            number,
            Ok(LinkedPullRequestState {
                state: PullRequestState::Merged,
                merge_commit_sha: Some(commit.to_string()),
                merged_at: Some(merged_at),
            }),
        );
    }
    let deployed_at = merged_at + chrono::Duration::hours(1);
    record_deploy(&clickhouse, project.id, deployed_at, (shipped, "3.1.0")).await?;

    // Linked merged already, its deploy recorded: the link says when it shipped and in what,
    // and so does its case's timeline, at the deploy's time.
    let github = id_of(
        &project
            .link("https://github.com/acme/search/pull/482")
            .await?,
    )?;
    let deploy_of = |id: Uuid| {
        sqlx::query_as::<_, (Option<DateTime<Utc>>, Option<String>, Option<String>)>(
            r#"SELECT "deployedAt", "deployedVersion", "deployedCommitSha"
               FROM "SecurityCasePullRequest" WHERE "_id" = $1"#,
        )
        .bind(id)
        .fetch_one(&project.pool)
    };
    assert_eq!(
        deploy_of(github).await?,
        (
            Some(deployed_at),
            Some("3.1.0".to_string()),
            Some(shipped.to_string())
        )
    );
    let posted_at: Vec<DateTime<Utc>> = sqlx::query_scalar(
        r#"SELECT "postedAt" FROM "SecurityCaseFeed" WHERE "securityCaseId" = $1
           AND "feedInfoInMarkdown" LIKE '🚀%'"#,
    )
    .bind(project.case)
    .fetch_all(&project.pool)
    .await?;
    assert_eq!(posted_at, vec![deployed_at]);

    // One whose deploy is not recorded yet is left for the job to follow.
    let gitlab = id_of(
        &project
            .link("https://gitlab.com/acme/platform/search/-/merge_requests/17")
            .await?,
    )?;
    assert_eq!(deploy_of(gitlab).await?, (None, None, None));
    assert_eq!(
        project.lines().await?,
        vec![
            (
                "🔗 Linked the pull request [acme/search#482](https://github.com/acme/search/pull/482) as this case's fix. OneUptime follows it to its deploy, then checks the attack is turned away.".to_string(),
                Some(project.ana),
                Some("#6366f1".to_string()),
            ),
            (
                "🚀 The pull request [acme/search#482](https://github.com/acme/search/pull/482) shipped in version 3.1.0.".to_string(),
                None,
                Some("#22c55e".to_string()),
            ),
            (
                "🔗 Linked the pull request [acme/platform/search#17](https://gitlab.com/acme/platform/search/-/merge_requests/17) as this case's fix. OneUptime follows it to its deploy, then checks the attack is turned away.".to_string(),
                Some(project.ana),
                Some("#6366f1".to_string()),
            ),
        ]
    );
    Ok(())
}
