//! Which runbook credentials their removal keeps, and what it says of them, on a database of the
//! test's own; and how a script names its old secrets afterwards.

use super::{remove_runbook_credentials, rewrite_legacy_secret_placeholders, KeptCredential};
use ou_crypto::encrypt;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::{BTreeMap, HashMap};
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const SECRET: &str = "the-secret-of-the-server";
/// What a value was encrypted with before the server's secret was changed.
const LOST_SECRET: &str = "a-secret-nobody-has-any-more";

async fn project(pool: &PgPool) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Acme', $2)"#,
    )
    .bind(id)
    .bind(format!("acme-{}", id.simple()))
    .execute(pool)
    .await?;
    Ok(id)
}

/// An SSH credential for `deploy@web.example.com`, with the columns that `held` names besides.
async fn ssh_credential(
    pool: &PgPool,
    project_id: Uuid,
    name: &str,
    held: &[(&str, String)],
) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "RunbookCredential"
           ("_id", "version", "projectId", "name", "credentialType", "sshHostname", "sshUsername")
           VALUES ($1, 1, $2, $3, 'SSH', 'web.example.com', 'deploy')"#,
    )
    .bind(id)
    .bind(project_id)
    .bind(name)
    .execute(pool)
    .await?;
    for (column, value) in held {
        set(pool, id, column, Some(value)).await?;
    }
    Ok(id)
}

async fn set(pool: &PgPool, id: Uuid, column: &str, value: Option<&str>) -> TestResult {
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"UPDATE "RunbookCredential" SET "{column}" = $2 WHERE "_id" = $1"#
    )))
    .bind(id)
    .bind(value)
    .execute(pool)
    .await?;
    Ok(())
}

/// A runbook with one step of `kind` for each of `credential_ids`.
async fn runbook(
    pool: &PgPool,
    project_id: Uuid,
    name: &str,
    kind: &str,
    credential_ids: &[Uuid],
) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    let steps: Vec<Value> = credential_ids
        .iter()
        .map(|credential_id| {
            json!({
                "id": credential_id.to_string(),
                "type": kind,
                "config": {"credentialId": credential_id.to_string(), "command": "uptime"},
            })
        })
        .collect();
    sqlx::query(
        r#"INSERT INTO "Runbook" ("_id", "version", "projectId", "name", "slug", "steps")
           VALUES ($1, 1, $2, $3, $4, $5)"#,
    )
    .bind(id)
    .bind(project_id)
    .bind(name)
    .bind(format!("runbook-{}", id.simple()))
    .bind(Value::Array(steps))
    .execute(pool)
    .await?;
    Ok(id)
}

/// What the first step of a runbook is set to.
async fn first_step(pool: &PgPool, runbook_id: Uuid) -> TestResult<Value> {
    Ok(
        sqlx::query_scalar(r#"SELECT "steps"->0->'config' FROM "Runbook" WHERE "_id" = $1"#)
            .bind(runbook_id)
            .fetch_one(pool)
            .await?,
    )
}

async fn credentials(pool: &PgPool) -> TestResult<Vec<String>> {
    Ok(
        sqlx::query_scalar(r#"SELECT "name" FROM "RunbookCredential" ORDER BY "name""#)
            .fetch_all(pool)
            .await?,
    )
}

/// Refuses `operation` on the rows of `table` that `condition` holds for, with `code`.
async fn refuse(
    pool: &PgPool,
    operation: &str,
    table: &str,
    condition: &str,
    code: &str,
) -> TestResult {
    for statement in [
        format!(
            "CREATE OR REPLACE FUNCTION refuse_it() RETURNS trigger LANGUAGE plpgsql AS $$ \
             BEGIN RAISE EXCEPTION 'this is refused' USING ERRCODE = '{code}'; END; $$"
        ),
        format!(
            "CREATE TRIGGER refuse_it BEFORE {operation} ON \"{table}\" \
             FOR EACH ROW WHEN ({condition}) EXECUTE FUNCTION refuse_it()"
        ),
    ] {
        sqlx::query(sqlx::AssertSqlSafe(statement))
            .execute(pool)
            .await?;
    }
    Ok(())
}

async fn refuse_no_more(pool: &PgPool, table: &str) -> TestResult {
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "DROP TRIGGER refuse_it ON \"{table}\""
    )))
    .execute(pool)
    .await?;
    Ok(())
}

