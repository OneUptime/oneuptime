//! The short-lived GitLab tokens a code fix pushes with (Node's
//! `CodeRepositoryMintedTokens`): made with the connection's token on the run's one
//! project, recorded so OneUptime revokes them, and revoked - with GitLab saying so - when
//! the run no longer needs them.

use std::sync::{Arc, PoisonError};

use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use ou_code_host::connections::read_connection;
use ou_code_host::hosts::http::UnguardedTransportForTests;
use ou_code_host::minted_tokens::{
    expiry, MintError, MintOutcome, MintRepository, MintedTokens, MINTED_TOKEN_TABLE,
};
use ou_db_pg::{CreateBy, DbError, HookContext, ModelHooks, OnCreate, PgHookRegistry};
use serde_json::{json, Map, Value};
use uuid::Uuid;

use crate::connection_api::{connection, repository};
use crate::fake_git::{minted_gitlab_token, Asked, FakeGit};
use crate::support::{Db, TestResult, PROJECT};

/// Hooks of the token table that refuse every create, as a database that fails a write.
#[derive(Debug)]
struct RefusedCreates;

#[async_trait]
impl ModelHooks for RefusedCreates {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        _create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        Err(DbError::BadData(
            "The database refused to write the token.".to_string(),
        ))
    }
}

/// A worker, and a run of the project it holds in `status`.
async fn run(db: &Db, status: &str) -> Result<(Uuid, Uuid), Box<dyn std::error::Error>> {
    let worker = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AIAgent" ("_id", "version", "key", "name", "slug", "aiAgentVersion", "projectId") VALUES ($1, 1, 'key', 'Runner', $2, '1.0.0', $3)"#,
    )
    .bind(worker)
    .bind(format!("runner-{worker}"))
    .bind(PROJECT)
    .execute(&db.pool)
    .await?;
    let run_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AIRun" ("_id", "version", "projectId", "runType", "status", "aiAgentId") VALUES ($1, 1, $2, 'CodeFix', $3, $4)"#,
    )
    .bind(run_id)
    .bind(PROJECT)
    .bind(status)
    .bind(worker)
    .execute(&db.pool)
    .await?;
    Ok((run_id, worker))
}

/// The repository `id` as the mint reads it.
async fn mint_repository(db: &Db, id: Uuid) -> Result<MintRepository, Box<dyn std::error::Error>> {
    let (refused_at,): (Option<DateTime<Utc>>,) =
        sqlx::query_as(r#"SELECT "mintedTokenRefusedAt" FROM "CodeRepository" WHERE "_id" = $1"#)
            .bind(id)
            .fetch_one(&db.pool)
            .await?;
    Ok(MintRepository {
        id,
        project_id: PROJECT,
        gitlab_project_id: Some("101".to_string()),
        organization_name: Some("acme/backend".to_string()),
        repository_name: Some("api".to_string()),
        minted_token_refused_at: refused_at,
    })
}

/// The tokens' rows as stored, oldest first.
async fn token_rows(db: &Db) -> Result<Vec<Map<String, Value>>, Box<dyn std::error::Error>> {
    let rows: Vec<(Value,)> = sqlx::query_as(
        r#"SELECT row_to_json(t) FROM "CodeRepositoryMintedToken" t ORDER BY "createdAt", "hostTokenId""#,
    )
    .fetch_all(&db.pool)
    .await?;
    Ok(rows
        .into_iter()
        .filter_map(|(row,)| row.as_object().cloned())
        .collect())
}

/// A token's row of `run`, written as the mint writes one.
#[allow(clippy::too_many_arguments)]
async fn add_token(
    db: &Db,
    run: Option<Uuid>,
    worker: Uuid,
    repository: Uuid,
    connection: Option<Uuid>,
    token_id: &str,
    expires_at: DateTime<Utc>,
) -> Result<Uuid, Box<dyn std::error::Error>> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CodeRepositoryMintedToken" ("_id", "version", "projectId", "aiRunId", "workerId", "codeRepositoryId", "codeRepositoryConnectionId", "provider", "hostProjectId", "hostTokenId", "expiresAt") VALUES ($1, 1, $2, $3, $4, $5, $6, 'GitLab', '101', $7, $8)"#,
    )
    .bind(id)
    .bind(PROJECT)
    .bind(run)
    .bind(worker)
    .bind(repository)
    .bind(connection)
    .bind(token_id)
    .bind(expires_at)
    .execute(&db.pool)
    .await?;
    Ok(id)
}

