//! `DataSecurityIssuePullRequest`: a person links their own pull request to a Data Security issue
//! as its fix, as the issue's page sends it - kept with what its host said of it and the check its
//! issue's store calls for, refused saying why and what to do, and said on the issue's timeline
//! when it is linked and taken off. The host is a fake that answers as a repository's reader does
//! (`LinkedPullRequestReader`); what is asked of it is checked too.

use crate::support::{
    admin, new_id, oneuptime, person, refusal, Harness, TestResult, ADA, OTHER_PROJECT, PROJECT,
};
use async_trait::async_trait;
use chrono::{DateTime, TimeZone, Utc};
use ou_code_host::linked_pull_requests::{
    LinkedPullRequestReadProblem, LinkedPullRequestState, LinkedPullRequestStates, LinkedRepository,
};
use ou_code_host::pull_request_state::PullRequestState;
use ou_domain_platform::security_data_hooks::data_security_issue_pull_request as links;
use ou_domain_platform::security_data_hooks::pull_request_links as shared;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use uuid::Uuid;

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

/// A project whose logs leak card numbers (an open issue of its telemetry store) and whose
/// orders database had no backups (a resolved issue of its PostgreSQL store), with its GitHub
/// repository acme/checkout (connected through the project's GitHub App) and its GitLab
/// repository acme/platform/search.
struct Project {
    h: Harness,
    hosts: Arc<FakeHosts>,
    leak: String,
    backups: String,
    github: Uuid,
    gitlab: Uuid,
}

impl Project {
    async fn start() -> TestResult<Option<Self>> {
        let hosts = Arc::new(FakeHosts::default());
        let Some(h) = Harness::start_reading_pull_requests(
            Arc::clone(&hosts) as Arc<dyn LinkedPullRequestStates>
        )
        .await?
        else {
            return Ok(None);
        };
        let (logs, orders, leak, backups) = (new_id(), new_id(), new_id(), new_id());
        let (github, gitlab) = (Uuid::new_v4(), Uuid::new_v4());
        h.exec(
            r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind") VALUES
               ($1::uuid, 1, $3::uuid, 'Logs', $1, 'Logs'),
               ($2::uuid, 1, $3::uuid, 'Orders', $2, 'PostgreSQL')"#,
            &[&logs, &orders, PROJECT],
        )
        .await?;
        h.exec(
            r#"INSERT INTO "DataSecurityIssue" ("_id", "version", "projectId", "dataStoreId", "issueKey", "checkId", "title", "severity", "status") VALUES
               ($1::uuid, 1, $5::uuid, $3::uuid, $1, 'telemetry-card-numbers', 'Logs hold card numbers', 'Critical', 'Open'),
               ($2::uuid, 1, $5::uuid, $4::uuid, $2, 'no-backups', 'It has no backups', 'High', 'Resolved')"#,
            &[&leak, &backups, &logs, &orders, PROJECT],
        )
        .await?;
        h.exec(
            r#"INSERT INTO "CodeRepository" ("_id", "version", "projectId", "name", "slug", "repositoryHostedAt", "organizationName", "repositoryName", "gitHubAppInstallationId") VALUES
               ($1::uuid, 1, $2::uuid, 'checkout', 'checkout', 'GitHub', 'acme', 'checkout', '77')"#,
            &[&github.to_string(), PROJECT],
        )
        .await?;
        h.exec(
            r#"INSERT INTO "CodeRepository" ("_id", "version", "projectId", "name", "slug", "repositoryHostedAt", "organizationName", "repositoryName", "repositoryUrl") VALUES
               ($1::uuid, 1, $2::uuid, 'platform search', 'platform-search', 'GitLab', 'acme/platform', 'search', 'https://gitlab.com/acme/platform/search.git')"#,
            &[&gitlab.to_string(), PROJECT],
        )
        .await?;
        Ok(Some(Self {
            h,
            hosts,
            leak,
            backups,
            github,
            gitlab,
        }))
    }

    async fn link_as(
        &self,
        issue: &str,
        address: Value,
        props: &ou_db_pg::InteractionProps,
    ) -> Result<String, ou_db_pg::DbError> {
        self.h
            .create(
                "DataSecurityIssuePullRequest",
                json!({
                    "projectId": PROJECT,
                    "dataSecurityIssueId": issue,
                    "pullRequestUrl": address,
                }),
                props,
            )
            .await
    }

