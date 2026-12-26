//! The emails that go out as a record is saved, on a server that sends them with its own email
//! settings: they go out as its other emails do, whoever saves the record. The settings are the
//! ones saved in the Admin Dashboard, and the mail server is one that asks for its password.

use super::leaving_a_project_pg::Covering;
use super::team_memberships_pg::{memberships, object, owner, project_and_team, user};
use ou_db_pg::enterprise_features::HELP_AND_SUPPORT_FEATURE;
use ou_db_pg::metadata::find_table;
use ou_db_pg::{
    CreateBy, InteractionProps, PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor,
    UpdateBy,
};
use ou_domain_core::hooks::{
    register_model_hooks_with_deps, CoreHookDeps, SEND_INVITATION_EMAIL_KEY,
};
use ou_testkit::{or_skip, TestMailServer};
use serde_json::json;
use sqlx::PgPool;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// The server's encryption secret, and the one it replaced, which the password was saved with.
const SECRET: &str = concat!("emails-of-hooks-", "secret");
const PREVIOUS_SECRET: &str = concat!("emails-of-hooks-", "secret-before");
const PASSWORD: &str = concat!("a quiet ", "harbour");
const SUPPORT_ADDRESS: &str = "it-help@example.com";

/// Saves in the Admin Dashboard that the server sends its emails through `mail`, and the support
/// address they name.
async fn set_up_email(pool: &PgPool, mail: &TestMailServer) -> TestResult {
    let support = json!({ "supportEmail": { "choice": "email", "value": SUPPORT_ADDRESS } });
    sqlx::query(
        r#"INSERT INTO "GlobalConfig" ("_id", "version") VALUES ($1, 1)
           ON CONFLICT ("_id") DO NOTHING"#,
    )
    .bind(Uuid::nil())
    .execute(pool)
    .await?;
    sqlx::query(
        r#"UPDATE "GlobalConfig" SET "emailServerType" = 'Custom SMTP', "smtpHost" = '127.0.0.1',
               "smtpPort" = $2, "smtpUsername" = 'mailer', "smtpPassword" = $3,
               "smtpFromEmail" = 'noreply@example.com', "smtpFromName" = 'OneUptime',
               "helpAndSupport" = $4
           WHERE "_id" = $1"#,
    )
    .bind(Uuid::nil())
    .bind(i32::from(mail.port()))
    .bind(ou_crypto::encrypt(PASSWORD, PREVIOUS_SECRET))
    .bind(support)
    .execute(pool)
    .await?;
    Ok(())
}

/// The record service of an Enterprise server whose encryption secret is being replaced.
fn records(pool: &PgPool) -> TestResult<PgService> {
    let mut hooks = PgHookRegistry::new();
    let deps = CoreHookDeps {
        enterprise_features: Some(Arc::new(Covering(HELP_AND_SUPPORT_FEATURE))),
        ..CoreHookDeps::default()
    };
    register_model_hooks_with_deps(&mut hooks, deps)?;
    Ok(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            encryption_secret: SECRET.to_string(),
            previous_encryption_secret: Some(PREVIOUS_SECRET.to_string()),
            ..PgServiceConfig::default()
        },
    ))
}

/// An on-call notification rule of `whose`.
async fn on_call_rule(pool: &PgPool, project: Uuid, whose: Uuid) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "UserNotificationRule" ("_id", "version", "projectId", "userId", "ruleType")
           VALUES ($1, 1, $2, $3, 'When incident on-call policy is executed')"#,
    )
    .bind(id)
    .bind(project)
    .bind(whose)
    .execute(pool)
    .await?;
    Ok(id)
}

/// The emails `mail` took, once there are as many as `expected`, in order of whom they went to:
/// the lines of each as they were before they were wrapped to be sent.
async fn emails_taken(mail: &TestMailServer, expected: usize) -> Vec<(String, String)> {
    // They go out once the change is answered.
    for _ in 0..200 {
        if mail.people().len() >= expected {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let mut emails = mail.emails();
    for (_, message) in &mut emails {
        *message = message.replace("=\n", "");
    }
    emails.sort_unstable();
    emails
}

#[tokio::test]
async fn an_invitation_an_address_and_an_on_call_rule_are_emailed_as_the_rest_is() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let mail = TestMailServer::start_with_password("mailer", PASSWORD).await?;
    set_up_email(&pool, &mail).await?;
    let records = records(&pool)?;
    let (project, team) = project_and_team(&pool).await?;
    let (ada, bo, cy) = (user(&pool).await?, user(&pool).await?, user(&pool).await?);

    // Somebody new is invited.
    let membership =
        json!({ "projectId": project, "teamId": team, "hasAcceptedInvitation": false });
    let mut invitation = CreateBy::new(object(membership), InteractionProps::root());
    invitation.misc_data_props =
        object(json!({ "email": "newcomer@example.com", SEND_INVITATION_EMAIL_KEY: true }));
    records.create_with(memberships()?, invitation).await?;

    // Bo's account moves to another address, which has to be confirmed.
    let moves = UpdateBy::new(
        object(json!({ "_id": bo })),
        object(json!({ "email": "moved@example.com" })),
        InteractionProps::root(),
    );
    let users = find_table("User").ok_or("there is no User table")?;
    assert_eq!(records.update_by(users, moves).await?, 1);

    // Ada changes when Cy is paged.
    let rule = on_call_rule(&pool, project, cy).await?;
    let later = UpdateBy::new(
        object(json!({ "_id": rule })),
        object(json!({ "notifyAfterMinutes": 10 })),
        owner(ada, project),
    );
    let rules = find_table("UserNotificationRule").ok_or("there is no table of rules")?;
    assert_eq!(records.update_by(rules, later).await?, 1);

    let paged = cy.simple().to_string();
    let mut people = ["moved".to_string(), "newcomer".to_string(), paged.clone()];
    people.sort_unstable();
    let emails = emails_taken(&mail, people.len()).await;
    assert_eq!(mail.people().len(), people.len());
    for ((person, message), expected) in emails.iter().zip(&people) {
        assert_eq!(person, expected);
        // The email about a rule says nothing of where to get help.
        let names_support = message.contains(SUPPORT_ADDRESS);
        assert_eq!(names_support, *person != paged, "{message}");
    }
    Ok(())
}
