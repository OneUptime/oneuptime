//! GitLab, Forgejo, Gitea and Git repositories connected from Code, as Node's
//! `CodeRepositoryConnector` connects them: against a Git server on this machine, the
//! connections and repositories written over Node's tables.

use std::sync::Arc;

use ou_code_host::connections::{read_credentials, CONNECTION_COLUMNS, CONNECTION_TABLE};
use ou_code_host::connector::{CodeHostConnectionSource, CodeRepositoryConnector, ConnectorError};
use ou_code_host::hosts::http::{
    CodeHostHttpErrorKind, GuardedTransport, UnguardedTransportForTests,
};
use ou_db_pg::{InteractionProps, PgHookRegistry};
use serde_json::{json, Map, Value};
use uuid::Uuid;

use crate::fake_git::{forgejo_token, git_password, gitlab_token, FakeGit};
use crate::support::{table, Db, TestResult, OTHER_PROJECT, PROJECT};

const USER: Uuid = Uuid::from_u128(0x3333_3333_3333_4333_8333_3333_3333_3333);

fn connector(db: &Db) -> CodeRepositoryConnector {
    CodeRepositoryConnector::new(
        db.service.clone(),
        Arc::new(UnguardedTransportForTests),
        true,
    )
}

fn body(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

/// The project's repositories as stored, oldest first.
async fn repositories(
    db: &Db,
    project: Uuid,
) -> Result<Vec<Map<String, Value>>, Box<dyn std::error::Error>> {
    let rows: Vec<(Value,)> = sqlx::query_as(
        r#"SELECT row_to_json(r) FROM "CodeRepository" r WHERE "projectId" = $1 AND "deletedAt" IS NULL ORDER BY "createdAt", "name""#,
    )
    .bind(project)
    .fetch_all(&db.pool)
    .await?;
    Ok(rows
        .into_iter()
        .filter_map(|(row,)| row.as_object().cloned())
        .collect())
}

/// The connection `id` as the service reads it, its credentials decrypted.
async fn read_connection(
    db: &Db,
    id: &str,
) -> Result<Map<String, Value>, Box<dyn std::error::Error>> {
    let select: Map<String, Value> = CONNECTION_COLUMNS
        .iter()
        .map(|column| ((*column).to_string(), json!(true)))
        .collect();
    let found = db
        .service
        .find_by(
            table(CONNECTION_TABLE)?,
            body(json!({"_id": id})),
            Some(&select),
            None,
            0,
            1,
            &InteractionProps::root(),
            false,
        )
        .await?;
    Ok(found.rows.first().cloned().unwrap_or_default())
}

fn text<'a>(row: &'a Map<String, Value>, key: &str) -> &'a str {
    row.get(key).and_then(Value::as_str).unwrap_or_default()
}

