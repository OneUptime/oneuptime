//! The first code for a phone number goes out as the number is added. Every member of the project
//! reads its SMS, call and WhatsApp logs, and the code is in none of them (#16926).

use ou_db_pg::metadata::find_table;
use ou_db_pg::{
    InteractionProps, PgHookRegistry, PgRow, PgService, PgServiceConfig, SqlxPgExecutor,
    UserPermission, UserTenantAccessPermission,
};
use ou_domain_incidents::hooks::{register_model_hooks, IncidentsHookDeps};
use serde_json::{json, Map};
use std::sync::Arc;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error + Send + Sync>>;

#[tokio::test]
async fn a_viewer_finds_no_first_code_in_the_logs() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let mut hooks = PgHookRegistry::new();
    register_model_hooks(
        &mut hooks,
        &IncidentsHookDeps::default().with_postgres(pool.clone()),
    )?;
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            encryption_secret: "first-code-secret".to_string(),
            ..PgServiceConfig::default()
        },
    );
    let (project, user) = (Uuid::new_v4(), Uuid::new_v4());
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "enableSmsNotifications",
               "enableCallNotifications", "enableWhatsAppNotifications")
           VALUES ($1, 1, 'Acme', 'acme', TRUE, TRUE, TRUE)"#,
    )
    .bind(project)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug")
           VALUES ($1, 1, 'Maya', 'maya@example.com', 'maya')"#,
    )
    .bind(user)
    .execute(&pool)
    .await?;

    for table in ["UserSMS", "UserCall", "UserWhatsApp"] {
        let number = PgRow::from_iter([
            ("projectId".to_string(), json!(project)),
            ("userId".to_string(), json!(user)),
            ("phone".to_string(), json!("+15552223333")),
            ("isVerified".to_string(), json!(false)),
            ("isAddedByAdmin".to_string(), json!(false)),
        ]);
        // No account sends texts or calls here: the code does not go out and the number is not
        // kept, but the attempt is in the log.
        let table = find_table(table).ok_or(table)?;
        let added = service
            .create(table, number, &InteractionProps::root(), Vec::new())
            .await;
        assert!(added.is_err(), "{}", table.table_name);
    }

    let mut viewer = InteractionProps::for_user(user.to_string(), Some(project.to_string()));
    viewer.user_tenant_access_permission.insert(
        project.to_string(),
        UserTenantAccessPermission {
            is_sso_sign_in_awaited: false,
            permissions: vec![UserPermission::allow("Viewer")],
        },
    );
    for (table, column) in [
        ("SmsLog", "smsText"),
        ("CallLog", "callData"),
        ("WhatsAppLog", "messageText"),
    ] {
        let read = service
            .find_by(
                find_table(table).ok_or(table)?,
                Map::from_iter([("projectId".to_string(), json!(project))]),
                Some(&Map::from_iter([(column.to_string(), json!(true))])),
                None,
                0,
                10,
                &viewer,
                false,
            )
            .await?;
        assert_eq!(read.rows.len(), 1, "{table}");
        let text = read.rows[0].get(column).ok_or(column)?.to_string();
        assert!(
            text.contains("is sensitive and is not logged"),
            "{table}: {text}"
        );
        assert!(
            !text.contains(|c: char| c.is_ascii_digit()),
            "{table}: {text}"
        );
    }
    Ok(())
}
