//! The certificate somebody uploads for a custom domain in place of the free one (#17012): the
//! domain of a status page, a dashboard or a form keeps only a pair the server can serve and
//! browsers accept, and keeps with it when the certificate ends, which is told in time.

use std::sync::Arc;

use axum::http::StatusCode;
use chrono::{DateTime, Duration, Utc};
use ou_app::database::{register_model_hooks, workflow_hook_deps};
use ou_app::mail::mail_service_from_parts;
use ou_cache::LocalCacheBackend;
use ou_config::EnvSource;
use ou_db_pg::{
    find_table, DbError, InteractionProps, PgHookRegistry, PgRow, PgService, PgServiceConfig,
    PlanType, SqlxPgExecutor, UpdateBy, UserPermission, UserTenantAccessPermission,
};
use ou_domain_core::custom_domain_certificates::notices::{self, NoticeRun};
use ou_frontend_host::acme::{
    UPLOADED_CERTIFICATE_EXPIRED_MESSAGE, UPLOADED_CERTIFICATE_MISSING_MESSAGE,
    UPLOADED_CERTIFICATE_NOT_YET_VALID_MESSAGE, UPLOADED_CERTIFICATE_UNREADABLE_MESSAGE,
    UPLOADED_CERTIFICATE_WRONG_NAME_MESSAGE, UPLOADED_KEY_DOES_NOT_MATCH_MESSAGE,
    UPLOADED_KEY_HAS_PASSPHRASE_MESSAGE, UPLOADED_KEY_UNREADABLE_MESSAGE,
};
use ou_frontend_host::testing::{rows, Dashboard, Page};
use ou_frontend_host::tls::{
    generate_self_signed_with_window, self_sign_with_window, CertificatePairPem, TlsError,
};
use ou_model_hooks::ModelHookDeps;
use ou_testkit::TestPgDatabase;
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

use crate::support::{
    compose, get, image, mounted, on_a_stack_of_its_own, post_json, signed_in_owner, Services,
    TestResult,
};

const NAME: &str = "status.acme.test";

/// A certificate for `name`, and its key, valid between `days` from now.
fn pair(name: &str, days: (i64, i64)) -> Result<CertificatePairPem, TlsError> {
    let (from, to) = (in_days(days.0), in_days(days.1));
    generate_self_signed_with_window(name, &[name], from, to)
}

fn in_days(days: i64) -> DateTime<Utc> {
    Utc::now() + Duration::days(days)
}

/// A date as a certificate holds it: to the second.
fn iso(at: DateTime<Utc>) -> String {
    at.format("%Y-%m-%dT%H:%M:%S.000Z").to_string()
}

fn text(err: Box<dyn std::error::Error>) -> String {
    err.to_string()
}

/// One kind of page: the table of its domains, the column that names the page, and a page.
type Kind = (&'static str, &'static str, String);

/// A project with a verified domain, acme.test, and a page of each kind to show on it.
struct World {
    _db: TestPgDatabase,
    pool: PgPool,
    svc: PgService,
    project: String,
    apex: String,
}