#[tokio::test]
async fn gitlab_repositories_are_listed_and_the_picked_ones_connected_with_the_token_kept_encrypted(
) -> TestResult {
    let Some(db) = Db::fresh(PgHookRegistry::new()).await? else {
        return Ok(());
    };
    db.add_project(PROJECT, None).await?;
    let fake = FakeGit::default();
    let base = fake.serve().await?;
    let connector = connector(&db);
    let source = connector.read_source(&body(json!({
        "provider": "GitLab",
        "hostUrl": format!("{base}/api/v4/"),
        "token": format!(" {} ", gitlab_token()),
    })))?;

    let listed = connector.list_repositories(PROJECT, &source, "", 1).await?;
    assert_eq!(
        listed["account"],
        json!({"login": "oneuptime-bot", "name": "OneUptime Bot"})
    );
    assert_eq!(listed["hostUrl"], json!(base));
    assert!(listed.get("hostProduct").is_none());
    assert_eq!(listed["hasMore"], json!(true));
    assert_eq!(
        listed["repositories"][0],
        json!({
            "id": "101",
            "name": "api",
            "ownerPath": "acme/backend",
            "fullName": "acme/backend/api",
            "description": "The api project",
            "defaultBranch": "develop",
            "webUrl": format!("{base}/acme/backend/api"),
            "isPrivate": true,
            "canPush": true,
            "isConnected": false,
        })
    );
    assert_eq!(listed["repositories"][1]["canPush"], json!(false));
    assert_eq!(
        fake.asked()[1].path_and_query,
        "/api/v4/projects?membership=true&min_access_level=30&archived=false&order_by=last_activity_at&sort=desc&per_page=100&page=1"
    );

    // The picked ones, each read again: one it cannot push to and one that is no id are
    // skipped, a repeat counted once.
    let connected = connector
        .connect(
            PROJECT,
            Some(USER),
            &source,
            &[
                "101".to_string(),
                "102".to_string(),
                "acme/web".to_string(),
                "101".to_string(),
            ],
        )
        .await?;
    assert_eq!(connected["imported"], json!(1));
    assert_eq!(connected["reconnected"], json!(0));
    assert_eq!(connected["skipped"], json!(2));
    let connection_id = connected["connectionId"]
        .as_str()
        .unwrap_or_default()
        .to_string();

    // The connection: the token encrypted in its column, and read back by the service.
    let stored: (Value,) = sqlx::query_as(
        r#"SELECT row_to_json(c) FROM "CodeRepositoryConnection" c WHERE "_id" = $1"#,
    )
    .bind(Uuid::parse_str(&connection_id)?)
    .fetch_one(&db.pool)
    .await?;
    let stored = stored.0;
    assert!(!stored["credentials"]
        .as_str()
        .unwrap_or_default()
        .contains(&gitlab_token()));
    assert_eq!(stored["provider"], json!("GitLab"));
    assert_eq!(stored["hostUrl"], json!(base));
    assert_eq!(stored["accountLogin"], json!("oneuptime-bot"));
    assert_eq!(stored["credentialHint"], json!("0001"));
    assert_eq!(stored["isReachableFromServer"], json!(true));
    assert_eq!(stored["createdByUserId"], json!(USER.to_string()));
    let connection = read_connection(&db, &connection_id).await?;
    let credentials = read_credentials(connection.get("credentials").and_then(Value::as_str));
    assert_eq!(
        credentials.map(|c| (c.token, c.username)),
        Some((gitlab_token(), "oneuptime-bot".to_string()))
    );

    // The repository, as Node writes one.
    let rows = repositories(&db, PROJECT).await?;
    assert_eq!(rows.len(), 1);
    let repository = &rows[0];
    assert_eq!(
        json!([connected["repositoryIds"][0]]),
        json!([repository["_id"]])
    );
    for (key, value) in [
        ("name", json!("api")),
        ("repositoryHostedAt", json!("GitLab")),
        ("organizationName", json!("acme/backend")),
        ("repositoryName", json!("api")),
        ("mainBranchName", json!("develop")),
        ("gitLabProjectId", json!("101")),
        ("repositoryUrl", json!(format!("{base}/acme/backend/api"))),
        ("description", json!("The api project")),
        ("isGitHubCommandsEnabled", json!(false)),
        ("isProductionReviewEnabled", json!(true)),
        ("codeRepositoryConnectionId", json!(connection_id)),
    ] {
        assert_eq!(repository[key], value, "{key}");
    }
    assert!(!text(repository, "slug").is_empty());

    // Listed again, it is connected; connected again with the same token, the connection
    // is the same one, and a second "api" is named by its full name.
    let listed = connector.list_repositories(PROJECT, &source, "", 1).await?;
    assert_eq!(listed["repositories"][0]["isConnected"], json!(true));
    let again = connector
        .connect(
            PROJECT,
            Some(USER),
            &source,
            &["101".to_string(), "103".to_string()],
        )
        .await?;
    assert_eq!(again["connectionId"], json!(connection_id));
    assert_eq!(again["imported"], json!(1));
    assert_eq!(again["reconnected"], json!(0));
    assert_eq!(again["repositoryIds"][0], repository["_id"]);
    let names: Vec<String> = repositories(&db, PROJECT)
        .await?
        .iter()
        .map(|row| text(row, "name").to_string())
        .collect();
    assert_eq!(names, vec!["api".to_string(), "other/api".to_string()]);

    // The project's connections, with how many repositories use each.
    let connections = connector.list_connections(PROJECT).await?;
    assert_eq!(
        connections,
        vec![json!({
            "id": connection_id,
            "provider": "GitLab",
            "hostUrl": base,
            "accountLogin": "oneuptime-bot",
            "credentialHint": "0001",
            "isTokenRefused": false,
            "isReachableFromServer": true,
            "repositoryCount": 2,
        })]
    );
    assert!(connector.list_connections(OTHER_PROJECT).await?.is_empty());
    // Connecting only reads the server.
    assert!(fake
        .asked()
        .iter()
        .all(|asked| asked.method == "GET" && asked.body.is_null()));
    Ok(())
}

