//! What one action changes of an account, in the tables both releases share: the columns and
//! rows it is about, and nothing else.

use super::{auth, pool, sessions_ended, Announced, TestResult};
use ou_auth::router::IdentityStore;
use ou_domain_core::pg_store::PgCoreStore;
use ou_domain_core::{
    AccountChange, BackupCodeSet, UserRecord, UserStore, UserTotpAuthenticator,
    UserWebAuthnCredential,
};
use ou_testkit::or_skip;
use serde_json::Value;
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

/// 2026-01-01T00:00:00Z.
const MADE_MS: i64 = 1_767_225_600_000;

/// 2100-01-01T00:00:00Z.
const FAR_MS: i64 = 4_102_444_800_000;

/// Where an account's rows are, and the column that says whose they are.
const TABLES: [(&str, &str); 6] = [
    ("User", "_id"),
    ("UserTotpAuth", "userId"),
    ("UserWebAuthn", "userId"),
    ("UserTwoFactorBackupCode", "userId"),
    ("UserSession", "userId"),
    ("UserProjectSsoConsent", "userId"),
];

/// An account with everything one can hold.
struct Account {
    id: String,
    /// An authenticator app that has shown no code yet.
    new_app: String,
    session: String,
}

impl Account {
    async fn new(store: &PgCoreStore, pool: &PgPool) -> Result<Self, Box<dyn std::error::Error>> {
        let id = Uuid::new_v4().to_string();
        let new_app = Uuid::new_v4().to_string();
        let app = |id: &str, name: &str, is_verified: bool| UserTotpAuthenticator {
            id: id.to_string(),
            name: name.to_string(),
            secret: "JBSWY3DPEHPK3PXP".to_string(),
            is_verified,
        };
        let mut user = UserRecord::new(&id, format!("{id}@acme.test"), "Olive Owner");
        user.timezone = Some("Europe/London".to_string());
        user.company_name = Some("Acme".to_string());
        user.is_master_admin = true;
        user.password_hash = Some("old-hash".to_string());
        user.password_salt = Some("old-salt".to_string());
        user.is_password_generated = true;
        user.enable_two_factor_auth = true;
        user.pending_webauthn_challenge = Some("a-challenge".to_string());
        user.reset_password_token_hash = Some("a-reset-link".to_string());
        user.reset_password_expires_at_ms = Some(FAR_MS);
        user.magic_link_token_hash = Some("a-sign-in-link".to_string());
        user.magic_link_expires_at_ms = Some(FAR_MS);
        user.profile_picture_bytes = Some(vec![0x89, 0x50]);
        user.profile_picture_mime = Some("image/png".to_string());
        user.totp_authenticators = vec![
            app(&Uuid::new_v4().to_string(), "Phone", true),
            app(&new_app, "Tablet", false),
        ];
        user.webauthn_credentials = vec![UserWebAuthnCredential {
            id: Uuid::new_v4().to_string(),
            name: "Laptop".to_string(),
            created_at_ms: MADE_MS,
            // No two accounts have one key.
            credential_id: id.clone(),
            public_key: "cHVibGlj".to_string(),
            counter: 3,
            is_passkey: Some(true),
            transports: vec!["internal".to_string()],
            is_verified: true,
        }];
        user.backup_code_hashes = vec!["unused".to_string(), "spent".to_string()];
        user.backup_codes_generated_at_ms = Some(MADE_MS);
        store.upsert_user(user).await?;
        assert!(store.consume_backup_code(&id, "spent").await?);
        sqlx::query(
            r#"UPDATE "User" SET "newUnverifiedTemporaryEmail" = 'new@acme.test',
                 "newUnverifiedTemporaryEmailExpires" = now() + interval '1 day'
               WHERE "_id" = $1"#,
        )
        .bind(Uuid::parse_str(&id)?)
        .execute(pool)
        .await?;
        // They let a project's single sign-on sign them in, and were emailed a link that asks for
        // another of its providers: a deleted row until it is answered.
        sqlx::query(
            r#"WITH p AS (INSERT INTO "Project" ("_id", "version", "name", "slug")
                          VALUES (gen_random_uuid(), 1, 'Acme', $1::text) RETURNING "_id")
               INSERT INTO "UserProjectSsoConsent" ("_id", "version", "projectId", "userId", "deletedAt")
               SELECT gen_random_uuid(), 1, p."_id", $1::uuid, asked
               FROM p, unnest(ARRAY[NULL, now()]) AS asked"#,
        )
        .bind(&id)
        .execute(pool)
        .await?;
        let session = auth(pool).create_session(&id, true, None, None).await?;
        Ok(Self {
            id,
            new_app,
            session: session.id,
        })
    }

    /// Its rows, table by table, without what every write moves on.
    async fn rows(&self, pool: &PgPool) -> Result<Vec<Vec<Value>>, Box<dyn std::error::Error>> {
        let mut tables = Vec::new();
        for (table, owner) in TABLES {
            let rows = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                r#"SELECT to_jsonb(r) - 'version' - 'updatedAt' FROM "{table}" r
                   WHERE r."{owner}" = $1 ORDER BY r."_id""#
            )));
            let id = Uuid::parse_str(&self.id)?;
            tables.push(rows.bind(id).fetch_all(pool).await?);
        }
        Ok(tables)
    }
}