/// The credentials kept, by name: the runbooks that name each, and why it is kept.
fn by_name(kept: Vec<KeptCredential>) -> BTreeMap<String, (Vec<Uuid>, String)> {
    kept.into_iter()
        .map(|credential| (credential.name, (credential.runbook_ids, credential.why)))
        .collect()
}

#[test]
fn a_script_names_its_old_secrets_as_variables_with_blanks_in_the_braces_too() {
    let names = [("API_TOKEN", "API_TOKEN"), ("db password", "db_password")];
    let names: HashMap<String, String> = names
        .map(|(old, new)| (old.to_string(), new.to_string()))
        .into();
    let other = "{{ runbookSecrets.gone }} {{runbookSecrets.}} {{ inputs.db password }}";
    for (written, anew) in [
        (
            "curl -H 'token: {{runbookSecrets.API_TOKEN}}' https://api.example.com",
            "curl -H 'token: {{global.variables.API_TOKEN}}' https://api.example.com",
        ),
        (
            "login {{ runbookSecrets.API_TOKEN }} {{\trunbookSecrets. db password }}!",
            "login {{global.variables.API_TOKEN}} {{global.variables.db_password}}!",
        ),
        // A secret the project does not have, and what names none.
        (other, other),
    ] {
        assert_eq!(rewrite_legacy_secret_placeholders(written, &names), anew);
    }
}

#[tokio::test]
async fn a_credential_that_could_not_be_moved_is_kept_and_named_with_the_reason() -> TestResult {
    crate::test_logged();
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let project_id = project(&pool).await?;
    let ssh = |name: &'static str, held: Vec<(&'static str, String)>| {
        let pool = pool.clone();
        async move { ssh_credential(&pool, project_id, name, &held).await }
    };
    let password = || ("sshPassword", encrypt("a-password", SECRET));

    let web = ssh("Web", vec![password()]).await?;
    let restarted = runbook(&pool, project_id, "Restart web", "SSH", &[web]).await?;
    // Nobody signs in with these two: they go, as before.
    ssh("Unused", vec![password()]).await?;
    let deleted = ssh("Deleted", vec![password()]).await?;
    sqlx::query(r#"UPDATE "RunbookCredential" SET "deletedAt" = now() WHERE "_id" = $1"#)
        .bind(deleted)
        .execute(&pool)
        .await?;
    runbook(&pool, project_id, "Of a deleted one", "SSH", &[deleted]).await?;

    let lost_key = ("sshPrivateKey", encrypt("a-key", LOST_SECRET));
    let key = ("sshPrivateKey", encrypt("a-key", SECRET));
    let lost_passphrase = ("sshPassphrase", encrypt("a-passphrase", LOST_SECRET));
    let no_host = ssh("No host", vec![password()]).await?;
    set(&pool, no_host, "sshHostname", None).await?;
    let cluster = ssh("Cluster", vec![password()]).await?;
    set(&pool, cluster, "credentialType", Some("Kubernetes")).await?;
    let mut expected = BTreeMap::new();
    for (name, id, kind, why) in [
        (
            "Lost key",
            ssh("Lost key", vec![lost_key, password()]).await?,
            "SSH",
            "its private key could not be decrypted with the server's encryption secret",
        ),
        (
            "Lost passphrase",
            ssh("Lost passphrase", vec![key, lost_passphrase]).await?,
            "SSH",
            "the passphrase of its key could not be decrypted with the server's encryption secret",
        ),
        (
            "Empty",
            ssh("Empty", Vec::new()).await?,
            "SSH",
            "it has neither a private key nor a password",
        ),
        (
            "No host",
            no_host,
            "SSH",
            "it has no host or no username to sign in with",
        ),
        (
            "Cluster",
            cluster,
            "Kubernetes",
            "it has no address of an API server or no token",
        ),
        (
            "Other kind",
            ssh("Other kind", vec![password()]).await?,
            "Kubernetes",
            "a step of another kind than it is for names it",
        ),
    ] {
        let named_by = runbook(&pool, project_id, name, kind, &[id]).await?;
        expected.insert(name.to_string(), (vec![named_by], why.to_string()));
    }

    let kept = remove_runbook_credentials(&pool, SECRET, None).await?;
    let names: Vec<String> = expected.keys().cloned().collect();
    assert_eq!(credentials(&pool).await?, names);
    for (named_by, _) in expected.values() {
        let step = first_step(&pool, named_by[0]).await?;
        assert!(step["credentialId"].is_string(), "{step}");
    }
    assert_eq!(by_name(kept), expected);
    let moved = first_step(&pool, restarted).await?;
    assert_eq!(moved["signIn"], "{{global.variables.Web-ssh-password}}");
    assert_eq!(moved.get("credentialId"), None);
    Ok(())
}