#[tokio::test]
async fn a_refused_token_is_said_and_its_connection_marked_until_a_new_one_is_taken() -> TestResult
{
    let Some(db) = Db::fresh(PgHookRegistry::new()).await? else {
        return Ok(());
    };
    db.add_project(PROJECT, None).await?;
    db.add_project(OTHER_PROJECT, None).await?;
    let fake = FakeGit::default();
    let base = fake.serve().await?;
    let connector = connector(&db);

    // A pasted token the server refuses.
    let wrong = CodeHostConnectionSource::Token {
        provider: ou_code_host::kind::CodeRepositoryType::GitLab,
        host_url: base.clone(),
        token: "glpat-wrong-token-9999".to_string(),
    };
    match connector.list_repositories(PROJECT, &wrong, "", 1).await {
        Err(ConnectorError::Host(error)) => {
            assert_eq!(error.kind, CodeHostHttpErrorKind::Unauthorized);
            assert_eq!(error.message, "GitLab refused the access token. It may have expired or been revoked: create a new token and use it instead.");
        }
        other => return Err(format!("expected a refusal, got {other:?}").into()),
    }

    // A connection whose token the server no longer takes is marked refused.
    let connection_id = Uuid::new_v4();
    db.service
        .create(
            table(CONNECTION_TABLE)?,
            body(json!({
                "_id": connection_id.to_string(),
                "projectId": PROJECT.to_string(),
                "provider": "GitLab",
                "hostUrl": base,
                "accountLogin": "old-bot",
                "credentials": json!({"token": "glpat-revoked-token-0000", "username": "old-bot"}).to_string(),
                "isReachableFromServer": true,
            })),
            &InteractionProps::root(),
            Vec::new(),
        )
        .await?;
    sqlx::query(
        r#"INSERT INTO "CodeRepository" ("_id", "version", "projectId", "name", "slug", "repositoryHostedAt", "organizationName", "repositoryName", "codeRepositoryConnectionId", "mintedTokenRefusedAt") VALUES ($1, 1, $2, 'api', 'api-x', 'GitLab', 'acme/backend', 'api', $3, now())"#,
    )
    .bind(Uuid::new_v4())
    .bind(PROJECT)
    .bind(connection_id)
    .execute(&db.pool)
    .await?;
    let by_connection = CodeHostConnectionSource::Connection(connection_id);
    assert!(connector
        .list_repositories(PROJECT, &by_connection, "", 1)
        .await
        .is_err());
    let refused = read_connection(&db, &connection_id.to_string()).await?;
    assert!(refused.get("refusedAt").is_some_and(|at| !at.is_null()));
    let listed = connector.list_connections(PROJECT).await?;
    assert_eq!(listed[0]["isTokenRefused"], json!(true));
    assert_eq!(listed[0]["repositoryCount"], json!(1));

    // Another project's connection is none of this one's.
    match connector
        .list_repositories(OTHER_PROJECT, &by_connection, "", 1)
        .await
    {
        Err(ConnectorError::NotFound(message)) => {
            assert_eq!(message, "That connection is not one of this project's.");
        }
        other => return Err(format!("expected a 404, got {other:?}").into()),
    }
    match connector.read_source(&body(json!({"connectionId": "not-a-uuid"}))) {
        Err(ConnectorError::BadData(message)) => {
            assert_eq!(message, "That connection is not one of this project's.");
        }
        other => return Err(format!("expected a 400, got {other:?}").into()),
    }

    // A new token the server takes replaces it: checked first, then written, the refusals
    // GitLab made the old one cleared.
    match connector
        .replace_token(
            PROJECT,
            &connection_id.to_string(),
            &body(json!({"token": "glpat-still-wrong-0000"})),
        )
        .await
    {
        Err(ConnectorError::Host(error)) => {
            assert_eq!(error.kind, CodeHostHttpErrorKind::Unauthorized)
        }
        other => return Err(format!("expected a refusal, got {other:?}").into()),
    }
    let replaced = connector
        .replace_token(
            PROJECT,
            &connection_id.to_string(),
            &body(json!({"token": gitlab_token()})),
        )
        .await?;
    assert_eq!(
        replaced,
        json!({"accountLogin": "oneuptime-bot", "credentialHint": "0001"})
    );
    let connection = read_connection(&db, &connection_id.to_string()).await?;
    assert!(connection.get("refusedAt").is_none_or(Value::is_null));
    assert_eq!(connection["accountLogin"], json!("oneuptime-bot"));
    let credentials = read_credentials(connection.get("credentials").and_then(Value::as_str));
    assert_eq!(
        credentials.map(|c| (c.token, c.username)),
        Some((gitlab_token(), "oneuptime-bot".to_string()))
    );
    let rows = repositories(&db, PROJECT).await?;
    assert!(rows[0]["mintedTokenRefusedAt"].is_null());

    // Picking the connection again reads the server with its token, and moves the
    // project's same repository onto it.
    let connected = connector
        .connect(PROJECT, Some(USER), &by_connection, &["101".to_string()])
        .await?;
    assert_eq!(connected["connectionId"], json!(connection_id.to_string()));
    assert_eq!(connected["imported"], json!(0));
    assert_eq!(connected["reconnected"], json!(0));
    assert_eq!(connected["repositoryIds"], json!([rows[0]["_id"]]));
    Ok(())
}

