//! `oneuptime recover-admin`, run beside the server: the only master admin, who lost every second
//! step and then the password too, is back in, and nobody else is let in.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use axum::http::{header, StatusCode};
use axum::Router;
use ou_app::enterprise::{EnterpriseContext, EnterpriseError};
use ou_app::features::Composition;
use ou_app::identity::setup_token_from_env;
use ou_app::recover_admin::recover_admin;
use ou_app::{Datastores, EnterpriseModule};
use ou_db_pg::{AuditEmitter, AuditEvent, SignInSettingsClearedAudit};
use parking_lot::Mutex;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::support::{
    composition, get, on_a_stack_of_its_own, post_json, Services, TestResult, LIMIT,
};
use crate::without_valkey::booted;

const ADMIN: &str = "ada@example.com";
const MEMBER: &str = "grace@example.com";
const KNOWN: &str = concat!("three-Quiet-", "otters-9");
const CHOSEN: &str = concat!("four-Louder-", "herons-7");

/// Every kind of second step, of the account with the email `$1`.
const SECOND_STEPS: [&str; 4] = [
    r#"UPDATE "User" SET "enableTwoFactorAuth" = TRUE WHERE "email" = $1"#,
    r#"INSERT INTO "UserTotpAuth" ("userId", "name", "twoFactorSecret", "twoFactorOtpUrl", "isVerified", "version")
       SELECT "_id", 'Phone', 'JBSWY3DPEHPK3PXP', 'otpauth://totp/x', TRUE, 1 FROM "User" WHERE "email" = $1"#,
    r#"INSERT INTO "UserWebAuthn" ("userId", "name", "credentialId", "publicKey", "counter", "isVerified", "version")
       SELECT "_id", 'Key', 'Y3JlZC0x', 'key', '0', TRUE, 1 FROM "User" WHERE "email" = $1"#,
    r#"INSERT INTO "UserTwoFactorBackupCode" ("userId", "codeHash", "version")
       SELECT "_id", 'c1', 1 FROM "User" WHERE "email" = $1"#,
];

/// An Enterprise module whose audit log keeps what it is told of people's sign-in settings, from
/// its `init` on: only then does the Enterprise Edition know what its license covers.
#[derive(Debug, Clone, Default)]
struct AuditLog {
    is_ready: Arc<AtomicBool>,
    entries: Arc<Mutex<Vec<SignInSettingsClearedAudit>>>,
}

#[async_trait]
impl EnterpriseModule for AuditLog {
    fn name(&self) -> &str {
        "audit-log"
    }

    fn version(&self) -> &str {
        "0.0.1"
    }

    fn audit_log_recorder(&self, _: &Datastores) -> Option<Arc<dyn AuditEmitter>> {
        Some(Arc::new(self.clone()))
    }

    async fn init(&self, _: &EnterpriseContext<'_>) -> Result<(), EnterpriseError> {
        self.is_ready.store(true, Ordering::Relaxed);
        Ok(())
    }
}

#[async_trait]
impl AuditEmitter for AuditLog {
    async fn emit_audit(&self, _: AuditEvent) {}

    async fn record_sign_in_settings_cleared(&self, events: &[SignInSettingsClearedAudit]) {
        if self.is_ready.load(Ordering::Relaxed) {
            self.entries.lock().extend_from_slice(events);
        }
    }
}

/// A server that runs, and the audit log of the command run beside it.
struct Install {
    server: Composition,
    routes: Router,
    audit: AuditLog,
}

impl Install {
    /// What the command prints for `email`.
    async fn recover(&self, email: &str) -> Result<String, String> {
        let module: Arc<dyn EnterpriseModule> = Arc::new(self.audit.clone());
        recover_admin(&self.server.config, &self.server.env, Some(module), email).await
    }

    /// Signs `email` up with [`KNOWN`]: the cookies of their browser.
    async fn sign_up(&self, email: &str, setup: Value) -> TestResult<String> {
        let account = json!({
            "data": { "name": "Ada", "email": email, "password": KNOWN },
            "miscDataProps": setup,
        });
        let answer = post_json(&self.routes, "/api/identity/signup", &account, &[]).await?;
        assert_eq!(answer.status, StatusCode::OK, "{}", answer.body);
        let cookies = answer.headers.get_all(header::SET_COOKIE).iter();
        let kept: Vec<&str> = cookies
            .filter_map(|cookie| cookie.to_str().ok()?.split(';').next())
            .collect();
        Ok(kept.join("; "))
    }

    /// What a sign-in with a password is answered: its status, and what it says of a second step.
    async fn sign_in(&self, email: &str, password: &str) -> TestResult<(StatusCode, Value)> {
        let body = json!({ "data": { "email": email, "password": password } });
        let answer = post_json(&self.routes, "/api/identity/login", &body, &[]).await?;
        Ok((answer.status, answer.json()?["_miscData"].take()))
    }

    /// Chooses [`CHOSEN`] with the link `said` ends with.
    async fn choose_with(&self, said: &str) -> TestResult<StatusCode> {
        let link = said.lines().last().unwrap_or_default();
        let token = link
            .strip_prefix("https://oneuptime.example.com/accounts/reset-password/")
            .ok_or_else(|| format!("no link: {said}"))?;
        let body = json!({ "data": { "resetPasswordToken": token, "password": CHOSEN } });
        let answer = post_json(&self.routes, "/api/identity/reset-password", &body, &[]).await?;
        Ok(answer.status)
    }