impl World {
    /// The project, with the hooks the app writes through, and its pages.
    async fn new() -> TestResult<Option<(Self, [Kind; 3])>> {
        let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(None);
        };
        let deps = ModelHookDeps::new().with_postgres(pool.clone());
        let workflow = workflow_hook_deps(&EnvSource::default(), &pool);
        let mut hooks = PgHookRegistry::new();
        register_model_hooks(&mut hooks, &deps, &workflow)?;
        let config = PgServiceConfig {
            encryption_secret: "uploaded-certificates-secret".to_string(),
            hooks,
            ..PgServiceConfig::default()
        };
        let svc = PgService::new(Arc::new(SqlxPgExecutor::new(pool.clone(), None)), config);
        let project = rows::project(&pool, "Acme").await.map_err(text)?;
        let apex = rows::domain(&pool, &project, "acme.test", true)
            .await
            .map_err(text)?;
        let page = Page::titled("Status", "");
        let page = rows::status_page(&pool, &project, &page)
            .await
            .map_err(text)?;
        let dashboard = Dashboard::titled("Traffic", "");
        let dashboard = rows::dashboard(&pool, &project, &dashboard)
            .await
            .map_err(text)?;
        let form = rows::form(&pool, &project, "Report", true, None)
            .await
            .map_err(text)?;
        let kinds = [
            ("StatusPageDomain", "statusPageId", page),
            ("DashboardDomain", "dashboardId", dashboard),
            ("FormDomain", "formId", form.id),
        ];
        let world = Self {
            _db: db,
            pool,
            svc,
            project,
            apex,
        };
        Ok(Some((world, kinds)))
    }

    /// The project's owner, as a request of theirs is made.
    fn owner(&self) -> InteractionProps {
        let mut props = InteractionProps::for_user(Uuid::new_v4().to_string(), Some(&self.project));
        props.current_plan = Some(PlanType::Enterprise);
        props.user_tenant_access_permission.insert(
            self.project.clone(),
            UserTenantAccessPermission {
                permissions: vec![UserPermission::allow("ProjectOwner")],
                is_sso_sign_in_awaited: false,
            },
        );
        props
    }

    /// Adds status.acme.test for the page of `kind`; the new domain's id.
    async fn add(&self, kind: &Kind, more: Value) -> Result<String, DbError> {
        let (table, parent, page) = kind;
        let mut data = object(json!({
            "projectId": self.project,
            "domainId": self.apex,
            "subdomain": "status",
        }));
        data.insert((*parent).to_string(), json!(page));
        data.extend(object(more));
        let descriptor = find_table(table).ok_or_else(|| missing(table))?;
        let owner = self.owner();
        let made = self
            .svc
            .create(descriptor, data, &owner, Vec::new())
            .await?;
        let id = made.record.get("_id").and_then(Value::as_str);
        id.map(str::to_string)
            .ok_or_else(|| DbError::Database(format!("a new {table} has no id")))
    }

    async fn change(&self, kind: &Kind, id: &str, data: Value) -> Result<u64, DbError> {
        let table = find_table(kind.0).ok_or_else(|| missing(kind.0))?;
        let query = object(json!({"_id": id}));
        let update_by = UpdateBy::new(query, object(data), self.owner());
        self.svc.update_by(table, update_by).await
    }

    /// The switch, the certificate, its key and the date it ends, as the domain `id` keeps them.
    async fn kept(&self, kind: &Kind, id: &str) -> TestResult<[Value; 4]> {
        let columns = [
            "isCustomCertificate",
            "customCertificate",
            "customCertificateKey",
            "customCertificateExpiresAt",
        ];
        let select = columns.map(|column| (column.to_string(), json!(true)));
        let table = find_table(kind.0).ok_or_else(|| missing(kind.0))?;
        let found = self
            .svc
            .find_by(
                table,
                object(json!({"_id": id})),
                Some(&select.into_iter().collect()),
                None,
                0,
                1,
                &InteractionProps::root(),
                false,
            )
            .await?;
        let row = found.rows.into_iter().next().ok_or("no such domain")?;
        Ok(columns.map(|column| row.get(column).cloned().unwrap_or(Value::Null)))
    }

    async fn count(&self, table: &str) -> TestResult<i64> {
        let sql = format!(r#"SELECT COUNT(*) FROM "{table}""#);
        Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .fetch_one(&self.pool)
            .await?)
    }
}

fn missing(table: &str) -> DbError {
    DbError::Database(format!("no table {table}"))
}

fn object(value: Value) -> PgRow {
    value.as_object().cloned().unwrap_or_default()
}

/// What a write was refused with, as the caller's own mistake.
fn refusal<T: std::fmt::Debug>(result: Result<T, DbError>) -> String {
    match result {
        Err(DbError::BadData(message)) => message,
        other => format!("not refused as bad data: {other:?}"),
    }
}