/// What differs between two readings of an account: the columns that changed, and how many
/// rows a table had and has when some came or went.
fn differences(before: &[Vec<Value>], after: &[Vec<Value>]) -> Vec<String> {
    let mut found = Vec::new();
    for (((table, _), before), after) in TABLES.iter().zip(before).zip(after) {
        let ids = |rows: &[Value]| {
            rows.iter()
                .map(|row| row["_id"].clone())
                .collect::<Vec<_>>()
        };
        if ids(before) != ids(after) {
            found.push(format!("{table} {} -> {}", before.len(), after.len()));
            continue;
        }
        for (before, after) in before.iter().zip(after) {
            let columns = before.as_object().into_iter().flatten();
            let changed = columns.filter(|(column, value)| after[column.as_str()] != **value);
            found.extend(changed.map(|(column, _)| format!("{table}.{column}")));
        }
    }
    found.sort_unstable();
    found
}

#[tokio::test]
async fn a_change_of_an_account_writes_what_it_is_about_and_nothing_else() -> TestResult {
    let (_db, pool) = or_skip!(pool().await?);
    let store = PgCoreStore::new(pool.clone());
    let password = [
        "User.isPasswordGenerated",
        "User.magicLinkExpires",
        "User.magicLinkToken",
        "User.newUnverifiedTemporaryEmail",
        "User.newUnverifiedTemporaryEmailExpires",
        "User.password",
        "User.passwordSalt",
        "User.resetPasswordExpires",
        "User.resetPasswordToken",
    ];
    let link = ["User.resetPasswordExpires", "User.resetPasswordToken"];
    let every_second_step = [
        "UserTotpAuth 2 -> 0",
        "UserTwoFactorBackupCode 2 -> 0",
        "UserWebAuthn 1 -> 0",
    ];
    let every_session = [
        "UserSession.isRevoked",
        "UserSession.revokedAt",
        "UserSession.revokedReason",
    ];
    let hashes = ["first", "second", "third"].map(str::to_string);
    let codes = BackupCodeSet {
        hashes: &hashes,
        made_at_ms: MADE_MS + 1_000,
    };
    let of_an_app = Account::new(&store, &pool).await?;

    let cases = [
        (
            AccountChange::Password {
                hash: "new-hash",
                salt: "new-salt",
                reason: "Password changed",
            },
            [&password[..], &every_session[..]].concat(),
        ),
        (
            AccountChange::PasswordLink {
                token_hash: "a-newer-link",
                expires_at_ms: FAR_MS + 1,
            },
            link.to_vec(),
        ),
        (
            AccountChange::PasswordLinkTakenBack {
                token_hash: "a-reset-link",
                former: Some(("the-one-before", FAR_MS - 1)),
            },
            link.to_vec(),
        ),
        (
            AccountChange::TwoFactorAuth(false),
            vec!["User.enableTwoFactorAuth"],
        ),
        (
            AccountChange::TwoFactorAuth(true),
            vec!["UserProjectSsoConsent 2 -> 0"],
        ),
        (
            AccountChange::SecondStepsRemoved,
            every_second_step.to_vec(),
        ),
        (
            AccountChange::SavedSettingsCleared {
                is_master_admin_included: true,
            },
            [
                &["User.enableTwoFactorAuth"][..],
                &password[..],
                &every_second_step[..],
            ]
            .concat(),
        ),
        (
            AccountChange::AuthenticatorConfirmed {
                app_id: &of_an_app.new_app,
                first_codes: codes,
            },
            vec![
                "UserTotpAuth.isVerified",
                "UserTotpAuth.twoFactorOtpUrl",
                "UserTwoFactorBackupCode 2 -> 3",
            ],
        ),
        (
            AccountChange::BackupCodes(codes),
            vec!["UserTwoFactorBackupCode 2 -> 3"],
        ),
    ];
    for (change, about) in cases {
        let account = match change {
            AccountChange::AuthenticatorConfirmed { .. } => &of_an_app,
            _ => &Account::new(&store, &pool).await?,
        };
        let before = account.rows(&pool).await?;
        assert!(
            store.change_account(&account.id, change).await?,
            "{change:?}"
        );
        let after = account.rows(&pool).await?;
        assert_eq!(differences(&before, &after), about, "{change:?}");

        let user = store.get_user(&account.id).await?.ok_or("no account")?;
        let kept_link = user.reset_password_token_hash.as_deref();
        let kept_link = kept_link.zip(user.reset_password_expires_at_ms);
        match change {
            AccountChange::Password { .. } => {
                assert_eq!(user.password_hash.as_deref(), Some("new-hash"));
                assert_eq!(user.password_salt.as_deref(), Some("new-salt"));
                assert!(!user.is_password_generated);
                assert_eq!((kept_link, user.magic_link_token_hash), (None, None));
            }
            AccountChange::PasswordLink { .. } => {
                assert_eq!(kept_link, Some(("a-newer-link", FAR_MS + 1)));
            }
            AccountChange::PasswordLinkTakenBack { former, .. } => assert_eq!(kept_link, former),
            AccountChange::SavedSettingsCleared { .. } => {
                assert_eq!((user.password_hash, kept_link), (None, None));
                assert!(!user.enable_two_factor_auth && user.is_master_admin);
            }
            AccountChange::AuthenticatorConfirmed { .. } => {
                assert!(user.totp_authenticators.iter().all(|app| app.is_verified));
                let urls: Vec<String> = sqlx::query_scalar(
                    r#"SELECT "twoFactorOtpUrl" FROM "UserTotpAuth" WHERE "userId" = $1::uuid"#,
                )
                .bind(&account.id)
                .fetch_all(&pool)
                .await?;
                assert!(
                    urls.iter().all(String::is_empty),
                    "confirmed apps must clear twoFactorOtpUrl: {urls:?}"
                );
                let mut kept = user.backup_code_hashes;
                kept.sort_unstable();
                assert_eq!(kept, hashes, "in place of those from before");
            }
            AccountChange::BackupCodes(_) => {
                let mut kept = user.backup_code_hashes;
                kept.sort_unstable();
                assert_eq!(kept, hashes);
                assert_eq!(user.backup_codes_generated_at_ms, Some(MADE_MS + 1_000));
            }
            AccountChange::TwoFactorAuth(_) | AccountChange::SecondStepsRemoved => {}
        }
    }
    Ok(())
}

