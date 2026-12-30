//! The pull request that fixes Data Security issues is on the timeline of each of them as soon as
//! it is recorded (#18223): from the Runner that opened it to what a person reads.

use std::collections::BTreeMap;

use axum::http::StatusCode;
use axum::Router;
use ou_db_pg::relation_id;
use serde_json::{json, Value};
use sqlx::AssertSqlSafe;
use uuid::Uuid;

use crate::support::{
    compose, image, mounted, on_a_stack_of_its_own, post_json, signed_in_owner, Services,
    TestResult,
};

/// The secret of a new API key of `project` that has `permissions`, made by the caller of `headers`.
async fn key_with(
    router: &Router,
    headers: &[(&str, &str)],
    project: &str,
    permissions: &[&str],
) -> TestResult<String> {
    let expires = json!({ "_type": "DateTime", "value": "2099-01-01T00:00:00.000Z" });
    let key = json!({
        "data": { "projectId": project, "name": permissions.join(", "), "expiresAt": expires }
    });
    let key = post_json(router, "/api/api-key", &key, headers).await?;
    assert_eq!(key.status, StatusCode::OK, "{}", key.body);
    let key = key.json()?;
    for permission in permissions {
        let given = json!({ "data": {
            "projectId": project, "apiKeyId": key["_id"], "permission": permission
        } });
        let given = post_json(router, "/api/api-key-permission", &given, headers).await?;
        assert_eq!(given.status, StatusCode::OK, "{}", given.body);
    }
    let secret = &key["apiKey"];
    let secret = secret["value"].as_str().or(secret.as_str());
    Ok(secret.ok_or("the create answers no key")?.to_string())
}

/// What the caller of `headers` reads on the timelines of issues, by issue, oldest first.
async fn timelines(
    router: &Router,
    headers: &[(&str, &str)],
) -> TestResult<BTreeMap<String, Vec<String>>> {
    let asked = json!({
        "query": {},
        "select": { "dataSecurityIssueId": true, "feedInfoInMarkdown": true },
        "sort": { "createdAt": "ASC" },
    });
    let path = "/api/data-security-issue-feed/get-list?skip=0&limit=100";
    let read = post_json(router, path, &asked, headers).await?;
    assert_eq!(read.status, StatusCode::OK, "{}", read.body);
    let read = read.json()?;
    let mut said: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for entry in read["data"].as_array().ok_or("no list")? {
        let issue = relation_id::read(&entry["dataSecurityIssueId"]).ok_or("no issue")?;
        let text = entry["feedInfoInMarkdown"].as_str().ok_or("no text")?;
        said.entry(issue).or_default().push(text.to_string());
    }
    Ok(said)
}