    /// The issue `issue` linked to `address` by the Project Admin.
    async fn link(&self, issue: &str, address: &str) -> Result<String, ou_db_pg::DbError> {
        self.link_as(issue, json!(address), &admin()).await
    }

    /// What OneUptime wrote of the link `id`.
    async fn row(&self, id: &str) -> TestResult<Value> {
        Ok(sqlx::query_scalar(
            r#"SELECT json_build_object(
                   'pullRequestUrl', "pullRequestUrl", 'codeRepositoryId', "codeRepositoryId",
                   'pullRequestNumber', "pullRequestNumber", 'repoOrganizationName', "repoOrganizationName",
                   'repoName', "repoName", 'pullRequestState', "pullRequestState",
                   'mergeCommitSha', "mergeCommitSha", 'mergedAt', "mergedAt",
                   'isFollowed', "followedAt" IS NOT NULL, 'productionCheck', "productionCheck",
                   'productionStatus', "productionStatus", 'createdByUserId', "createdByUserId")
               FROM "DataSecurityIssuePullRequest" WHERE "_id" = $1::uuid"#,
        )
        .bind(id)
        .fetch_one(&self.h.pool)
        .await?)
    }

    async fn links(&self, issue: &str) -> TestResult<i64> {
        Ok(sqlx::query_scalar(
            r#"SELECT COUNT(*) FROM "DataSecurityIssuePullRequest" WHERE "dataSecurityIssueId" = $1::uuid"#,
        )
        .bind(issue)
        .fetch_one(&self.h.pool)
        .await?)
    }

    /// The issue's timeline: each line's kind, words, who it is credited to and its colour.
    async fn timeline(
        &self,
        issue: &str,
    ) -> TestResult<Vec<(String, String, Option<Uuid>, String)>> {
        Ok(sqlx::query_as(
            r#"SELECT "dataSecurityIssueFeedEventType", "feedInfoInMarkdown", "userId", "displayColor"
               FROM "DataSecurityIssueFeed" WHERE "dataSecurityIssueId" = $1::uuid
               ORDER BY "createdAt", "_id""#,
        )
        .bind(issue)
        .fetch_all(&self.h.pool)
        .await?)
    }
}

const INDIGO: &str = "#6366f1";
const GRAY: &str = "#6b7280";

#[tokio::test]
async fn a_link_is_kept_with_what_its_host_said_and_the_check_its_store_calls_for() -> TestResult {
    let Some(project) = Project::start().await? else {
        return Ok(());
    };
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
    let ada = Uuid::parse_str(ADA)?;

    // The leak's fix, pasted without its scheme, on its Files tab: kept as its page's own address,
    // to be watched in production for the leak.
    let leak_fix = project
        .link(&project.leak, "github.com/Acme/Checkout/pull/482/files")
        .await?;
    assert_eq!(
        project.row(&leak_fix).await?,
        json!({
            "pullRequestUrl": "https://github.com/Acme/Checkout/pull/482",
            "codeRepositoryId": project.github.to_string(),
            "pullRequestNumber": 482,
            "repoOrganizationName": "acme",
            "repoName": "checkout",
            "pullRequestState": "open",
            "mergeCommitSha": null,
            "mergedAt": null,
            "isFollowed": true,
            "productionCheck": "TelemetryLeak",
            "productionStatus": null,
            "createdByUserId": ADA,
        })
    );

    // A database's fix, merged already, sent as Node's URL: the commit it merged as and when,
    // to be watched for the store's configuration, and immediately marked AwaitingDeploy.
    let backups_fix = project
        .link_as(
            &project.backups,
            json!({"_type": "URL", "value": "https://gitlab.com/acme/platform/search/-/merge_requests/17"}),
            &admin(),
        )
        .await?;
    let row = project.row(&backups_fix).await?;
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
    assert_eq!(row["productionCheck"], json!("StoreConfiguration"));
    assert_eq!(row["productionStatus"], json!("AwaitingDeploy"));
    // Each was read from its own repository.
    assert_eq!(
        project.hosts.asked(),
        vec![(project.github, 482), (project.gitlab, 17)]
    );

    // Each issue's timeline says who linked which, by the name OneUptime wrote of it, and what
    // OneUptime does next.
    assert_eq!(
        project.timeline(&project.leak).await?,
        vec![(
            "FixLinked".to_string(),
            "🔗 Linked the pull request [acme/checkout#482](https://github.com/Acme/Checkout/pull/482) as this issue's fix. OneUptime follows it to production: once it ships, the issue counts as fixed in code when the new version no longer writes the data.".to_string(),
            Some(ada),
            INDIGO.to_string(),
        )]
    );
    assert_eq!(
        project.timeline(&project.backups).await?,
        vec![(
            "FixLinked".to_string(),
            "🔗 Linked the pull request [acme/platform/search#17](https://gitlab.com/acme/platform/search/-/merge_requests/17) as this issue's fix. OneUptime follows it: once it merges and the change is applied, the issue counts as fixed in infrastructure code when the store passes its check.".to_string(),
            Some(ada),
            INDIGO.to_string(),
        )]
    );

    // Taken off: said by name, credited to who took it off.
    project
        .h
        .delete("DataSecurityIssuePullRequest", &leak_fix, &admin())
        .await?;
    assert_eq!(
        project.timeline(&project.leak).await?.last(),
        Some(&(
            "FixUnlinked".to_string(),
            "🔗 Took the pull request **acme/checkout#482** off this issue's fixes.".to_string(),
            Some(ada),
            GRAY.to_string(),
        ))
    );
    assert_eq!(project.links(&project.leak).await?, 0);
    assert_eq!(project.links(&project.backups).await?, 1);
    Ok(())
}