#[tokio::test]
async fn a_pair_that_cannot_be_served_is_refused_for_every_kind_of_domain() -> TestResult {
    let (world, kinds) = ou_testkit::or_skip!(World::new().await?);
    let good = pair(NAME, (-1, 90))?;
    let other = pair(NAME, (-1, 90))?;
    let expired = pair(NAME, (-90, -1))?;
    let not_yet = pair(NAME, (1, 90))?;
    let elsewhere = pair("status.example.com", (-1, 90))?;
    let wildcard_below = pair("*.status.acme.test", (-1, 90))?;
    let with_passphrase =
        "-----BEGIN ENCRYPTED PRIVATE KEY-----\nAAAA\n-----END ENCRYPTED PRIVATE KEY-----";
    let whole =
        |pair: &CertificatePairPem| (json!(pair.certificate_pem), json!(pair.private_key_pem));
    let with_key = |key: &str| (json!(good.certificate_pem), json!(key));
    let refused = [
        (
            (Value::Null, Value::Null),
            UPLOADED_CERTIFICATE_MISSING_MESSAGE,
        ),
        (with_key("  \n"), UPLOADED_CERTIFICATE_MISSING_MESSAGE),
        (
            (json!("no certificate"), json!(good.private_key_pem)),
            UPLOADED_CERTIFICATE_UNREADABLE_MESSAGE,
        ),
        (whole(&expired), UPLOADED_CERTIFICATE_EXPIRED_MESSAGE),
        (whole(&not_yet), UPLOADED_CERTIFICATE_NOT_YET_VALID_MESSAGE),
        (whole(&elsewhere), UPLOADED_CERTIFICATE_WRONG_NAME_MESSAGE),
        (
            whole(&wildcard_below),
            UPLOADED_CERTIFICATE_WRONG_NAME_MESSAGE,
        ),
        (
            with_key(with_passphrase),
            UPLOADED_KEY_HAS_PASSPHRASE_MESSAGE,
        ),
        (with_key("no key"), UPLOADED_KEY_UNREADABLE_MESSAGE),
        (
            with_key(&other.private_key_pem),
            UPLOADED_KEY_DOES_NOT_MATCH_MESSAGE,
        ),
        // The certificate is spoken of first, where both halves are wrong.
        (
            (json!(expired.certificate_pem), json!("no key")),
            UPLOADED_CERTIFICATE_EXPIRED_MESSAGE,
        ),
    ];
    let switched_on = |(certificate, key): &(Value, Value)| {
        json!({
            "isCustomCertificate": true,
            "customCertificate": certificate,
            "customCertificateKey": key,
        })
    };
    for kind in &kinds {
        for (halves, message) in &refused {
            let made = world.add(kind, switched_on(halves)).await;
            assert_eq!(refusal(made), *message, "a new {}", kind.0);
        }
        assert_eq!(world.count(kind.0).await?, 0);

        // One on the free certificate, which is not asked about what else it sends.
        let free = json!({"isCustomCertificate": false, "customCertificate": "no certificate"});
        let id = world.add(kind, free).await?;
        let kept = [
            json!(false),
            json!("no certificate"),
            Value::Null,
            Value::Null,
        ];
        assert_eq!(world.kept(kind, &id).await?, kept);
        for (halves, message) in &refused {
            let changed = world.change(kind, &id, switched_on(halves)).await;
            assert_eq!(refusal(changed), *message, "a changed {}", kind.0);
        }
        assert_eq!(world.kept(kind, &id).await?, kept);
        // The name is free again for the next kind.
        sqlx::query(sqlx::AssertSqlSafe(format!(r#"DELETE FROM "{}""#, kind.0)))
            .execute(&world.pool)
            .await?;
    }
    Ok(())
}

#[tokio::test]
async fn an_update_is_checked_with_the_half_and_the_switch_the_domain_has() -> TestResult {
    let (world, kinds) = ou_testkit::or_skip!(World::new().await?);
    let first = pair(NAME, (-1, 20))?;
    let renewed = self_sign_with_window(
        &first.private_key_pem,
        NAME,
        &["*.acme.test"],
        in_days(-1),
        in_days(90),
    )?;
    let other = pair(NAME, (-1, 90))?;
    let ends = |pair: &CertificatePairPem| -> TestResult<Value> {
        let at = ou_frontend_host::acme::uploaded_certificate_expiry(&pair.certificate_pem);
        Ok(json!(at.ok_or("no end")?.to_rfc3339()))
    };
    let certificate = |pair: &CertificatePairPem| json!(pair.certificate_pem.trim());
    let key = json!(first.private_key_pem.trim());
    for kind in &kinds {
        // Kept without the blank lines and spaces a paste picks up, and with when it ends.
        let pasted = json!({
            "isCustomCertificate": true,
            "customCertificate": format!("\n\n  {}\n", first.certificate_pem),
            "customCertificateKey": format!("  {}\n\n", first.private_key_pem),
        });
        let id = world.add(kind, pasted).await?;
        let kept = world.kept(kind, &id).await?;
        assert_eq!(
            kept,
            [json!(true), certificate(&first), key.clone(), ends(&first)?]
        );

        // A renewed certificate for the key it has, which nobody can read back to send along.
        let change = |data: Value| world.change(kind, &id, data);
        change(json!({"customCertificate": renewed.certificate_pem})).await?;
        let kept = world.kept(kind, &id).await?;
        assert_eq!(
            kept,
            [
                json!(true),
                certificate(&renewed),
                key.clone(),
                ends(&renewed)?
            ]
        );
        assert_ne!(ends(&first)?, ends(&renewed)?);

        // Half of another pair.
        for half in [
            json!({"customCertificate": other.certificate_pem}),
            json!({"customCertificateKey": other.private_key_pem}),
        ] {
            assert_eq!(
                refusal(change(half).await),
                UPLOADED_KEY_DOES_NOT_MATCH_MESSAGE
            );
        }
        let cleared = change(json!({"customCertificate": null})).await;
        assert_eq!(refusal(cleared), UPLOADED_CERTIFICATE_MISSING_MESSAGE);
        assert_eq!(world.kept(kind, &id).await?, kept);

        // Turned off, it may keep what does not work, which turning it on again asks about.
        change(json!({"isCustomCertificate": false, "customCertificateKey": "no key"})).await?;
        let turned_on = change(json!({"isCustomCertificate": true})).await;
        assert_eq!(refusal(turned_on), UPLOADED_KEY_UNREADABLE_MESSAGE);
        change(json!({"customCertificateKey": first.private_key_pem})).await?;
        change(json!({"isCustomCertificate": true})).await?;
        assert_eq!(world.kept(kind, &id).await?, kept);

        let removed = json!({
            "isCustomCertificate": false,
            "customCertificate": null,
            "customCertificateKey": null,
        });
        change(removed).await?;
        let kept = [json!(false), Value::Null, Value::Null, Value::Null];
        assert_eq!(world.kept(kind, &id).await?, kept);
        sqlx::query(sqlx::AssertSqlSafe(format!(r#"DELETE FROM "{}""#, kind.0)))
            .execute(&world.pool)
            .await?;
    }
    Ok(())
}

/// A certificate with twenty days left, uploaded as the Dashboard sends it: Setup health says
/// when it ends, and so does the email to the project's owners.
#[test]
fn a_certificate_uploaded_through_the_api_is_told_of_before_it_ends() -> TestResult {
    on_a_stack_of_its_own(|| async {
        let Some(services) = Services::start().await? else {
            return Ok(());
        };
        let pool = services.db.connect().await?;
        let env = services.env(&[]);
        let files = image()?;
        let server = compose(&env, files.path(), Vec::new()).await?;
        mounted(&server).await?;
        let project = Uuid::new_v4();
        let cookie = signed_in_owner(&pool, &env, Uuid::new_v4(), project).await?;
        let project = project.to_string();
        let as_owner = [("cookie", cookie.as_str()), ("tenantid", project.as_str())];

        let page = Page::titled("Status", "");
        let page = rows::status_page(&pool, &project, &page)
            .await
            .map_err(text)?;
        let apex = rows::domain(&pool, &project, "acme.test", true)
            .await
            .map_err(text)?;
        let now = Utc::now();
        let ends = now + Duration::days(20);
        let pair = generate_self_signed_with_window(NAME, &[NAME], in_days(-70), ends)?;
        let domain = json!({"data": {
            "projectId": project,
            "statusPageId": page,
            "domainId": apex,
            "subdomain": "status",
            "isCustomCertificate": true,
            "customCertificate": pair.certificate_pem,
            "customCertificateKey": pair.private_key_pem,
        }});
        let path = "/api/status-page-domain";
        let made = post_json(&server.router, path, &domain, &as_owner).await?;
        assert_eq!(made.status, StatusCode::OK, "{}", made.body);
        sqlx::query(r#"UPDATE "StatusPageDomain" SET "isCnameVerified" = true"#)
            .execute(&pool)
            .await?;

        let path = "/api/setup-health?refresh=true";
        let health = get(&server.router, path, &as_owner).await?;
        assert_eq!(health.status, StatusCode::OK, "{}", health.body);
        let health = health.json()?;
        let findings = health["findings"].as_array().ok_or("no findings")?;
        let ending: Vec<Value> = findings
            .iter()
            .filter(|finding| finding["reason"] == "uploaded_expiring")
            .map(|finding| json!([finding["values"]["domain"], finding["startsAt"]]))
            .collect();
        assert_eq!(ending, [json!([NAME, iso(ends)])], "{health}");

        let service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        ));
        let url = "https://oneuptime.example.com";
        let mail = mail_service_from_parts(&env, Arc::clone(&service), None, url);
        let run = NoticeRun {
            now,
            may_tell: true,
            primary_host: "oneuptime.example.com",
            dashboard_url: Some(url),
            deadline: None,
        };
        let cache = LocalCacheBackend::new(1_000);
        let told = notices::run(&pool, &cache, &service, Some(&mail), run).await?;
        assert_eq!((told.told, told.emailed_projects), (1, 1));
        let notice: Value =
            sqlx::query_scalar(r#"SELECT "certificateNotice" FROM "StatusPageDomain""#)
                .fetch_one(&pool)
                .await?;
        assert_eq!(notice["stopsWorkingAt"], json!(iso(ends)));
        Ok(())
    })
}