#[tokio::test]
async fn what_is_gone_is_not_changed_nor_brought_back() -> TestResult {
    let (_db, pool) = or_skip!(pool().await?);
    let store = PgCoreStore::new(pool.clone());
    let account = Account::new(&store, &pool).await?;
    let another = Account::new(&store, &pool).await?;
    let hashes = ["first".to_string()];
    let codes = BackupCodeSet {
        hashes: &hashes,
        made_at_ms: MADE_MS,
    };
    let confirmed = AccountChange::AuthenticatorConfirmed {
        app_id: &account.new_app,
        first_codes: codes,
    };
    let cleared = |is_master_admin_included| AccountChange::SavedSettingsCleared {
        is_master_admin_included,
    };

    // A link that is no longer the account's, somebody else's app, and what a master admin saved.
    let before = account.rows(&pool).await?;
    for change in [
        AccountChange::PasswordLinkTakenBack {
            token_hash: "a-link-from-before",
            former: None,
        },
        AccountChange::AuthenticatorConfirmed {
            app_id: &another.new_app,
            first_codes: codes,
        },
        cleared(false),
    ] {
        assert!(!store.change_account(&account.id, change).await?);
    }
    let after = account.rows(&pool).await?;
    assert!(differences(&before, &after).is_empty());
    let theirs = store.get_user(&another.id).await?.ok_or("no account")?;
    assert!(!theirs.totp_authenticators.iter().all(|app| app.is_verified));

    // The app goes while its owner types its first code.
    let removed = AccountChange::SecondStepsRemoved;
    assert!(store.change_account(&account.id, removed).await?);
    assert!(!store.change_account(&account.id, confirmed).await?);
    let user = store.get_user(&account.id).await?.ok_or("no account")?;
    assert!(user.totp_authenticators.is_empty() && user.backup_code_hashes.is_empty());

    // An account that is not there.
    let nobody = Uuid::new_v4().to_string();
    for who in [nobody.as_str(), "nope"] {
        for change in [
            AccountChange::Password {
                hash: "a-hash",
                salt: "a-salt",
                reason: "Password changed",
            },
            AccountChange::PasswordLink {
                token_hash: "a-link",
                expires_at_ms: FAR_MS,
            },
            AccountChange::TwoFactorAuth(true),
            removed,
            cleared(true),
            confirmed,
            AccountChange::BackupCodes(codes),
        ] {
            assert!(!store.change_account(who, change).await?, "{change:?}");
        }
    }
    assert_eq!(store.list_users().await?.len(), 2);
    Ok(())
}