#[tokio::test]
async fn forgejo_and_gitea_are_told_apart_and_their_repositories_connected() -> TestResult {
    let Some(db) = Db::fresh(PgHookRegistry::new()).await? else {
        return Ok(());
    };
    db.add_project(PROJECT, None).await?;
    let fake = FakeGit::default();
    let base = fake.serve().await?;
    let connector = connector(&db);
    let source = connector.read_source(&body(json!({
        "provider": "Forgejo",
        "hostUrl": base,
        "token": forgejo_token(),
    })))?;

    let listed = connector
        .list_repositories(PROJECT, &source, " ap ", 1)
        .await?;
    assert_eq!(listed["account"], json!({"login": "ada", "name": "ada"}));
    assert_eq!(listed["hostProduct"], json!("Gitea"));
    assert_eq!(listed["hasMore"], json!(false));
    assert_eq!(listed["repositories"][0]["id"], json!("201"));
    assert_eq!(listed["repositories"][1]["canPush"], json!(false));
    let searched = fake
        .asked()
        .into_iter()
        .find(|asked| asked.path_and_query.starts_with("/api/v1/repos/search"))
        .map(|asked| asked.path_and_query);
    assert_eq!(
        searched.as_deref(),
        Some("/api/v1/repos/search?uid=3&q=ap&limit=50&page=1&sort=updated&order=desc")
    );

    let connected = connector
        .connect(PROJECT, None, &source, &["201".to_string()])
        .await?;
    assert_eq!(connected["imported"], json!(1));
    let connection =
        read_connection(&db, connected["connectionId"].as_str().unwrap_or_default()).await?;
    assert_eq!(connection["hostProduct"], json!("Gitea"));
    assert_eq!(connection["provider"], json!("Forgejo"));
    let rows = repositories(&db, PROJECT).await?;
    assert_eq!(rows[0]["repositoryHostedAt"], json!("Forgejo"));
    assert_eq!(rows[0]["repositoryUrl"], json!(format!("{base}/ada/app")));
    assert_eq!(rows[0]["mainBranchName"], json!("main"));
    assert!(rows[0]["gitLabProjectId"].is_null());
    assert_eq!(rows[0]["isProductionReviewEnabled"], json!(true));

    // None it may push to: nothing is connected, saying why.
    match connector.connect(PROJECT, None, &source, &["202".to_string()]).await {
        Err(ConnectorError::BadData(message)) => assert_eq!(message, "None of the picked repositories could be connected: the access token cannot push to them, or the server no longer lists them."),
        other => return Err(format!("expected a refusal, got {other:?}").into()),
    }
    match connector.connect(PROJECT, None, &source, &[]).await {
        Err(ConnectorError::BadData(message)) => {
            assert_eq!(message, "Pick at least one repository to connect.")
        }
        other => return Err(format!("expected a refusal, got {other:?}").into()),
    }
    let many: Vec<String> = (1..=51).map(|id| id.to_string()).collect();
    match connector.connect(PROJECT, None, &source, &many).await {
        Err(ConnectorError::BadData(message)) => {
            assert_eq!(message, "Connect at most 50 repositories at a time.")
        }
        other => return Err(format!("expected a refusal, got {other:?}").into()),
    }
    Ok(())
}

