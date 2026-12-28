//! `oneuptime rotate-encryption-secret` on rows that OneUptime changes or deletes meanwhile.

use ou_ops::encryption_secret::{rotate_database, ENCRYPTION_KEY_CHECK_TEXT, EXIT_RUN_AGAIN};
use ou_testkit::{execute_admin, until_a_statement_waits, TestPgDatabase};
use sqlx::PgPool;

use crate::common::{Terminal, TestResult};

type BoxError = Box<dyn std::error::Error>;

const OLD: &str = "11111111111111111111111111111111";
const NEW: &str = "22222222222222222222222222222222";

/// A database that holds a secret of each name, encrypted with [`OLD`].
async fn with_secrets(names: &[&str]) -> Result<Option<(TestPgDatabase, PgPool)>, BoxError> {
    let Some(db) = TestPgDatabase::create_empty().await? else {
        return Ok(None);
    };
    execute_admin(
        db.url(),
        r#"CREATE TABLE "InstanceEncryptionKeyCheck" ("_id" uuid PRIMARY KEY, "keyCheck" text, "rotationKeyCheck" text, "version" int);
           CREATE TABLE "MonitorSecret" ("_id" uuid PRIMARY KEY DEFAULT gen_random_uuid(), "name" text, "secretValue" text);"#,
    )
    .await?;
    let pool = db.connect().await?;
    for name in names {
        sqlx::query(r#"INSERT INTO "MonitorSecret" ("name", "secretValue") VALUES ($1, $2)"#)
            .bind(name)
            .bind(ou_crypto::encrypt(&format!("of {name}"), OLD))
            .execute(&pool)
            .await?;
    }
    Ok(Some((db, pool)))
}

/// What the new key alone reads: each secret by its name, and whether the database is marked as
/// encrypted with that key.
async fn read_with_the_new_key(pool: &PgPool) -> Result<(Vec<String>, bool), sqlx::Error> {
    let kept: Vec<(String, String)> =
        sqlx::query_as(r#"SELECT "name", "secretValue" FROM "MonitorSecret" ORDER BY "name""#)
            .fetch_all(pool)
            .await?;
    let read = kept.iter().map(|(name, value)| {
        let value = ou_crypto::decrypt_strict(value, NEW);
        format!("{name}: {}", value.as_deref().unwrap_or("not read"))
    });
    let mark: Option<String> =
        sqlx::query_scalar(r#"SELECT "keyCheck" FROM "InstanceEncryptionKeyCheck""#)
            .fetch_one(pool)
            .await?;
    let mark = mark.and_then(|mark| ou_crypto::decrypt_strict(&mark, NEW));
    Ok((
        read.collect(),
        mark.as_deref() == Some(ENCRYPTION_KEY_CHECK_TEXT),
    ))
}

#[tokio::test]
async fn a_row_that_changes_meanwhile_keeps_what_was_written() -> TestResult {
    let names = ["changed", "deleted", "left"];
    let Some((_db, pool)) = with_secrets(&names).await? else {
        return Ok(());
    };
    // OneUptime has changed one and deleted another when the rotation comes to them.
    let mut server = pool.begin().await?;
    sqlx::query(r#"UPDATE "MonitorSecret" SET "secretValue" = $1 WHERE "name" = 'changed'"#)
        .bind(ou_crypto::encrypt("written meanwhile", OLD))
        .execute(&mut *server)
        .await?;
    sqlx::query(r#"DELETE FROM "MonitorSecret" WHERE "name" = 'deleted'"#)
        .execute(&mut *server)
        .await?;

    let mut told = Terminal::default();
    let mut console = told.console();
    let (code, saved) = tokio::join!(
        rotate_database(&pool, NEW, Some(OLD), true, &mut console),
        async {
            until_a_statement_waits(&pool).await?;
            server.commit().await?;
            Ok::<_, BoxError>(())
        }
    );
    saved?;

    assert_eq!(code, 0, "{}{}", told.said(), told.warned());
    let kept = ["changed: written meanwhile", "left: of left"].map(String::from);
    assert_eq!(read_with_the_new_key(&pool).await?, (kept.to_vec(), true));
    Ok(())
}

/// A row that changes at every try is left as it is, and said. The database is not marked as
/// encrypted with the new key until a run finds nothing left.
#[tokio::test]
async fn a_row_that_changes_at_every_try_is_left_to_the_next_run() -> TestResult {
    let Some((db, pool)) = with_secrets(&["busy", "left"]).await? else {
        return Ok(());
    };
    // Each change of the rotation finds the row changed before it.
    execute_admin(
        db.url(),
        r#"CREATE FUNCTION changed_before() RETURNS trigger LANGUAGE plpgsql AS 'BEGIN RETURN NULL; END';
           CREATE TRIGGER changed_before BEFORE UPDATE ON "MonitorSecret" FOR EACH ROW
             WHEN (OLD."name" = 'busy') EXECUTE FUNCTION changed_before();"#,
    )
    .await?;
    let mut told = Terminal::default();
    let code = rotate_database(&pool, NEW, Some(OLD), true, &mut told.console()).await;
    let said = told.said();
    assert_eq!(code, EXIT_RUN_AGAIN, "{said}{}", told.warned());
    let left = "MonitorSecret: 1 value re-encrypted, 1 row changed while being re-encrypted, left for the next walk";
    assert!(said.contains(left), "{said}");
    let kept = ["busy: not read", "left: of left"].map(String::from);
    assert_eq!(read_with_the_new_key(&pool).await?, (kept.to_vec(), false));

    sqlx::query(r#"DROP TRIGGER changed_before ON "MonitorSecret""#)
        .execute(&pool)
        .await?;
    let mut told = Terminal::default();
    let code = rotate_database(&pool, NEW, Some(OLD), true, &mut told.console()).await;
    assert_eq!(code, 0, "{}{}", told.said(), told.warned());
    let kept = ["busy: of busy", "left: of left"].map(String::from);
    assert_eq!(read_with_the_new_key(&pool).await?, (kept.to_vec(), true));
    Ok(())
}

/// Legacy pre-repair rows that stored a ciphertext inside a `HashedString` JSON envelope rotate
/// cleanly under `rotate_database`, keeping the envelope shape while re-encrypting the inner
/// ciphertext with the new key (matching Node's `EncryptedColumnValue.mapCiphertexts`).
#[tokio::test]
async fn legacy_hashed_string_envelope_ciphertexts_rotate_to_the_new_key() -> TestResult {
    let Some((_db, pool)) = with_secrets(&["plain-row"]).await? else {
        return Ok(());
    };
    let wrapped_old = serde_json::json!({
        "_type": "HashedString",
        "value": ou_crypto::encrypt("wrapped-secret-value", OLD)
    })
    .to_string();
    let wrapped_plain = serde_json::json!({
        "_type": "HashedString",
        "value": "not-encrypted-yet"
    })
    .to_string();
    sqlx::query(r#"INSERT INTO "MonitorSecret" ("name", "secretValue") VALUES ($1, $2), ($3, $4)"#)
        .bind("wrapped-old")
        .bind(&wrapped_old)
        .bind("wrapped-plain")
        .bind(&wrapped_plain)
        .execute(&pool)
        .await?;

    let mut told = Terminal::default();
    let code = rotate_database(&pool, NEW, Some(OLD), true, &mut told.console()).await;
    assert_eq!(code, 0, "{}{}", told.said(), told.warned());
    assert!(
        told.said().contains("MonitorSecret: 2 values re-encrypted"),
        "{}",
        told.said()
    );

    let rotated_wrapped: String = sqlx::query_scalar(
        r#"SELECT "secretValue" FROM "MonitorSecret" WHERE "name" = 'wrapped-old'"#,
    )
    .fetch_one(&pool)
    .await?;
    let parsed: serde_json::Value = serde_json::from_str(&rotated_wrapped)?;
    assert_eq!(parsed["_type"], "HashedString");
    let inner = parsed["value"].as_str().ok_or("wrapped value")?;
    assert_eq!(
        ou_crypto::decrypt_strict(inner, NEW).as_deref(),
        Some("wrapped-secret-value")
    );
    assert_eq!(
        ou_crypto::read_stored_value(&rotated_wrapped, NEW, None).as_deref(),
        Some("wrapped-secret-value")
    );

    // Non-ciphertext HashedString envelope stays unchanged during rotation.
    let untouched: String = sqlx::query_scalar(
        r#"SELECT "secretValue" FROM "MonitorSecret" WHERE "name" = 'wrapped-plain'"#,
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(untouched, wrapped_plain);
    Ok(())
}