#[test]
fn each_issue_says_that_the_pull_request_of_its_fix_is_open() -> TestResult {
    on_a_stack_of_its_own(|| async {
        let Some(services) = Services::start().await? else {
            return Ok(());
        };
        let pool = services.db.connect().await?;
        let env = services.env(&[
            ("APP_ROLE", "api"),
            ("ENCRYPTION_SECRET", "fix-timelines-0123456789"),
        ]);
        let files = image()?;
        let server = compose(&env, files.path(), Vec::new()).await?;
        mounted(&server).await?;
        let router = &server.router;
        let project = Uuid::new_v4();
        let cookie = signed_in_owner(&pool, &env, Uuid::new_v4(), project).await?;
        let tenant = project.to_string();
        let as_owner = [("cookie", cookie.as_str()), ("tenantid", tenant.as_str())];

        // Two issues of a service's logs, one of a website's, and a group of two stores declared
        // in one place, whose third issue is resolved. Of the group, Europe's store has a label.
        let [runner, repository, label, group, logs, web, europe, america] =
            [(); 8].map(|()| Uuid::new_v4());
        let [card, password, browser, in_europe, in_america, resolved] =
            [(); 6].map(|()| Uuid::new_v4());
        let runner_key = Uuid::new_v4();
        sqlx::raw_sql(AssertSqlSafe(format!(
            r#"INSERT INTO "Runner" ("_id", "version", "projectId", "name", "slug", "key")
               VALUES ('{runner}', 1, '{project}', 'Builds', 'builds', '{runner_key}');
               INSERT INTO "CodeRepository"
                 ("_id", "version", "projectId", "name", "slug", "repositoryHostedAt",
                  "organizationName", "repositoryName", "runnerId")
               VALUES ('{repository}', 1, '{project}', 'shop', 'shop', 'Gitea', 'acme', 'shop', '{runner}');
               INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color")
               VALUES ('{label}', 1, '{project}', 'Europe', 'europe', '#1d4ed8');
               INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind")
               VALUES ('{logs}', 1, '{project}', 'checkout logs', 'logs', 'Logs'),
                      ('{web}', 1, '{project}', 'Storefront logs', 'web', 'Logs'),
                      ('{europe}', 1, '{project}', 'exports-eu', 'eu', 'AWS S3 Bucket'),
                      ('{america}', 1, '{project}', 'exports-us', 'us', 'AWS S3 Bucket');
               INSERT INTO "DataStoreLabel" ("dataStoreId", "labelId") VALUES ('{europe}', '{label}');
               INSERT INTO "DataSecurityIssueGroup"
                 ("_id", "version", "projectId", "groupKey", "checkId", "cause")
               VALUES ('{group}', 1, '{project}', 'public-store|module=exports', 'public-store', 'Tags');
               INSERT INTO "DataSecurityIssue"
                 ("_id", "version", "projectId", "dataStoreId", "issueKey", "checkId", "title",
                  "severity", "status", "dataSecurityIssueGroupId")
               VALUES ('{card}', 1, '{project}', '{logs}', 'i1', 'sensitive-data-in-telemetry', 'Cards', 'High', 'Open', NULL),
                      ('{password}', 1, '{project}', '{logs}', 'i2', 'secrets-in-telemetry', 'Passwords', 'High', 'Open', NULL),
                      ('{browser}', 1, '{project}', '{web}', 'i3', 'sensitive-data-in-telemetry', 'Emails', 'High', 'Open', NULL),
                      ('{in_europe}', 1, '{project}', '{europe}', 'i4', 'public-store', 'Public', 'High', 'Open', '{group}'),
                      ('{in_america}', 1, '{project}', '{america}', 'i5', 'public-store', 'Public', 'High', 'Open', '{group}'),
                      ('{resolved}', 1, '{project}', '{america}', 'i6', 'public-store', 'Public', 'High', 'Resolved', '{group}')"#
        )))
        .execute(&pool)
        .await?;

        // What each task fixes: the last is a reply in the group's.
        let leak = |issue: Uuid, is_secret: bool| {
            json!({
                "issueId": issue, "dataTypeId": "card", "location": "message", "signal": "Logs",
                "handling": "CallSite", "isSecret": is_secret,
            })
        };
        let [service_task, website_task, group_task, reply] = [(); 4].map(|()| Uuid::new_v4());
        let tasks: [(Uuid, Option<Uuid>, Value); 4] = [
            (
                service_task,
                None,
                json!({ "telemetryLeakFix": {
                    "serviceId": Uuid::new_v4(), "serviceName": "checkout", "request": "Stop it.",
                    "leaks": [leak(card, false), leak(password, true)],
                }}),
            ),
            (
                website_task,
                None,
                json!({ "telemetryLeakFix": {
                    "ownerKind": "RumApplication", "serviceId": Uuid::new_v4(),
                    "serviceName": "Storefront", "request": "Stop it.",
                    "leaks": [leak(browser, false)], "hasSecrets": false,
                }}),
            ),
            (
                group_task,
                None,
                json!({ "infrastructureFix": {
                    "groupId": group, "request": "Close them.",
                    "stores": [{ "name": "exports-eu", "issueId": in_europe }],
                }}),
            ),
            (reply, Some(group_task), json!({})),
        ];
        for (task, first_turn, context) in tasks {
            sqlx::query(
                r#"INSERT INTO "AIRun"
                     ("_id", "version", "projectId", "runType", "status", "aiAgentId",
                      "codeRepositoryId", "codeTaskId", "taskContext")
                   VALUES ($1, 1, $2, 'CodeFix', 'Running', $3, $4, $5, $6)"#,
            )
            .bind(task)
            .bind(project)
            .bind(runner)
            .bind(repository)
            .bind(first_turn)
            .bind(context)
            .execute(&pool)
            .await?;
        }

        // The Runner records the pull request of each, twice, as one does that got no answer.
        let address = |number: u32| format!("https://git.example.com/acme/shop/pulls/{number}");
        for (task, number, title) in [
            (service_task, 41, "Stop logging cards"),
            (website_task, 42, "Mask what the browser sends"),
            (group_task, 43, "Close exports-eu and exports-us"),
            (reply, 44, "Close exports-us for good"),
        ] {
            let opened = json!({
                "aiAgentId": runner, "aiAgentKey": runner_key, "taskId": task,
                "codeRepositoryId": repository, "pullRequestUrl": address(number),
                "pullRequestNumber": number, "title": title,
            });
            for _ in 0..2 {
                let path = "/api/ai-agent-data/record-pull-request";
                let recorded = post_json(router, path, &opened, &[]).await?;
                assert_eq!(recorded.status, StatusCode::OK, "{}", recorded.body);
            }
        }

        let checkout = format!("OneUptime AI opened one pull request that stops checkout writing sensitive data to its telemetry, for this issue and the service's others: [Stop logging cards]({}). **Rotate the secret too:** the code fix stops new copies only.", address(41));
        let storefront = format!("OneUptime AI opened one pull request that stops Storefront sending sensitive data from the browser, for this issue and the application's others: [Mask what the browser sends]({}).", address(42));
        let cause = [43, 44].map(|number| {
            format!("OneUptime AI opened one pull request that fixes this issue's cause, in the code that declares its store: [view the pull request]({}). This issue resolves on its own once its check passes after the change is applied.", address(number))
        });
        let said = BTreeMap::from([
            (card.to_string(), vec![checkout.clone()]),
            (password.to_string(), vec![checkout]),
            (browser.to_string(), vec![storefront]),
            (in_europe.to_string(), cause.to_vec()),
            (in_america.to_string(), cause.to_vec()),
        ]);
        assert_eq!(timelines(router, &as_owner).await?, said);

        // Who reads Europe's stores alone reads that of theirs, which names none of the others.
        let permissions = ["ReadDataSecurityIssue", "ReadDataSecurityIssueFeed"];
        let key = key_with(router, &as_owner, &tenant, &permissions).await?;
        sqlx::query(
            r#"INSERT INTO "ApiKeyPermissionLabel" ("apiKeyPermissionId", "labelId")
               SELECT "_id", $1 FROM "ApiKeyPermission""#,
        )
        .bind(label)
        .execute(&pool)
        .await?;
        assert_eq!(
            timelines(router, &[("apikey", key.as_str())]).await?,
            BTreeMap::from([(in_europe.to_string(), cause.to_vec())])
        );
        Ok(())
    })
}
