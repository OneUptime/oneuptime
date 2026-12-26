//! A project's connections to its Git servers, as Node's `CodeRepositoryConnectionService`
//! keeps them.

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_code_host::connections::{
    credential_hint, is_connection_provider, mark_accepted, mark_refused, read_credentials,
    write_credentials, CodeRepositoryConnection, CodeRepositoryConnectionCredentials,
    CONNECTION_COLUMNS, CONNECTION_TABLE,
};
use ou_db_pg::unused_code_connections::delete_unused_code_connections;
use ou_db_pg::{
    DbError, DeleteBy, HookContext, InteractionProps, ModelHooks, OnDelete, PgHookRegistry,
};
use serde_json::{json, Map, Value};
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

use crate::support::{table, Db, Logged, RefusedWrites, TestResult, OTHER_PROJECT, PROJECT};

/// A token-like value, built when the test runs.
fn token() -> String {
    ["connection", "token", "value", "0001"].join("-")
}

#[test]
fn credentials_are_written_and_read_as_node_writes_and_reads_them() {
    let credentials = CodeRepositoryConnectionCredentials {
        token: token(),
        username: "ada".to_string(),
    };
    let stored = write_credentials(&credentials);
    assert_eq!(
        stored,
        format!(r#"{{"token":"{}","username":"ada"}}"#, token())
    );
    assert_eq!(read_credentials(Some(&stored)), Some(credentials));

    // A username that is not text, or none, is "".
    for stored in [
        format!(r#"{{"token":"{}"}}"#, token()),
        format!(r#"{{"token":"{}","username":7}}"#, token()),
    ] {
        assert_eq!(
            read_credentials(Some(&stored)),
            Some(CodeRepositoryConnectionCredentials {
                token: token(),
                username: String::new(),
            })
        );
    }

    // Nothing that can be read reads as no credentials, never as a token of "".
    for stored in [
        "",
        "not json",
        "[]",
        "null",
        "\"text\"",
        r#"{"token":""}"#,
        r#"{"token":7}"#,
        r#"{"username":"ada"}"#,
    ] {
        assert_eq!(read_credentials(Some(stored)), None, "{stored}");
    }
    assert_eq!(read_credentials(None), None);
}

#[test]
fn a_hint_is_the_last_four_characters_of_a_token_of_sixteen_or_more() {
    assert_eq!(credential_hint(""), "");
    assert_eq!(credential_hint(&"a".repeat(15)), "");
    assert_eq!(credential_hint(&format!("{}wxyz", "a".repeat(12))), "wxyz");
    assert_eq!(credential_hint(&token()), "0001");
    // Counted as JavaScript counts a string: an emoji is two of its sixteen.
    assert_eq!(
        credential_hint(&format!("{}\u{1F600}", "b".repeat(14))),
        "bb\u{1F600}"
    );
}

#[test]
fn neither_a_connection_nor_its_credentials_show_the_token_when_debugged() {
    let credentials = CodeRepositoryConnectionCredentials {
        token: token(),
        username: "ada".to_string(),
    };
    let shown = format!("{credentials:?}");
    assert!(!shown.contains(&token()));
    assert!(shown.contains("ada"));

    let connection = CodeRepositoryConnection {
        credentials: Some(write_credentials(&credentials)),
        ..CodeRepositoryConnection::default()
    };
    let shown = format!("{connection:?}");
    assert!(!shown.contains(&token()));
    assert!(shown.contains("[REDACTED]"));
    assert!(format!("{:?}", CodeRepositoryConnection::default()).contains("credentials: None"));
}

#[test]
fn only_gitlab_forgejo_and_git_have_connections() {
    for provider in ["GitLab", "Forgejo", "Git"] {
        assert!(is_connection_provider(Some(provider)), "{provider}");
    }
    for provider in [Some("GitHub"), Some("gitlab"), Some(""), None] {
        assert!(!is_connection_provider(provider), "{provider:?}");
    }
}

#[test]
fn a_connection_is_read_from_its_columns() {
    let row: Map<String, Value> = json!({
        "_id": PROJECT.to_string(),
        "projectId": {"_type": "ObjectID", "value": OTHER_PROJECT.to_string()},
        "provider": "Forgejo",
        "hostUrl": "https://codeberg.org",
        "hostProduct": "Codeberg",
        "accountLogin": "ada",
        "credentials": "stored",
        "credentialHint": "wxyz",
        "refusedAt": "2026-01-05T10:00:00.250+01:00",
        "isReachableFromServer": false,
    })
    .as_object()
    .cloned()
    .unwrap_or_default();
    let connection = CodeRepositoryConnection::from_row(&row);
    assert_eq!(
        connection,
        CodeRepositoryConnection {
            id: Some(PROJECT),
            project_id: Some(OTHER_PROJECT),
            provider: Some("Forgejo".to_string()),
            host_url: Some("https://codeberg.org".to_string()),
            host_product: Some("Codeberg".to_string()),
            account_login: Some("ada".to_string()),
            credentials: Some("stored".to_string()),
            credential_hint: Some("wxyz".to_string()),
            refused_at: DateTime::parse_from_rfc3339("2026-01-05T09:00:00.250Z")
                .ok()
                .map(|at| at.with_timezone(&Utc)),
            is_reachable_from_server: Some(false),
        }
    );

    let row: Map<String, Value> = json!({"_id": "not an id", "refusedAt": "not a date"})
        .as_object()
        .cloned()
        .unwrap_or_default();
    assert_eq!(
        CodeRepositoryConnection::from_row(&row),
        CodeRepositoryConnection::default()
    );
    assert_eq!(CONNECTION_COLUMNS.len(), 10);
}

#[tokio::test]
async fn a_connection_written_through_the_service_reads_back_its_credentials() -> TestResult {
    let Some(db) = Db::fresh(PgHookRegistry::new()).await? else {
        return Ok(());
    };
    db.add_project(PROJECT, None).await?;
    let credentials = CodeRepositoryConnectionCredentials {
        token: token(),
        username: "ada".to_string(),
    };
    let id = db
        .add_connection(PROJECT, &write_credentials(&credentials))
        .await?;

    // The column holds it encrypted.
    let stored = db.connection_row(id).await?.unwrap_or_default();
    assert!(!stored["credentials"]
        .as_str()
        .unwrap_or_default()
        .contains(&token()));

    let select: Map<String, Value> = CONNECTION_COLUMNS
        .iter()
        .map(|column| ((*column).to_string(), json!(true)))
        .collect();
    let found = db
        .service
        .find_by(
            table(CONNECTION_TABLE)?,
            Map::from_iter([("_id".to_string(), json!(id.to_string()))]),
            Some(&select),
            None,
            0,
            1,
            &InteractionProps::root(),
            false,
        )
        .await?;
    let connection = CodeRepositoryConnection::from_row(&found.rows[0]);
    assert_eq!(connection.id, Some(id));
    assert_eq!(connection.project_id, Some(PROJECT));
    assert_eq!(connection.is_reachable_from_server, Some(true));
    assert_eq!(
        read_credentials(connection.credentials.as_deref()),
        Some(credentials)
    );
    Ok(())
}

#[tokio::test]
async fn a_refusal_is_written_when_it_changes_and_cleared_when_the_token_is_taken() -> TestResult {
    let Some(db) = Db::fresh(PgHookRegistry::new()).await? else {
        return Ok(());
    };
    db.add_project(PROJECT, None).await?;
    let id = db
        .add_connection(
            PROJECT,
            &write_credentials(&CodeRepositoryConnectionCredentials {
                token: token(),
                username: String::new(),
            }),
        )
        .await?;
    let refused_at = |row: &Option<Map<String, Value>>| {
        row.as_ref()
            .and_then(|row| row.get("refusedAt"))
            .cloned()
            .unwrap_or(Value::Null)
    };

    // A connection with no id is not written.
    let mut unsaved = CodeRepositoryConnection::default();
    mark_refused(&db.service, &mut unsaved).await;
    assert_eq!(unsaved.refused_at, None);

    let mut connection = CodeRepositoryConnection {
        id: Some(id),
        ..CodeRepositoryConnection::default()
    };
    // Not refused: nothing to clear.
    mark_accepted(&db.service, &mut connection).await;
    assert_eq!(refused_at(&db.connection_row(id).await?), Value::Null);

    let before = Utc::now();
    mark_refused(&db.service, &mut connection).await;
    let marked = connection.refused_at.ok_or("not marked")?;
    assert!(marked >= before);
    let stored = refused_at(&db.connection_row(id).await?);
    assert!(stored.is_string());

    // Refused already: not written again.
    connection.refused_at = Some(before - chrono::Duration::days(1));
    mark_refused(&db.service, &mut connection).await;
    assert_eq!(refused_at(&db.connection_row(id).await?), stored);

    mark_accepted(&db.service, &mut connection).await;
    assert_eq!(connection.refused_at, None);
    assert_eq!(refused_at(&db.connection_row(id).await?), Value::Null);

    // Not refused again: nothing to clear, and a connection with no id is not written.
    mark_accepted(&db.service, &mut connection).await;
    unsaved.refused_at = Some(before);
    mark_accepted(&db.service, &mut unsaved).await;
    assert_eq!(unsaved.refused_at, Some(before));
    Ok(())
}

#[tokio::test]
async fn a_refusal_that_cannot_be_written_is_logged_as_node_logs_it() -> TestResult {
    let id = Uuid::new_v4();
    let Some(db) = Db::fresh(RefusedWrites::registry(vec![id])?).await? else {
        return Ok(());
    };
    let (logged, _guard) = Logged::start();

    let mut connection = CodeRepositoryConnection {
        id: Some(id),
        ..CodeRepositoryConnection::default()
    };
    mark_refused(&db.service, &mut connection).await;
    assert_eq!(connection.refused_at, None);

    let refused = Utc::now();
    connection.refused_at = Some(refused);
    mark_accepted(&db.service, &mut connection).await;
    assert_eq!(connection.refused_at, Some(refused));

    let lines = logged.lines();
    let at = |text: &str| lines.iter().position(|line| line.contains(text));
    let marked = at(&format!(
        "Could not mark code repository connection {id} as refused:"
    ))
    .ok_or("not logged")?;
    assert!(lines[marked + 1].contains(&format!("The database refused to write {id}.")));
    let cleared = at(&format!(
        "Could not clear the refusal of code repository connection {id}:"
    ))
    .ok_or("not logged")?;
    assert!(lines[cleared + 1].contains(&format!("The database refused to write {id}.")));
    assert!(lines.iter().all(|line| line.contains("ERROR")));
    Ok(())
}

#[tokio::test]
async fn only_the_connections_no_repository_uses_are_deleted() -> TestResult {
    let refused = Uuid::new_v4();
    let Some(db) = Db::fresh(RefusedWrites::registry(vec![refused])?).await? else {
        return Ok(());
    };
    db.add_project(PROJECT, None).await?;
    db.add_project(OTHER_PROJECT, None).await?;
    let stored = write_credentials(&CodeRepositoryConnectionCredentials {
        token: token(),
        username: String::new(),
    });

    // A project with no connections deletes none.
    assert_eq!(
        delete_unused_code_connections(&db.service, PROJECT).await?,
        0
    );

    let used = db.add_connection(PROJECT, &stored).await?;
    let unused = db.add_connection(PROJECT, &stored).await?;
    let other = db.add_connection(OTHER_PROJECT, &stored).await?;
    db.add_repository(PROJECT, Some(used)).await?;
    db.add_repository(PROJECT, None).await?;
    // Neither a deleted repository nor one of another project keeps a connection of this one.
    db.add_repository(PROJECT, Some(unused)).await?;
    sqlx::query(
        r#"UPDATE "CodeRepository" SET "deletedAt" = NOW() WHERE "codeRepositoryConnectionId" = $1"#,
    )
    .bind(unused)
    .execute(&db.pool)
    .await?;
    db.add_repository(OTHER_PROJECT, Some(unused)).await?;

    // A delete the database refuses is logged, and the others go on.
    let refused_row = json!({
        "_id": refused.to_string(),
        "projectId": PROJECT.to_string(),
        "provider": "Git",
        "hostUrl": "https://git.example.com",
    });
    db.service
        .create(
            table(CONNECTION_TABLE)?,
            refused_row.as_object().cloned().unwrap_or_default(),
            &InteractionProps::root(),
            Vec::new(),
        )
        .await?;

    let (logged, _guard) = Logged::start();
    assert_eq!(
        delete_unused_code_connections(&db.service, PROJECT).await?,
        1
    );
    assert!(db.connection_row(used).await?.is_some());
    assert!(db.connection_row(unused).await?.is_none());
    assert!(db.connection_row(refused).await?.is_some());
    assert!(db.connection_row(other).await?.is_some());

    let lines = logged.lines();
    let failed = lines
        .iter()
        .position(|line| {
            line.contains(&format!(
                "Could not delete unused code repository connection {refused}:"
            ))
        })
        .ok_or("not logged")?;
    assert!(lines[failed + 1].contains(&format!("The database refused to write {refused}.")));

    // The used one stays: nothing more to delete.
    db.add_repository(PROJECT, Some(refused)).await?;
    assert_eq!(
        delete_unused_code_connections(&db.service, PROJECT).await?,
        0
    );
    Ok(())
}

/// Hooks of the connection table that connect a repository with a connection found unused, just
/// before it is deleted.
struct ConnectedMeanwhile;

#[async_trait]
impl ModelHooks for ConnectedMeanwhile {
    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let repository = json!({
            "projectId": PROJECT.to_string(),
            "name": "Meanwhile",
            "repositoryHostedAt": "GitLab",
            "organizationName": "acme",
            "repositoryName": "meanwhile",
            "codeRepositoryConnectionId": delete_by.query.get("_id"),
        });
        ctx.service
            .create(
                table("CodeRepository")?,
                repository.as_object().cloned().unwrap_or_default(),
                &InteractionProps::root(),
                Vec::new(),
            )
            .await?;
        Ok(OnDelete::new(delete_by))
    }
}

/// The delete itself asks whether a repository uses the connection (#18844).
#[tokio::test]
async fn a_repository_connected_meanwhile_keeps_its_connection() -> TestResult {
    let mut hooks = PgHookRegistry::new();
    hooks.register(CONNECTION_TABLE, Arc::new(ConnectedMeanwhile))?;
    let Some(db) = Db::fresh(hooks).await? else {
        return Ok(());
    };
    db.add_project(PROJECT, None).await?;
    let connection = db.add_connection(PROJECT, &token()).await?;
    let before = db.connection_row(connection).await?;

    assert_eq!(
        delete_unused_code_connections(&db.service, PROJECT).await?,
        0
    );
    assert_eq!(db.connection_row(connection).await?, before);
    let connected_with: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT "codeRepositoryConnectionId" FROM "CodeRepository" WHERE "repositoryName" = 'meanwhile'"#,
    )
    .fetch_one(&db.pool)
    .await?;
    assert_eq!(connected_with, Some(connection));
    Ok(())
}

/// Waits until a statement of another connection waits for a row that is locked.
async fn until_a_statement_waits(db: &Db) -> TestResult {
    for _ in 0..600 {
        let waiting: i64 = sqlx::query_scalar(
            r#"SELECT COUNT(*) FROM pg_stat_activity
               WHERE datname = current_database() AND wait_event_type = 'Lock'"#,
        )
        .fetch_one(&db.pool)
        .await?;
        if waiting > 0 {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    Err("nothing waited for the row".into())
}

/// A repository that is being saved with a connection found unused is waited for, and keeps it.
#[tokio::test]
async fn a_repository_saved_in_the_same_moment_keeps_its_connection() -> TestResult {
    let Some(db) = Db::fresh(PgHookRegistry::new()).await? else {
        return Ok(());
    };
    db.add_project(PROJECT, None).await?;
    let connection = db.add_connection(PROJECT, &token()).await?;
    let mut save = db.pool.begin().await?;
    sqlx::query(
        r#"INSERT INTO "CodeRepository" ("_id", "version", "projectId", "name", "slug", "repositoryHostedAt", "organizationName", "repositoryName", "codeRepositoryConnectionId") VALUES (gen_random_uuid(), 1, $1, 'App', 'app', 'GitLab', 'acme', 'app', $2)"#,
    )
    .bind(PROJECT)
    .bind(connection)
    .execute(&mut *save)
    .await?;

    let delete = delete_unused_code_connections(&db.service, PROJECT);
    let store = async {
        until_a_statement_waits(&db).await?;
        save.commit().await?;
        TestResult::Ok(())
    };
    let (deleted, stored) = tokio::join!(delete, store);
    stored?;
    assert_eq!(deleted?, 0);
    let connected_with: Option<Uuid> =
        sqlx::query_scalar(r#"SELECT "codeRepositoryConnectionId" FROM "CodeRepository""#)
            .fetch_one(&db.pool)
            .await?;
    assert_eq!(connected_with, Some(connection));
    assert!(db.connection_row(connection).await?.is_some());
    Ok(())
}