#[tokio::test]
async fn a_git_repository_is_checked_with_gits_own_protocol_and_connected() -> TestResult {
    let Some(db) = Db::fresh(PgHookRegistry::new()).await? else {
        return Ok(());
    };
    db.add_project(PROJECT, None).await?;
    let fake = FakeGit::default();
    let base = fake.serve().await?;
    let connector = connector(&db);
    let request = json!({"url": format!("{base}/team/app.git"), "username": "ada", "password": git_password()});

    let connected = connector
        .connect_git_repository(PROJECT, Some(USER), &body(request.clone()))
        .await?;
    let rows = repositories(&db, PROJECT).await?;
    assert_eq!(connected, json!({"repositoryId": rows[0]["_id"]}));
    for (key, value) in [
        ("name", json!("app")),
        ("repositoryHostedAt", json!("Git")),
        ("organizationName", json!("team")),
        ("repositoryName", json!("app")),
        ("mainBranchName", json!("trunk")),
        ("repositoryUrl", json!(format!("{base}/team/app.git"))),
        ("isGitHubCommandsEnabled", json!(false)),
        ("isProductionReviewEnabled", json!(false)),
    ] {
        assert_eq!(rows[0][key], value, "{key}");
    }
    let connection = read_connection(&db, text(&rows[0], "codeRepositoryConnectionId")).await?;
    assert_eq!(connection["provider"], json!("Git"));
    assert_eq!(connection["hostUrl"], json!(base));
    assert_eq!(connection["accountLogin"], json!("ada"));
    assert_eq!(connection["isReachableFromServer"], json!(true));
    let credentials = read_credentials(connection.get("credentials").and_then(Value::as_str));
    assert_eq!(
        credentials.map(|c| (c.token, c.username)),
        Some((git_password(), "ada".to_string()))
    );

    // Connected once only.
    match connector
        .connect_git_repository(PROJECT, Some(USER), &body(request))
        .await
    {
        Err(ConnectorError::BadData(message)) => assert_eq!(
            message,
            "This repository is connected already. Open it from Code's Repositories."
        ),
        other => return Err(format!("expected a refusal, got {other:?}").into()),
    }
    // An address with no repository behind it says so; nothing more is written.
    let host = base.trim_start_matches("http://");
    match connector
        .connect_git_repository(PROJECT, Some(USER), &body(json!({"url": format!("{base}/team/other.git"), "username": "ada", "password": git_password()})))
        .await
    {
        Err(ConnectorError::Host(error)) => assert_eq!(error.message, format!("{host} has no repository at this address that these credentials can read. Check the address, and use the one you clone it with.")),
        other => return Err(format!("expected a refusal, got {other:?}").into()),
    }
    match connector
        .connect_git_repository(
            PROJECT,
            Some(USER),
            &body(json!({"url": "git@host:team/app.git", "password": "x"})),
        )
        .await
    {
        Err(ConnectorError::BadData(message)) => {
            assert!(message.starts_with("OneUptime connects Git repositories over HTTPS."))
        }
        other => return Err(format!("expected a refusal, got {other:?}").into()),
    }
    assert_eq!(repositories(&db, PROJECT).await?.len(), 1);

    // Its token replaced: checked with Git first.
    let connection_id = text(&rows[0], "codeRepositoryConnectionId").to_string();
    let replaced = connector
        .replace_token(
            PROJECT,
            &connection_id,
            &body(json!({"token": git_password(), "username": "ada"})),
        )
        .await?;
    assert_eq!(
        replaced,
        json!({"accountLogin": "ada", "credentialHint": "0003"})
    );
    match connector
        .replace_token(
            PROJECT,
            &connection_id,
            &body(json!({"token": "wrong-password-0000", "username": "ada"})),
        )
        .await
    {
        Err(ConnectorError::Host(error)) => {
            assert_eq!(error.kind, CodeHostHttpErrorKind::Unauthorized)
        }
        other => return Err(format!("expected a refusal, got {other:?}").into()),
    }
    Ok(())
}

