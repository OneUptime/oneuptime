//! The email to somebody whose on-call notification rules another person changed
//! (`UserNotificationRuleAdminService.notifyOwnerOfAdminChange`), on PostgreSQL. An administrator
//! who repairs a colleague's rules and somebody who turns their pages away make the same request,
//! so whose rules they are is told: once for a request, whatever it did to them. The emails are
//! read where the mail server would take them.

use super::account_emails_pg::{emails_sent, mail_service, Sent};
use super::leaving_a_project_pg::TestResult;
use super::team_memberships_pg::owner;
use ou_db_pg::metadata::find_table;
use ou_db_pg::{
    DeleteBy, InteractionProps, PgHookRegistry, PgRow, PgService, PgServiceConfig, SqlxPgExecutor,
    UpdateBy, UserType,
};
use ou_domain_core::hooks::UserNotificationRuleAdminEmailHooks;
use ou_model_hooks::{register_model_hooks, ModelHookDeps};
use ou_schema_ir::PgTableDescriptor;
use ou_testkit::or_skip;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

/// The on-call notification rules of a project's members.
struct Rules {
    service: PgService,
    pool: PgPool,
    project: Uuid,
    sent: Sent,
}

fn rules() -> TestResult<&'static PgTableDescriptor> {
    Ok(find_table("UserNotificationRule").ok_or("there is no table of notification rules")?)
}

fn row(value: Value) -> PgRow {
    value.as_object().cloned().unwrap_or_default()
}

impl Rules {
    async fn on(pool: PgPool) -> TestResult<Self> {
        let (mail, sent) = mail_service();
        let mut hooks = PgHookRegistry::new();
        let deps = ModelHookDeps::new().with_postgres(pool.clone());
        register_model_hooks(&mut hooks, &deps)?;
        hooks.register_additional(
            "UserNotificationRule",
            Arc::new(UserNotificationRuleAdminEmailHooks::with_mail_service(mail)),
        )?;
        let project = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
               VALUES ($1, 1, 'Ember & Ash', $2)"#,
        )
        .bind(project)
        .bind(format!("ember-{}", project.simple()))
        .execute(&pool)
        .await?;
        Ok(Self {
            service: PgService::new(
                Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
                PgServiceConfig {
                    hooks,
                    ..PgServiceConfig::default()
                },
            ),
            pool,
            project,
            sent,
        })
    }

    /// A member of the project who is paged at `{address}@example.com`.
    async fn person(&self, name: &str, address: &str) -> TestResult<Uuid> {
        let (user, team) = (Uuid::new_v4(), Uuid::new_v4());
        sqlx::query(
            r#"WITH "u" AS (
                   INSERT INTO "User" ("_id", "version", "name", "email", "slug")
                   VALUES ($1, 1, $2, $3 || '@example.com', $3)
               )
               INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
               VALUES ($4, 1, $5, $3, $3)"#,
        )
        .bind(user)
        .bind(name)
        .bind(address)
        .bind(team)
        .bind(self.project)
        .execute(&self.pool)
        .await?;
        sqlx::query(
            r#"WITH "m" AS (
                   INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId", "hasAcceptedInvitation")
                   VALUES ($1, 1, $2, $3, $4, true)
               )
               INSERT INTO "UserEmail" ("_id", "version", "projectId", "userId", "email", "verificationCode", "isVerified")
               VALUES ($4, 1, $2, $4, $5 || '@example.com', '123456', true)"#,
        )
        .bind(Uuid::new_v4())
        .bind(self.project)
        .bind(team)
        .bind(user)
        .bind(address)
        .execute(&self.pool)
        .await?;
        Ok(user)
    }

    /// A rule that emails `whose`, `minutes` after they are paged, written by `by`.
    async fn add(&self, by: &InteractionProps, whose: Uuid, minutes: u32) -> TestResult<Uuid> {
        let rule = json!({
            "projectId": self.project, "userId": whose, "userEmailId": whose,
            "ruleType": "When incident on-call policy is executed", "notifyAfterMinutes": minutes,
        });
        let made = self.service.create(rules()?, row(rule), by, vec![]).await?;
        let id = made.record["_id"].as_str().ok_or("the rule has no id")?;
        Ok(Uuid::parse_str(id)?)
    }

    /// `by` has every rule of the project that `query` finds email its person `minutes` after
    /// they are paged, `limit` of them at most.
    async fn change(
        &self,
        by: &InteractionProps,
        query: Value,
        minutes: u32,
        limit: u32,
    ) -> TestResult<u64> {
        let mut query = row(query);
        query.insert("projectId".to_string(), json!(self.project));
        let change = row(json!({ "notifyAfterMinutes": minutes }));
        let mut update = UpdateBy::new(query, change, by.clone());
        update.limit = limit;
        Ok(self.service.update_by(rules()?, update).await?)
    }

    async fn delete(&self, by: &InteractionProps, rule: Uuid) -> TestResult<u64> {
        let delete = DeleteBy::by_id(rule, by.clone());
        Ok(self.service.delete_by(rules()?, delete).await?)
    }

    /// Whom the next `emails` go to, each with its subject.
    async fn told(&self, emails: usize) -> Vec<(String, String)> {
        let sent = emails_sent(&self.sent, emails).await;
        sent.into_iter()
            .map(|email| (email.to, email.subject))
            .collect()
    }
}