fn revocations(asked: &[Asked]) -> Vec<String> {
    asked
        .iter()
        .filter(|asked| asked.method == "DELETE")
        .map(|asked| asked.path_and_query.clone())
        .collect()
}

fn minted(outcome: MintOutcome) -> Result<String, Box<dyn std::error::Error>> {
    match outcome {
        MintOutcome::Minted(token) => Ok(token.token),
        other => Err(format!("GitLab made the token: {other:?}").into()),
    }
}

#[tokio::test]
async fn a_run_is_handed_a_token_gitlab_made_for_its_project_and_it_is_revoked_once_the_run_ends(
) -> TestResult {
    let Some(db) = Db::fresh(PgHookRegistry::new()).await? else {
        return Ok(());
    };
    db.add_project(PROJECT, None).await?;
    let fake = FakeGit::default();
    let base = fake.serve().await?;
    let gitlab = connection(&db, PROJECT, "GitLab", &base, true).await?;
    let repository_id = repository(&db, PROJECT, "GitLab", Some(gitlab), None).await?;
    let (run_id, worker) = run(&db, "Running").await?;
    let tokens = MintedTokens::new(db.service.clone(), Arc::new(UnguardedTransportForTests));
    let connection = read_connection(&db.service, PROJECT, gitlab)
        .await?
        .ok_or("the connection is there")?;
    let now = Utc::now();

    let outcome = tokens
        .mint_for_run(
            &mint_repository(&db, repository_id).await?,
            &connection,
            run_id,
            worker,
            now,
        )
        .await
        .map_err(|error| error.to_string())?;
    let (expires_on, ends_at) = expiry(now);
    match &outcome {
        MintOutcome::Minted(token) => assert_eq!(token.expires_at, ends_at),
        other => return Err(format!("GitLab made the token: {other:?}").into()),
    }
    assert_eq!(minted(outcome)?, minted_gitlab_token());

    // GitLab was asked for a token on the run's one project, pushing and nothing else.
    let asked = fake.asked();
    let made = asked
        .iter()
        .find(|asked| asked.method == "POST")
        .ok_or("GitLab was asked for a token")?;
    assert_eq!(made.path_and_query, "/api/v4/projects/101/access_tokens");
    let run_text = run_id.to_string();
    assert_eq!(
        made.body["name"],
        format!("OneUptime AI fix {}", &run_text[..8])
    );
    assert_eq!(made.body["scopes"], json!(["write_repository"]));
    assert_eq!(made.body["access_level"], 30);
    assert_eq!(made.body["expires_at"], expires_on);
    assert!(made.body["description"]
        .as_str()
        .is_some_and(|description| description.contains(&run_text)));

    // Recorded to be revoked - GitLab's id for it, never the token.
    let rows = token_rows(&db).await?;
    assert_eq!(rows.len(), 1);
    let row = &rows[0];
    assert_eq!(row["aiRunId"], run_text);
    assert_eq!(row["workerId"], worker.to_string());
    assert_eq!(row["codeRepositoryId"], repository_id.to_string());
    assert_eq!(row["codeRepositoryConnectionId"], gitlab.to_string());
    assert_eq!(row["provider"], "GitLab");
    assert_eq!(row["hostProjectId"], "101");
    assert_eq!(row["hostTokenId"], "77");
    assert!(row["revokedAt"].is_null());
    assert!(!Value::Object(row.clone())
        .to_string()
        .contains(&minted_gitlab_token()));

    // While the run's worker still works with it, the sweep leaves it alone.
    assert_eq!(tokens.revoke_ended(now).await, 0);
    assert!(revocations(&fake.asked()).is_empty());

    // Once the run ended, the sweep revokes it with GitLab.
    sqlx::query(r#"UPDATE "AIRun" SET "status" = 'Completed' WHERE "_id" = $1"#)
        .bind(run_id)
        .execute(&db.pool)
        .await?;
    assert_eq!(tokens.revoke_ended(now).await, 1);
    assert_eq!(
        revocations(&fake.asked()),
        vec!["/api/v4/projects/101/access_tokens/77".to_string()]
    );
    let rows = token_rows(&db).await?;
    assert!(!rows[0]["revokedAt"].is_null());
    assert!(rows[0]["revocationError"].is_null());
    // And never again: the job's sweep, which fails only when the tokens cannot be read,
    // finds nothing left to revoke.
    assert_eq!(tokens.try_revoke_ended(now).await?, 0);
    assert_eq!(revocations(&fake.asked()).len(), 1);
    Ok(())
}

#[tokio::test]
async fn a_run_holds_one_token_at_a_time_and_its_end_revokes_it() -> TestResult {
    let Some(db) = Db::fresh(PgHookRegistry::new()).await? else {
        return Ok(());
    };
    db.add_project(PROJECT, None).await?;
    let fake = FakeGit::default();
    let base = fake.serve().await?;
    let gitlab = connection(&db, PROJECT, "GitLab", &base, true).await?;
    let repository_id = repository(&db, PROJECT, "GitLab", Some(gitlab), None).await?;
    let (run_id, worker) = run(&db, "Running").await?;
    let tokens = MintedTokens::new(db.service.clone(), Arc::new(UnguardedTransportForTests));
    let connection = read_connection(&db.service, PROJECT, gitlab)
        .await?
        .ok_or("the connection is there")?;
    let repository = mint_repository(&db, repository_id).await?;
    let now = Utc::now();

    minted(
        tokens
            .mint_for_run(&repository, &connection, run_id, worker, now)
            .await
            .map_err(|error| error.to_string())?,
    )?;
    // Asked again (the Runner fetched its token twice): the first is revoked first.
    minted(
        tokens
            .mint_for_run(&repository, &connection, run_id, worker, now)
            .await
            .map_err(|error| error.to_string())?,
    )?;
    assert_eq!(
        revocations(&fake.asked()),
        vec!["/api/v4/projects/101/access_tokens/77".to_string()]
    );
    let rows = token_rows(&db).await?;
    assert_eq!(rows.len(), 2);
    assert_eq!(
        rows.iter().filter(|row| row["revokedAt"].is_null()).count(),
        1
    );

    // The Runner reports the run's end: every token it still holds is revoked.
    assert_eq!(tokens.revoke_for_run(run_id, None, now).await, 1);
    assert_eq!(revocations(&fake.asked()).len(), 2);
    assert!(token_rows(&db)
        .await?
        .iter()
        .all(|row| !row["revokedAt"].is_null()));
    // Another run's report revokes nothing of this one's.
    assert_eq!(tokens.revoke_for_run(Uuid::new_v4(), None, now).await, 0);
    Ok(())
}

#[tokio::test]
async fn a_refusal_is_kept_on_the_repository_and_cleared_once_gitlab_makes_one() -> TestResult {
    let Some(db) = Db::fresh(PgHookRegistry::new()).await? else {
        return Ok(());
    };
    db.add_project(PROJECT, None).await?;
    let fake = FakeGit::default();
    let base = fake.serve().await?;
    let gitlab = connection(&db, PROJECT, "GitLab", &base, true).await?;
    let repository_id = repository(&db, PROJECT, "GitLab", Some(gitlab), None).await?;
    let (run_id, worker) = run(&db, "Running").await?;
    let tokens = MintedTokens::new(db.service.clone(), Arc::new(UnguardedTransportForTests));
    let connection = read_connection(&db.service, PROJECT, gitlab)
        .await?
        .ok_or("the connection is there")?;
    let now = Utc::now();

    // GitLab will not make one (the account is a Developer, the plan is Free): refused,
    // and the refusal kept on the repository.
    *fake
        .gitlab_access_token_refusal
        .lock()
        .unwrap_or_else(PoisonError::into_inner) = Some((403, json!({"message": "403 Forbidden"})));
    let outcome = tokens
        .mint_for_run(
            &mint_repository(&db, repository_id).await?,
            &connection,
            run_id,
            worker,
            now,
        )
        .await
        .map_err(|error| error.to_string())?;
    assert!(matches!(outcome, MintOutcome::Refused(_)), "{outcome:?}");
    let repository = mint_repository(&db, repository_id).await?;
    assert!(repository.minted_token_refused_at.is_some());
    assert!(token_rows(&db).await?.is_empty());

    // Once GitLab makes one, the refusal is cleared.
    *fake
        .gitlab_access_token_refusal
        .lock()
        .unwrap_or_else(PoisonError::into_inner) = None;
    minted(
        tokens
            .mint_for_run(&repository, &connection, run_id, worker, now)
            .await
            .map_err(|error| error.to_string())?,
    )?;
    assert!(mint_repository(&db, repository_id)
        .await?
        .minted_token_refused_at
        .is_none());

    // A connection whose own token GitLab refuses is no refusal of the repository: the
    // caller marks the connection.
    sqlx::query(r#"UPDATE "CodeRepository" SET "mintedTokenRefusedAt" = NULL WHERE "_id" = $1"#)
        .bind(repository_id)
        .execute(&db.pool)
        .await?;
    let mut refused = connection.clone();
    refused.credentials = Some(json!({"token": "glpat-revoked", "username": "ada"}).to_string());
    let outcome = tokens
        .mint_for_run(
            &mint_repository(&db, repository_id).await?,
            &refused,
            run_id,
            worker,
            now,
        )
        .await;
    assert!(matches!(outcome, Err(MintError::CredentialRefused(_))));
    assert!(mint_repository(&db, repository_id)
        .await?
        .minted_token_refused_at
        .is_none());
    Ok(())
}

#[tokio::test]
async fn a_token_that_could_not_be_recorded_is_revoked_at_once_and_never_handed_out() -> TestResult
{
    let mut hooks = PgHookRegistry::new();
    hooks.register(MINTED_TOKEN_TABLE, Arc::new(RefusedCreates))?;
    let Some(db) = Db::fresh(hooks).await? else {
        return Ok(());
    };
    db.add_project(PROJECT, None).await?;
    let fake = FakeGit::default();
    let base = fake.serve().await?;
    let gitlab = connection(&db, PROJECT, "GitLab", &base, true).await?;
    let repository_id = repository(&db, PROJECT, "GitLab", Some(gitlab), None).await?;
    let (run_id, worker) = run(&db, "Running").await?;
    let tokens = MintedTokens::new(db.service.clone(), Arc::new(UnguardedTransportForTests));
    let connection = read_connection(&db.service, PROJECT, gitlab)
        .await?
        .ok_or("the connection is there")?;

    let outcome = tokens
        .mint_for_run(
            &mint_repository(&db, repository_id).await?,
            &connection,
            run_id,
            worker,
            Utc::now(),
        )
        .await;
    assert!(matches!(outcome, Err(MintError::Database(_))));
    assert_eq!(
        revocations(&fake.asked()),
        vec!["/api/v4/projects/101/access_tokens/77".to_string()]
    );
    Ok(())
}

#[tokio::test]
async fn the_sweep_marks_ended_tokens_and_asks_gitlab_again_only_minutes_later() -> TestResult {
    let Some(db) = Db::fresh(PgHookRegistry::new()).await? else {
        return Ok(());
    };
    db.add_project(PROJECT, None).await?;
    let fake = FakeGit::default();
    let base = fake.serve().await?;
    let gitlab = connection(&db, PROJECT, "GitLab", &base, true).await?;
    let repository_id = repository(&db, PROJECT, "GitLab", Some(gitlab), None).await?;
    let (running, worker) = run(&db, "Running").await?;
    let tokens = MintedTokens::new(db.service.clone(), Arc::new(UnguardedTransportForTests));
    let now = Utc::now();
    let tomorrow = now + Duration::days(1);

    // Ended on its own: marked revoked at its expiry, GitLab not asked.
    let expired = add_token(
        &db,
        Some(running),
        worker,
        repository_id,
        Some(gitlab),
        "11",
        now - Duration::hours(1),
    )
    .await?;
    // Its connection is gone: nothing to revoke it with.
    let orphaned = add_token(&db, None, worker, repository_id, None, "12", tomorrow).await?;
    // Handed to a worker that no longer holds the run: revoked.
    let moved = add_token(
        &db,
        Some(running),
        Uuid::new_v4(),
        repository_id,
        Some(gitlab),
        "13",
        tomorrow,
    )
    .await?;
    // Still needed: left alone.
    let needed = add_token(
        &db,
        Some(running),
        worker,
        repository_id,
        Some(gitlab),
        "14",
        tomorrow,
    )
    .await?;

    assert_eq!(tokens.revoke_ended(now).await, 2);
    assert_eq!(
        revocations(&fake.asked()),
        vec!["/api/v4/projects/101/access_tokens/13".to_string()]
    );
    let by_id = |rows: &[Map<String, Value>], id: Uuid| {
        rows.iter()
            .find(|row| row["_id"] == id.to_string())
            .cloned()
            .unwrap_or_default()
    };
    let rows = token_rows(&db).await?;
    assert!(!by_id(&rows, expired)["revokedAt"].is_null());
    assert!(!by_id(&rows, moved)["revokedAt"].is_null());
    assert!(by_id(&rows, needed)["revokedAt"].is_null());
    let orphan = by_id(&rows, orphaned);
    assert!(orphan["revokedAt"].is_null());
    assert!(!orphan["revocationAttemptedAt"].is_null());
    assert!(orphan["revocationError"]
        .as_str()
        .is_some_and(|error| error.contains("Its connection is gone")));

    // GitLab refuses to revoke: the token is marked as tried, not revoked, and asked
    // about again only once the retry wait has passed.
    sqlx::query(r#"UPDATE "AIRun" SET "status" = 'Error' WHERE "_id" = $1"#)
        .bind(running)
        .execute(&db.pool)
        .await?;
    *fake
        .is_revoking_refused
        .lock()
        .unwrap_or_else(PoisonError::into_inner) = true;
    assert_eq!(tokens.revoke_ended(now).await, 0);
    let rows = token_rows(&db).await?;
    let refused = by_id(&rows, needed);
    assert!(refused["revokedAt"].is_null());
    assert!(!refused["revocationAttemptedAt"].is_null());
    assert!(!refused["revocationError"].is_null());
    let asked_before = revocations(&fake.asked()).len();
    assert_eq!(tokens.revoke_ended(now + Duration::minutes(1)).await, 0);
    assert_eq!(revocations(&fake.asked()).len(), asked_before);

    *fake
        .is_revoking_refused
        .lock()
        .unwrap_or_else(PoisonError::into_inner) = false;
    assert_eq!(tokens.revoke_ended(now + Duration::minutes(6)).await, 1);
    let rows = token_rows(&db).await?;
    assert!(!by_id(&rows, needed)["revokedAt"].is_null());
    assert!(by_id(&rows, needed)["revocationError"].is_null());
    Ok(())
}