#[tokio::test]
async fn a_git_server_oneuptime_may_not_reach_is_asked_about_and_connected_once_the_person_says_so(
) -> TestResult {
    let Some(db) = Db::fresh(PgHookRegistry::new()).await? else {
        return Ok(());
    };
    db.add_project(PROJECT, None).await?;
    let fake = FakeGit::default();
    let base = fake.serve().await?;
    // The guard OneUptime's server reaches Git servers through: 127.0.0.1 is never reached.
    let connector = CodeRepositoryConnector::new(
        db.service.clone(),
        Arc::new(GuardedTransport::new(false)),
        true,
    );
    let request = json!({"url": format!("{base}/team/app.git"), "username": "ada", "password": git_password()});
    let host = base.trim_start_matches("http://");

    let asked = connector
        .connect_git_repository(PROJECT, Some(USER), &body(request.clone()))
        .await?;
    assert_eq!(
        asked,
        json!({
            "needsConfirmation": true,
            "message": format!("OneUptime cannot reach {host}. Check the address. If the server is on a private network, connect it anyway and pick one of your own Runners on that network to work in it."),
        })
    );
    assert!(repositories(&db, PROJECT).await?.is_empty());

    let mut confirmed = request;
    confirmed["connectWithoutCheck"] = json!(true);
    let connected = connector
        .connect_git_repository(PROJECT, Some(USER), &body(confirmed))
        .await?;
    let rows = repositories(&db, PROJECT).await?;
    assert_eq!(connected, json!({"repositoryId": rows[0]["_id"]}));
    assert_eq!(rows[0]["mainBranchName"], json!("main"));
    let connection = read_connection(&db, text(&rows[0], "codeRepositoryConnectionId")).await?;
    assert_eq!(connection["isReachableFromServer"], json!(false));

    // Nothing was sent to it.
    assert!(fake.asked().is_empty());
    Ok(())
}