    /// Waits until the server lets `cookie` see nothing more of a master admin's.
    async fn signs_out(&self, cookie: &str) -> TestResult {
        let since = Instant::now();
        loop {
            let page = "/api/global-config/sending-status";
            let answer = get(&self.routes, page, &[("cookie", cookie)]).await?;
            if answer.status != StatusCode::OK {
                return Ok(());
            }
            assert!(since.elapsed() < LIMIT, "the session goes on");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
}

#[test]
fn the_only_master_admin_is_back_in_with_one_command_and_nobody_else_is_let_in() -> TestResult {
    on_a_stack_of_its_own(|| async {
        let Some(services) = Services::start().await? else {
            return Ok(());
        };
        let settings = [
            ("HOST", "oneuptime.example.com"),
            ("HTTP_PROTOCOL", "https"),
            (
                "ENCRYPTION_SECRET",
                concat!("recover-admin-", "encryption-0123456789"),
            ),
            (
                "ONEUPTIME_SECRET",
                concat!("recover-admin-", "cluster-0123456789"),
            ),
        ];
        let server = composition(&services, &settings).await?;
        let running = booted(&server).await?;
        let pool = server.datastores.postgres.clone();
        let install = Install {
            routes: running.router(),
            audit: AuditLog::default(),
            server,
        };
        let setup = json!({ "setupToken": setup_token_from_env(&install.server.env) });
        let cookie = install.sign_up(ADMIN, setup).await?;
        install.sign_up(MEMBER, json!({})).await?;
        for statement in SECOND_STEPS {
            sqlx::query(statement).bind(ADMIN).execute(&pool).await?;
        }
        let (status, asked) = install.sign_in(ADMIN, KNOWN).await?;
        assert_eq!(
            (status, &asked["backupCodeCount"]),
            (StatusCode::OK, &json!(1))
        );

        // Nobody but a master admin is let in, and the refusal names whom to ask for.
        for other in [MEMBER, "nobody@example.com", ""] {
            let refusal = format!("No master admin of this server has the email \"{other}\". Its master admins: {ADMIN}.");
            assert_eq!(install.recover(other).await, Err(refusal));
        }
        assert_eq!(install.sign_in(MEMBER, KNOWN).await?.0, StatusCode::OK);
        assert!(install.audit.entries.lock().is_empty());

        // The second steps are gone and the session with them. A second step stays asked for, so
        // she sets one up with the password she knows.
        let first = install.recover(" Ada@Example.com ").await?;
        assert!(
            first.contains("backup codes of ada@example.com are removed"),
            "{first}"
        );
        install.signs_out(&cookie).await?;
        let enrols = |(status, asked): (StatusCode, Value)| {
            assert_eq!(status, StatusCode::OK, "{asked}");
            assert_eq!(asked["twoFactorEnrolmentRequired"], true, "{asked}");
        };
        enrols(install.sign_in(ADMIN, KNOWN).await?);

        // The password is lost too. The last link made works, for a day and once.
        let last = install.recover(ADMIN).await?;
        let hours: f64 = sqlx::query_scalar(
            r#"SELECT (extract(epoch FROM "resetPasswordExpires" - now()) / 3600)::float8
               FROM "User" WHERE "email" = $1"#,
        )
        .bind(ADMIN)
        .fetch_one(&pool)
        .await?;
        assert!((23.9..=24.0).contains(&hours), "{hours}");
        assert_eq!(install.choose_with(&first).await?, StatusCode::BAD_REQUEST);
        assert_eq!(install.choose_with(&last).await?, StatusCode::OK);
        assert_eq!(install.choose_with(&last).await?, StatusCode::BAD_REQUEST);
        assert_eq!(
            install.sign_in(ADMIN, KNOWN).await?.0,
            StatusCode::BAD_REQUEST
        );
        enrols(install.sign_in(ADMIN, CHOSEN).await?);

        // Each time is in the audit log, with what was removed and nobody for who did it.
        let user_id: Uuid = sqlx::query_scalar(r#"SELECT "_id" FROM "User" WHERE "email" = $1"#)
            .bind(ADMIN)
            .fetch_one(&pool)
            .await?;
        let link =
            json!({ "field": "passwordResetLink", "oldValue": null, "newValue": "[REDACTED]" });
        let gone = |field: &str| json!({ "field": field, "oldValue": 1, "newValue": 0 });
        let entry = |changes: Vec<Value>| SignInSettingsClearedAudit {
            user_id,
            cleared_by_user_id: None,
            changes,
        };
        let had = [
            "authenticatorApps",
            "passkeysAndSecurityKeys",
            "backupCodes",
        ]
        .map(gone);
        let entries = [
            entry([had.to_vec(), vec![link.clone()]].concat()),
            // The sign-in in between began to set up an authenticator app.
            entry(vec![gone("authenticatorApps"), link]),
        ];
        assert_eq!(*install.audit.entries.lock(), entries);
        install.server.gate.begin_shutdown();
        running.drain_background_tasks(Duration::from_secs(5)).await;
        Ok(())
    })
}