const ADDED: &str = "Your on-call notification rules were added by an administrator";
const CHANGED: &str = "Your on-call notification rules were changed by an administrator";
const DELETED: &str = "Your on-call notification rules were deleted by an administrator";

/// Who did it, where, and what to do about it: names as they were typed, never as HTML.
#[tokio::test]
async fn a_person_is_told_who_changed_their_rules_and_where_to_look() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let rules = Rules::on(pool).await?;
    let ada = rules.person("Ada <i>Byron</i>", "ada").await?;
    let bo = rules.person("Bo", "bo").await?;
    let by_ada = owner(ada, rules.project);

    let rule = rules.add(&by_ada, bo, 0).await?;
    let sent = emails_sent(&rules.sent, 1).await;
    assert_eq!(
        (sent[0].to.as_str(), sent[0].subject.as_str()),
        ("bo@example.com", ADDED)
    );
    let page = format!("/dashboard/{}/user-settings/on-call-rules", rules.project);
    for said in [
        "Ada &lt;i&gt;Byron&lt;/i&gt; (ada@example.com) added your on-call notification rules in Ember &amp; Ash.",
        "review your rules now and tell your Project Owners",
        &page,
    ] {
        assert!(sent[0].html.contains(said), "{said}: {}", sent[0].html);
    }

    assert_eq!(rules.delete(&by_ada, rule).await?, 1);
    let sent = emails_sent(&rules.sent, 1).await;
    assert_eq!(
        (sent[0].to.as_str(), sent[0].subject.as_str()),
        ("bo@example.com", DELETED)
    );
    assert!(sent[0]
        .html
        .contains("you may no longer be notified when you are on call"));
    Ok(())
}

/// One request is one email to each of the people whose rules it wrote, and none to anybody
/// whose rules it only found.
#[tokio::test]
async fn a_request_is_one_email_to_each_person_whose_rules_it_wrote() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let rules = Rules::on(pool).await?;
    let ada = rules.person("Ada", "ada").await?;
    let bo = rules.person("Bo", "bo").await?;
    let cy = rules.person("Cy", "cy").await?;
    let root = InteractionProps::root();
    for (whose, minutes) in [(ada, 1), (bo, 1), (bo, 2), (bo, 3), (cy, 1)] {
        rules.add(&root, whose, minutes).await?;
    }

    let by_ada = owner(ada, rules.project);
    assert_eq!(rules.change(&by_ada, json!({}), 10, 100).await?, 5);
    let changed = |whose: &str| (format!("{whose}@example.com"), CHANGED.to_string());
    assert_eq!(rules.told(2).await, [changed("bo"), changed("cy")]);

    let of_others = json!({ "userId": { "_type": "Includes", "value": [bo, cy] } });
    assert_eq!(rules.change(&by_ada, of_others, 20, 1).await?, 1);
    let whose: String = sqlx::query_scalar(
        r#"SELECT "u"."name" FROM "UserNotificationRule" "r" JOIN "User" "u" ON "u"."_id" = "r"."userId"
           WHERE "r"."notifyAfterMinutes" = 20"#,
    )
    .fetch_one(&rules.pool)
    .await?;
    assert_eq!(rules.told(1).await, [changed(&whose.to_lowercase())]);
    Ok(())
}

/// Setting up one's own pages is no news to oneself. Neither OneUptime nor an API key is an
/// administrator: a rule goes with the address it used, and with its person when they leave.
#[tokio::test]
async fn nobody_is_told_of_their_own_change_or_of_oneuptimes() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let rules = Rules::on(pool).await?;
    let bo = rules.person("Bo", "bo").await?;
    let by_bo = owner(bo, rules.project);
    let api_key = InteractionProps {
        user_id: None,
        user_type: UserType::Api,
        api_key_id: Some(Uuid::new_v4().to_string()),
        ..by_bo.clone()
    };
    for by in [by_bo, InteractionProps::root(), api_key] {
        let rule = rules.add(&by, bo, 0).await?;
        let query = json!({ "_id": rule });
        assert_eq!(rules.change(&by, query, 5, 1).await?, 1);
        assert_eq!(rules.delete(&by, rule).await?, 1);
    }
    assert!(rules.told(0).await.is_empty());
    Ok(())
}