#[tokio::test]
async fn a_new_password_and_the_end_of_the_sessions_are_saved_together_or_not_at_all() -> TestResult
{
    let (_db, pool) = or_skip!(pool().await?);
    let announced = Arc::new(Announced::default());
    let store = PgCoreStore::new(pool.clone()).with_access_changes(announced.clone());
    let account = Account::new(&store, &pool).await?;
    let before = account.rows(&pool).await?;
    let password = AccountChange::Password {
        hash: "new-hash",
        salt: "new-salt",
        reason: "Password changed",
    };

    sqlx::raw_sql(
        r#"CREATE FUNCTION refuse() RETURNS trigger LANGUAGE plpgsql
             AS $$ BEGIN RAISE EXCEPTION 'no session ends now'; END $$;
           CREATE TRIGGER refuse_an_end BEFORE UPDATE ON "UserSession"
             FOR EACH ROW EXECUTE FUNCTION refuse()"#,
    )
    .execute(&pool)
    .await?;
    assert!(store.change_account(&account.id, password).await.is_err());
    let after = account.rows(&pool).await?;
    assert!(differences(&before, &after).is_empty());
    assert!(announced.taken().is_empty());

    sqlx::raw_sql(r#"DROP TRIGGER refuse_an_end ON "UserSession""#)
        .execute(&pool)
        .await?;
    assert!(store.change_account(&account.id, password).await?);
    let user = store.get_user(&account.id).await?.ok_or("no account")?;
    assert_eq!(user.password_hash.as_deref(), Some("new-hash"));
    assert_eq!(user.sessions_without_sso, 0);
    assert_eq!(announced.taken(), [sessions_ended(&[&account.session])]);
    Ok(())
}