#[tokio::test]
async fn a_link_is_refused_saying_why_and_what_to_do() -> TestResult {
    let Some(project) = Project::start().await? else {
        return Ok(());
    };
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
    for number in 6..=16 {
        hosts.answer(number, open());
    }

    // No issue named, or one OneUptime does not have.
    assert_eq!(
        refusal(
            project
                .h
                .create(
                    "DataSecurityIssuePullRequest",
                    json!({
                        "projectId": PROJECT,
                        "pullRequestUrl": "https://github.com/acme/checkout/pull/6",
                    }),
                    &admin(),
                )
                .await
        ),
        links::ISSUE_NOT_FOUND
    );
    // Another project's issue is no issue of this one's: the create refuses the reference as it
    // refuses one to any record of another project (Node's `ProjectScopedReferenceRefusal`),
    // before the link's own checks.
    let (theirs, elsewhere) = (new_id(), new_id());
    project
        .h
        .exec(
            r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind") VALUES ($1::uuid, 1, $2::uuid, 'Theirs', $1, 'PostgreSQL')"#,
            &[&theirs, OTHER_PROJECT],
        )
        .await?;
    project
        .h
        .exec(
            r#"INSERT INTO "DataSecurityIssue" ("_id", "version", "projectId", "dataStoreId", "issueKey", "checkId", "title", "severity") VALUES ($1::uuid, 1, $2::uuid, $3::uuid, $1, 'no-backups', 'It has no backups', 'High')"#,
            &[&elsewhere, OTHER_PROJECT, &theirs],
        )
        .await?;
    assert_eq!(
        refusal(
            project
                .link(&elsewhere, "https://github.com/acme/checkout/pull/6")
                .await
        ),
        format!(
            "This data security issue pull request references records that are not in this project: Data Security Issue \"{elsewhere}\". Please pick values from this project and try again."
        )
    );
    assert_eq!(project.links(&elsewhere).await?, 0);

    // An issue set aside takes no fix: its risk accepted, or not an issue.
    for status in ["Accepted", "Not an issue"] {
        project
            .h
            .exec(
                r#"UPDATE "DataSecurityIssue" SET "status" = $2 WHERE "_id" = $1::uuid"#,
                &[&project.backups, status],
            )
            .await?;
        assert_eq!(
            refusal(
                project
                    .link(&project.backups, "https://github.com/acme/checkout/pull/6")
                    .await
            ),
            links::SET_ASIDE,
            "{status}"
        );
    }

    for (address, says) in [
        (
            "https://github.com/acme/checkout/issues/4",
            shared::NOT_AN_ADDRESS.to_string(),
        ),
        ("not a link", shared::NOT_AN_ADDRESS.to_string()),
        (
            "https://github.com/acme/other/pull/1",
            "acme/other is not connected to this project. Connect it under Code, so OneUptime can follow its pull requests.".to_string(),
        ),
        (
            "https://github.com/acme/checkout/pull/2",
            "OneUptime cannot read the pull requests of acme/checkout: it has no pull requests of its own there, or its connection is not working. Check it under Code.".to_string(),
        ),
        (
            "https://github.com/acme/checkout/pull/3",
            "acme/checkout#3 does not exist, or the repository's connection cannot see it."
                .to_string(),
        ),
        (
            "https://github.com/acme/checkout/pull/4",
            "OneUptime could not read acme/checkout#4 just now. Try again in a minute."
                .to_string(),
        ),
        (
            "https://github.com/acme/checkout/pull/5",
            "acme/checkout#5 was closed without merging, so it is no fix to follow.".to_string(),
        ),
    ] {
        assert_eq!(
            refusal(project.link(&project.leak, address).await),
            says,
            "{address}"
        );
    }
    assert_eq!(project.links(&project.leak).await?, 0);

    // Linked once.
    project
        .link(&project.leak, "https://github.com/acme/checkout/pull/6")
        .await?;
    assert_eq!(
        refusal(
            project
                .link(
                    &project.leak,
                    "https://github.com/acme/checkout/pull/6#discussion"
                )
                .await
        ),
        "acme/checkout#6 is linked to this issue already."
    );
    // At most ten on an issue.
    for number in 7..=15 {
        project
            .link(
                &project.leak,
                &format!("https://github.com/acme/checkout/pull/{number}"),
            )
            .await?;
    }
    assert_eq!(
        refusal(
            project
                .link(&project.leak, "https://github.com/acme/checkout/pull/16")
                .await
        ),
        links::TOO_MANY
    );
    assert_eq!(project.links(&project.leak).await?, 10);
    // Nothing refused is on the issue's timeline.
    assert_eq!(project.timeline(&project.leak).await?.len(), 10);
    Ok(())
}

