//! `oneuptime rotate-encryption-secret` on rows that OneUptime changes or deletes meanwhile.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use ou_ops::encryption_secret::{
    adopt_encryption_secret, rotate_database, ENCRYPTION_KEY_CHECK_TEXT, EXIT_RUN_AGAIN,
    OWN_ENCRYPTED_COLUMNS, PENDING_REHASH_TABLE,
};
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

/// Regression for #21803: if a count query fails during the dry run or post-rotation rehash
/// check (e.g. a lock timeout on `"User"`), `rotate_database` must fail with exit code 1 and
/// never report that every credential has been hashed again.
#[tokio::test]
async fn failing_rehash_count_query_exits_nonzero_and_never_claims_complete() -> TestResult {
    let Some(db) = TestPgDatabase::create_empty().await? else {
        return Ok(());
    };
    let user_id = "11111111-1111-4111-8111-111111111111";
    let old_hash = "a".repeat(64);
    execute_admin(
        db.url(),
        &format!(
            r#"CREATE TABLE "InstanceEncryptionKeyCheck" ("_id" uuid PRIMARY KEY, "keyCheck" text, "rotationKeyCheck" text, "version" int);
               CREATE TABLE "{PENDING_REHASH_TABLE}" ("credentialTable" text, "credentialColumn" text, "credentialId" uuid, "version" int);
               CREATE TABLE "User" ("_id" uuid PRIMARY KEY, "password" text, "deletedAt" timestamptz);"#
        ),
    )
    .await?;
    let pool = db.connect().await?;
    sqlx::query(r#"INSERT INTO "User" ("_id", "password") VALUES ($1::uuid, $2)"#)
        .bind(user_id)
        .bind(&old_hash)
        .execute(&pool)
        .await?;

    // Apply rotation once so rotationKeyCheck & EncryptionSecretPendingRehash are recorded.
    let mut initial = Terminal::default();
    let init_code = rotate_database(&pool, NEW, Some(OLD), true, &mut initial.console()).await;
    assert_eq!(init_code, 0, "{}{}", initial.said(), initial.warned());
    assert!(
        initial.said().contains("1 password (User.password)"),
        "{}",
        initial.said()
    );

    // Hold ACCESS EXCLUSIVE on "User" from another session while the database enforces a short
    // lock_timeout so the count query against "User" fails.
    let mut blocker = pool.begin().await?;
    sqlx::query(r#"LOCK TABLE "User" IN ACCESS EXCLUSIVE MODE"#)
        .execute(&mut *blocker)
        .await?;

    let check_pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(2)
        .after_connect(|conn, _meta| {
            Box::pin(async move {
                sqlx::query("SET lock_timeout = '100ms'")
                    .execute(conn)
                    .await?;
                Ok(())
            })
        })
        .connect(db.url())
        .await?;

    let mut dry = Terminal::default();
    let dry_code = rotate_database(&check_pool, NEW, Some(OLD), false, &mut dry.console()).await;
    assert_eq!(
        dry_code,
        1,
        "dry run must fail when User count times out: said={} warned={}",
        dry.said(),
        dry.warned()
    );
    assert!(
        !dry.said().contains("Every one has been hashed again"),
        "must not claim completion on failed count: {}",
        dry.said()
    );
    assert!(
        !dry.said()
            .contains("ENCRYPTION_SECRET_PREVIOUS can be taken out"),
        "must not advise removing ENCRYPTION_SECRET_PREVIOUS on failed count: {}",
        dry.said()
    );
    assert!(
        dry.warned().contains("User.password"),
        "warning should identify failing column: {}",
        dry.warned()
    );

    let mut apply_again = Terminal::default();
    let apply_code = rotate_database(
        &check_pool,
        NEW,
        Some(OLD),
        true,
        &mut apply_again.console(),
    )
    .await;
    assert_eq!(
        apply_code,
        1,
        "post-rotation check must fail when User count times out: said={} warned={}",
        apply_again.said(),
        apply_again.warned()
    );
    assert!(
        !apply_again
            .said()
            .contains("Every one has been hashed again"),
        "must not claim completion on failed post-apply count: {}",
        apply_again.said()
    );

    blocker.rollback().await?;
    check_pool.close().await;
    Ok(())
}

/// Regression for #21804: `rotate_database` counts and re-seals encrypted rows in the server's
/// own text-keyed tables (`ou_kept_values` and `ou_copied_values`) while leaving plaintext entries
/// untouched, and `adopt_encryption_secret` scans them without failing on non-UUID keys.
#[tokio::test]
async fn rotate_and_adopt_re_seal_ou_kept_values_and_ou_copied_values() -> TestResult {
    let Some(db) = TestPgDatabase::create_empty().await? else {
        return Ok(());
    };
    execute_admin(
        db.url(),
        r#"CREATE TABLE "InstanceEncryptionKeyCheck" ("_id" uuid PRIMARY KEY, "keyCheck" text, "rotationKeyCheck" text, "version" int);
           CREATE TABLE "ou_kept_values" ("key" text PRIMARY KEY, "value" text NOT NULL, "expires_at" timestamptz NOT NULL);
           CREATE TABLE "ou_copied_values" ("key" text PRIMARY KEY, "value" text NOT NULL, "expires_at" timestamptz NOT NULL);"#,
    )
    .await?;
    let pool = db.connect().await?;

    let webhooks_json = r#"[{"id":"wh-1","url":"https://agent.example/hook","secret":"s3cr3t"}]"#;
    let sealed_webhooks = ou_crypto::encrypt(webhooks_json, OLD);
    let sealed_left = ou_crypto::encrypt(r#"[["k","v",60.0]]"#, OLD);
    sqlx::query(
        r#"INSERT INTO "ou_kept_values" ("key", "value", "expires_at") VALUES
             ('mcp-agent-event-webhooks-proj1', $1, now() + interval '90 days'),
             ('plain-namespace:item', 'plain-value', now() + interval '1 day')"#,
    )
    .bind(&sealed_webhooks)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "ou_copied_values" ("key", "value", "expires_at") VALUES
             ('left:0', $1, now() + interval '1 day'),
             ('copied:count', '42', now() + interval '1 day')"#,
    )
    .bind(&sealed_left)
    .execute(&pool)
    .await?;

    // Dry run counts only sealed rows (1 in ou_kept_values, 1 in ou_copied_values).
    let mut dry = Terminal::default();
    let dry_code = rotate_database(&pool, NEW, Some(OLD), false, &mut dry.console()).await;
    assert_eq!(dry_code, 0, "{}{}", dry.said(), dry.warned());
    assert!(
        dry.said()
            .contains("ou_kept_values: 1 rows with encrypted columns"),
        "{}",
        dry.said()
    );
    assert!(
        dry.said()
            .contains("ou_copied_values: 1 rows with encrypted columns"),
        "{}",
        dry.said()
    );

    // Apply re-seals both tables under NEW and leaves plaintext rows untouched.
    let mut applied = Terminal::default();
    let apply_code = rotate_database(&pool, NEW, Some(OLD), true, &mut applied.console()).await;
    assert_eq!(apply_code, 0, "{}{}", applied.said(), applied.warned());
    assert!(
        applied
            .said()
            .contains("ou_kept_values: 1 value re-encrypted"),
        "{}",
        applied.said()
    );
    assert!(
        applied
            .said()
            .contains("ou_copied_values: 1 value re-encrypted"),
        "{}",
        applied.said()
    );

    let rotated_webhooks: String = sqlx::query_scalar(
        r#"SELECT "value" FROM "ou_kept_values" WHERE "key" = 'mcp-agent-event-webhooks-proj1'"#,
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        ou_crypto::decrypt_strict(&rotated_webhooks, NEW).as_deref(),
        Some(webhooks_json)
    );
    assert_eq!(ou_crypto::decrypt_strict(&rotated_webhooks, OLD), None);

    let plain_kept: String = sqlx::query_scalar(
        r#"SELECT "value" FROM "ou_kept_values" WHERE "key" = 'plain-namespace:item'"#,
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(plain_kept, "plain-value");

    let rotated_left: String =
        sqlx::query_scalar(r#"SELECT "value" FROM "ou_copied_values" WHERE "key" = 'left:0'"#)
            .fetch_one(&pool)
            .await?;
    assert_eq!(
        ou_crypto::decrypt_strict(&rotated_left, NEW).as_deref(),
        Some(r#"[["k","v",60.0]]"#)
    );

    // adopt_encryption_secret also scans text-PK own tables without failing on non-UUID keys,
    // and reports values sealed with an unknown key as undecryptable.
    let adopt = adopt_encryption_secret(&pool, OLD, None, false, None)
        .await
        .map_err(|err| format!("adopt failed: {err}"))?;
    let tables: BTreeSet<&str> = adopt
        .undecryptable
        .iter()
        .map(|c| c.table.as_str())
        .collect();
    assert!(
        tables.contains("ou_kept_values"),
        "{:?}",
        adopt.undecryptable
    );
    assert!(
        tables.contains("ou_copied_values"),
        "{:?}",
        adopt.undecryptable
    );
    Ok(())
}

/// Guard for #21804: every server-own (`ou_*`) table written from a production Rust source file
/// that uses `ou_crypto` or `Seal` must either be rotated by `OWN_ENCRYPTED_COLUMNS` or listed
/// below with why it holds no long-lived encrypted values.
#[test]
fn every_own_table_with_sealed_values_is_rotated_or_listed() -> TestResult {
    const UNSEALED_COMPANION_TABLES: &[(&str, &str)] = &[
        (
            "ou_kept_members",
            "stores unsealed set membership keys beside ou_kept_values in kept_values.rs",
        ),
        (
            "ou_presented_keys",
            "stores hashes keyed by the presented keys themselves, which a change of \
             ENCRYPTION_SECRET leaves as they are, in presented_keys.rs",
        ),
    ];

    fn collect_rs_files(dir: &Path, out: &mut Vec<std::path::PathBuf>) -> std::io::Result<()> {
        if !dir.is_dir() {
            return Ok(());
        }
        for entry in fs::read_dir(dir)? {
            let path = entry?.path();
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if path.is_dir() {
                if name == "tests" || name == "target" {
                    continue;
                }
                collect_rs_files(&path, out)?;
            } else if name.ends_with(".rs") && !name.ends_with("_tests.rs") && name != "tests.rs" {
                out.push(path);
            }
        }
        Ok(())
    }

    fn extract_written_ou_tables(prod: &str) -> BTreeSet<String> {
        let mut tables = BTreeSet::new();
        for keyword in ["INSERT INTO ", "UPDATE "] {
            for rest in prod.split(keyword).skip(1) {
                let trimmed = rest.trim_start();
                let trimmed = trimmed.strip_prefix("public.").unwrap_or(trimmed);
                let name_start = trimmed.trim_start_matches('"');
                if !name_start.starts_with("ou_") {
                    continue;
                }
                let table: String = name_start
                    .chars()
                    .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                    .collect();
                if table.len() > 3 {
                    tables.insert(table);
                }
            }
        }
        tables
    }

    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let repo_root = manifest_dir.join("../../..");
    let mut files = Vec::new();
    collect_rs_files(&repo_root.join("rust/crates"), &mut files)?;
    collect_rs_files(&repo_root.join("ee/Rust"), &mut files)?;

    let rotated: BTreeSet<&str> = OWN_ENCRYPTED_COLUMNS
        .iter()
        .map(|spec| spec.table)
        .collect();
    let companion: BTreeSet<&str> = UNSEALED_COMPANION_TABLES.iter().map(|(t, _)| *t).collect();

    let mut uncovered: Vec<(String, String)> = Vec::new();
    let mut seen_tables: BTreeSet<String> = BTreeSet::new();
    for file in files {
        let rel = file
            .strip_prefix(&repo_root)
            .unwrap_or(&file)
            .to_string_lossy()
            .into_owned();
        if rel.starts_with("rust/crates/ou-ops/") {
            continue;
        }
        let source = fs::read_to_string(&file)?;
        let prod = source.split("#[cfg(test)]").next().unwrap_or(&source);
        let uses_encryption = prod.contains("ou_crypto")
            || prod.contains("Seal")
            || prod.contains("seal.close")
            || prod.contains(".sealing(");
        if !uses_encryption {
            continue;
        }
        for table in extract_written_ou_tables(prod) {
            seen_tables.insert(table.clone());
            if !rotated.contains(table.as_str()) && !companion.contains(table.as_str()) {
                uncovered.push((rel.clone(), table));
            }
        }
    }

    assert!(
        uncovered.is_empty(),
        "Server-own ou_* tables written alongside encryption/Seal but not rotated in OWN_ENCRYPTED_COLUMNS: {uncovered:#?}"
    );
    for spec in OWN_ENCRYPTED_COLUMNS {
        assert!(
            seen_tables.contains(spec.table),
            "OWN_ENCRYPTED_COLUMNS entry {} was not found in production sources",
            spec.table
        );
    }
    Ok(())
}