#[tokio::test]
async fn a_credential_is_kept_until_every_runbook_that_names_it_is_saved() -> TestResult {
    crate::test_logged();
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let project_id = project(&pool).await?;
    let password = [("sshPassword", encrypt("a-password", SECRET))];
    let web = ssh_credential(&pool, project_id, "Web", &password).await?;
    let db = ssh_credential(&pool, project_id, "Database", &password).await?;
    let saved = runbook(&pool, project_id, "Saved", "SSH", &[web, db]).await?;
    let locked = runbook(&pool, project_id, "Locked", "SSH", &[web]).await?;
    refuse(
        &pool,
        "UPDATE",
        "Runbook",
        "OLD.\"name\" = 'Locked'",
        "P0001",
    )
    .await?;

    let kept = by_name(remove_runbook_credentials(&pool, SECRET, None).await?);
    assert_eq!(credentials(&pool).await?, ["Web"]);
    let (runbook_ids, why) = kept.get("Web").ok_or("Web is not named")?;
    assert_eq!(runbook_ids, &[locked]);
    assert!(
        why.contains(&format!("runbook {locked} could not be saved")) && why.contains("refused"),
        "{why}"
    );
    assert_eq!(
        first_step(&pool, saved).await?["signIn"],
        "{{global.variables.Web-ssh-password}}"
    );
    assert_eq!(
        first_step(&pool, locked).await?["credentialId"],
        web.to_string()
    );

    // Nothing is lost by it: once the runbook can be saved, the credential is moved.
    refuse_no_more(&pool, "Runbook").await?;
    let kept = remove_runbook_credentials(&pool, SECRET, None).await?;
    assert!(kept.is_empty(), "{kept:?}");
    assert!(credentials(&pool).await?.is_empty());
    assert_eq!(
        first_step(&pool, locked).await?["signIn"],
        "{{global.variables.Web-ssh-password}}"
    );
    Ok(())
}

#[tokio::test]
async fn a_credential_whose_variable_cannot_be_saved_is_kept() -> TestResult {
    crate::test_logged();
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let project_id = project(&pool).await?;
    let password = [("sshPassword", encrypt("a-password", SECRET))];
    let web = ssh_credential(&pool, project_id, "Web", &password).await?;
    let runbook_id = runbook(&pool, project_id, "Restart web", "SSH", &[web]).await?;

    refuse(&pool, "INSERT", "RunbookVariable", "true", "P0001").await?;
    let kept = by_name(remove_runbook_credentials(&pool, SECRET, None).await?);
    let (runbook_ids, why) = kept.get("Web").ok_or("Web is not named")?;
    assert_eq!(runbook_ids, &[runbook_id]);
    assert!(
        why.starts_with("the variable for it could not be saved") && why.contains("refused"),
        "{why}"
    );
    assert_eq!(credentials(&pool).await?, ["Web"]);

    // A database that is only too busy just then stops the upgrade instead, which goes on from
    // here when it is started again.
    refuse_no_more(&pool, "RunbookVariable").await?;
    refuse(&pool, "INSERT", "RunbookVariable", "true", "57014").await?;
    let stopped = remove_runbook_credentials(&pool, SECRET, None).await;
    assert!(
        stopped.is_err_and(|why| why.contains(&web.to_string())),
        "the upgrade has to stop"
    );
    assert_eq!(credentials(&pool).await?, ["Web"]);
    refuse_no_more(&pool, "RunbookVariable").await?;
    assert!(remove_runbook_credentials(&pool, SECRET, None)
        .await?
        .is_empty());
    assert!(credentials(&pool).await?.is_empty());
    assert_eq!(
        first_step(&pool, runbook_id).await?["signIn"],
        "{{global.variables.Web-ssh-password}}"
    );
    Ok(())
}