#[tokio::test]
async fn a_person_links_only_to_issues_and_repositories_they_may_read() -> TestResult {
    let Some(project) = Project::start().await? else {
        return Ok(());
    };
    project.hosts.answer(21, open());
    let address = json!("https://github.com/acme/checkout/pull/21");

    // One who may change issues but not read them links nothing: a link is read through its
    // issue, so the server refuses the write before its hooks are asked.
    let editor = person(ADA, &["EditDataSecurityIssue", "ReadCodeRepository"]);
    let refused = project
        .link_as(&project.leak, address.clone(), &editor)
        .await;
    assert!(
        matches!(
            &refused,
            Err(ou_db_pg::DbError::NotAuthorized(why))
                if why.contains("you need one of these permissions to read Data Security Issues")
        ),
        "{refused:?}"
    );
    // A Security Member works the issue, but cannot read the project's code.
    let member = person(ADA, &["SecurityMember"]);
    assert_eq!(
        refusal(project.link_as(&project.leak, address.clone(), &member).await),
        "You cannot read acme/checkout in OneUptime, so you cannot link its pull requests. Ask someone who can."
    );
    assert!(project.hosts.asked().is_empty());

    // One who reads it too links it, and OneUptime writes the rest.
    let reader = person(ADA, &["SecurityMember", "ReadCodeRepository"]);
    let link = project.link_as(&project.leak, address, &reader).await?;
    let row = project.row(&link).await?;
    assert_eq!(row["codeRepositoryId"], json!(project.github.to_string()));
    assert_eq!(row["pullRequestState"], json!("open"));
    assert_eq!(row["productionCheck"], json!("TelemetryLeak"));
    assert_eq!(row["createdByUserId"], json!(ADA));

    // OneUptime itself links one without a person's reads.
    project.hosts.answer(22, open());
    project
        .link_as(
            &project.leak,
            json!("https://github.com/acme/checkout/pull/22"),
            &oneuptime(),
        )
        .await?;
    assert_eq!(project.links(&project.leak).await?, 2);
    Ok(())
}
