//! Who is told that an exception was assigned to them, and what they are told.

use super::*;
use crate::executors::telemetry::assigned_exceptions::{
    exception_name, message_to, Assignment, Facts,
};
use crate::test_helpers::seed_person;
use crate::testing::run_owed_notices;
use crate::user_notifications::EVENT_EXCEPTION_ASSIGNED;
use ou_db_pg::{
    find_table, InteractionProps, PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor,
};
use ou_model_hooks::telemetry_exception::TelemetryExceptionHooks;
use ou_notifications::test_mail::TestMail;
use ou_testkit::TestPgDatabase;
use sqlx::PgPool;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

struct Shop {
    _database: TestPgDatabase,
    pool: PgPool,
    deps: ExecutorDeps,
    mail: TestMail,
    project: String,
    /// The service that sends the exceptions, which carries the label `payments`.
    service: String,
    payments: String,
    vault: String,
    /// The team everybody is on.
    members: String,
}

impl Shop {
    async fn new() -> TestResult<Option<Self>> {
        let Some((database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(None);
        };
        let project = seed_row(&pool, "", "Project", json!({ "name": "Shop" })).await?;
        let (deps, mail) = (test_deps(pool.clone()), TestMail::default());
        let mail_service = mail.service(Arc::clone(&deps.service));
        let label = |name: &'static str| {
            let row = json!({ "name": name, "color": "#64748b" });
            seed_row(&pool, &project, "Label", row)
        };
        let (payments, vault) = (label("Payments").await?, label("Vault").await?);
        let service = seed_row(&pool, &project, "Service", json!({ "name": "checkout" })).await?;
        let labelled = json!({ "serviceId": service, "labelId": payments });
        seed_row(&pool, &project, "ServiceLabel", labelled).await?;
        Ok(Some(Self {
            _database: database,
            deps: deps.with_mail_service(mail_service),
            mail,
            service,
            payments,
            vault,
            members: seed_row(&pool, &project, "Team", json!({ "name": "Members" })).await?,
            project,
            pool,
        }))
    }

    async fn add(&self, table: &str, row: Value) -> TestResult<String> {
        Ok(seed_row(&self.pool, &self.project, table, row).await?)
    }

    /// Somebody on the team "Members" and on a team of their own that holds `permissions`.
    async fn person(
        &self,
        name: &str,
        permissions: &[(Value, Option<&str>)],
    ) -> TestResult<String> {
        let person = seed_person(&self.pool, &self.project, name, permissions).await?;
        let member =
            json!({ "teamId": self.members, "userId": person, "hasAcceptedInvitation": true });
        self.add("TeamMember", member).await?;
        Ok(person)
    }

    /// An exception `by` assigned to the person or the team that `to` names.
    async fn assign(&self, name: &str, by: &str, to: Value) -> TestResult<String> {
        let exception = json!({
            "primaryEntityId": self.service, "fingerprint": Uuid::new_v4(), "exceptionType": name,
            "assignToUserId": to["assigneeUserId"], "assignToTeamId": to["assigneeTeamId"],
        });
        let exception = self.add("TelemetryException", exception).await?;
        let entry = json!({
            "telemetryExceptionId": exception, "activityType": "Assigned", "userId": by,
            "assigneeUserId": to["assigneeUserId"], "assigneeTeamId": to["assigneeTeamId"],
            "isAssigneeNotified": false,
        });
        self.add("TelemetryExceptionActivity", entry).await?;
        Ok(exception)
    }

    /// Runs the job, and what is owed once: why somebody could not be told.
    async fn run(&self) -> TestResult<Vec<String>> {
        send_assigned_exception_notifications(&self.deps, &JobDeadline::none()).await?;
        let mut jobs = DomainExecutorRegistry::ported_only();
        register(&mut jobs, &self.deps);
        Ok(run_owed_notices(&jobs, &self.pool).await?)
    }

    /// Whom one run mailed, and about what.
    async fn mailed(&self) -> TestResult<Vec<(String, String)>> {
        let before = self.mail.taken().len();
        let failures = self.run().await?;
        assert!(failures.is_empty(), "{failures:?}");
        let mut mailed = self.mail.taken().split_off(before);
        mailed.sort();
        Ok(mailed)
    }
}

fn whole(permission: &str) -> (Value, Option<&'static str>) {
    (json!({ "permission": permission }), None)
}

#[tokio::test]
async fn only_those_who_may_read_an_exception_are_told_it_was_assigned_to_them() -> TestResult {
    let Some(shop) = Shop::new().await? else {
        return Ok(());
    };
    let labelled = json!({ "permission": "TelemetryMember", "scope": "Labels" });
    let owned = (
        json!({ "permission": "TelemetryMember", "scope": "Owned" }),
        None,
    );
    let ana = shop.person("ana", &[whole("ProjectOwner")]).await?;
    shop.person("mia", &[whole("ProjectMember")]).await?;
    let payments = Some(shop.payments.as_str());
    shop.person("pat", &[(labelled.clone(), payments)]).await?;
    let olga = shop.person("olga", std::slice::from_ref(&owned)).await?;
    let owns = json!({ "serviceId": shop.service, "userId": olga });
    shop.add("ServiceOwnerUser", owns).await?;

    // These may not read it: a role without exceptions, another service's label, no service of
    // their own, a block.
    let billie = shop.person("billie", &[whole("BillingViewer")]).await?;
    let vera = shop
        .person("vera", &[(labelled, Some(shop.vault.as_str()))])
        .await?;
    let owen = shop.person("owen", &[owned]).await?;
    let block = json!({ "permission": "ReadTelemetryException", "isBlockPermission": true });
    let bob = shop
        .person("bob", &[whole("ProjectMember"), (block, None)])
        .await?;
    // This one may read it, and has turned these messages off.
    let nora = shop.person("nora", &[whole("ProjectMember")]).await?;
    let off =
        json!({ "userId": nora, "eventType": EVENT_EXCEPTION_ASSIGNED, "alertByEmail": false });
    shop.add("UserNotificationSetting", off).await?;
    // This one has left the project.
    let lee = shop.person("lee", &[whole("ProjectMember")]).await?;
    sqlx::query(r#"UPDATE "TeamMember" SET "deletedAt" = now() WHERE "userId" = $1::uuid"#)
        .bind(&lee)
        .execute(&shop.pool)
        .await?;

    let team = json!({ "assigneeTeamId": shop.members });
    shop.assign("ErrF", &ana, team).await?;
    let about = "Exception assigned to Members: ErrF".to_string();
    let told = ["mia", "olga", "pat"].map(|name| (format!("{name}@example.com"), about.clone()));
    assert_eq!(shop.mailed().await?, told);

    for person in [&billie, &vera, &owen, &bob, &nora, &lee, &ana] {
        let alone = json!({ "assigneeUserId": person });
        shop.assign("ErrA", &ana, alone).await?;
    }
    assert_eq!(shop.mailed().await?, []);
    Ok(())
}

/// Who had an exception is not told that it was given to a team, and who is on the team is.
#[tokio::test]
async fn an_exception_is_handed_from_a_person_to_a_team_and_back() -> TestResult {
    let Some(shop) = Shop::new().await? else {
        return Ok(());
    };
    let ana = shop.person("ana", &[whole("ProjectOwner")]).await?;
    let mia = shop.person("mia", &[whole("ProjectMember")]).await?;
    let mut nights = Vec::new();
    let night = shop.add("Team", json!({ "name": "Nights" })).await?;
    for name in ["pat", "zoe"] {
        let person = shop.person(name, &[whole("ProjectMember")]).await?;
        let member = json!({ "teamId": night, "userId": person, "hasAcceptedInvitation": true });
        shop.add("TeamMember", member).await?;
        nights.push((
            format!("{name}@example.com"),
            "Exception assigned to Nights: ErrG".to_string(),
        ));
    }
    let to_mia = json!({ "assigneeUserId": mia });
    let exception = Uuid::parse_str(&shop.assign("ErrG", &ana, to_mia).await?)?;
    let mias = [(
        "mia@example.com".to_string(),
        "Exception assigned to you: ErrG".to_string(),
    )];
    assert_eq!(shop.mailed().await?, mias);

    let mut hooks = PgHookRegistry::new();
    let of_exceptions = Arc::new(TelemetryExceptionHooks::new(None));
    hooks.register("TelemetryException", of_exceptions)?;
    let config = PgServiceConfig {
        hooks,
        ..PgServiceConfig::default()
    };
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(shop.pool.clone(), None)),
        config,
    );
    let exceptions = find_table("TelemetryException").ok_or("no such table")?;
    let mut by_ana = InteractionProps::root();
    by_ana.user_id = Some(ana);
    for (owner, told) in [
        (json!({ "assignToTeamId": night }), nights.as_slice()),
        (json!({ "assignToUserId": mia }), mias.as_slice()),
    ] {
        let owner = owner.as_object().cloned().unwrap_or_default();
        service
            .update_one_by_id(exceptions, exception, owner, None, &by_ana)
            .await?;
        assert_eq!(shop.mailed().await?, told);
    }
    Ok(())
}

#[tokio::test]
async fn an_assignment_that_was_taken_back_is_told_to_nobody() -> TestResult {
    let Some(shop) = Shop::new().await? else {
        return Ok(());
    };
    let ana = shop.person("ana", &[whole("ProjectOwner")]).await?;
    let mia = shop.person("mia", &[whole("ProjectMember")]).await?;
    let to_mia = json!({ "assigneeUserId": mia });
    let taken_back = shop.assign("ErrB", &ana, to_mia.clone()).await?;
    let handed_on = shop.assign("ErrC", &ana, to_mia.clone()).await?;
    shop.assign("ErrD", &ana, to_mia).await?;
    for (exception, now_with) in [(taken_back, None), (handed_on, Some(ana))] {
        sqlx::query(
            r#"UPDATE "TelemetryException" SET "assignToUserId" = $2::uuid WHERE "_id" = $1::uuid"#,
        )
        .bind(exception)
        .bind(now_with)
        .execute(&shop.pool)
        .await?;
    }

    let told = [("mia@example.com", "Exception assigned to you: ErrD")];
    assert_eq!(
        shop.mailed().await?,
        told.map(|(to, about)| (to.to_string(), about.to_string()))
    );
    assert_eq!(shop.mailed().await?, [], "each is told once");
    Ok(())
}

/// A database that fails for a moment takes nobody's message from them.
#[tokio::test]
async fn an_assignment_that_cannot_be_read_now_is_told_by_the_next_run() -> TestResult {
    let Some(shop) = Shop::new().await? else {
        return Ok(());
    };
    let ana = shop.person("ana", &[whole("ProjectOwner")]).await?;
    let mia = shop.person("mia", &[whole("ProjectMember")]).await?;
    let to_mia = json!({ "assigneeUserId": mia });
    shop.assign("ErrG", &ana, to_mia).await?;
    let rename = |from: &str, to: &str| {
        let sql = format!(r#"ALTER TABLE "{from}" RENAME TO "{to}""#);
        let pool = shop.pool.clone();
        async move { sqlx::raw_sql(sqlx::AssertSqlSafe(sql)).execute(&pool).await }
    };
    // What the message says, and what its person may read.
    for table in ["Project", "TeamPermission"] {
        rename(table, "NotReadable").await?;
        let failures = shop.run().await;
        rename("NotReadable", table).await?;
        assert_eq!(failures?.len(), 1, "{table}");
        assert!(shop.mail.taken().is_empty(), "{table}");
    }
    let told = (
        "mia@example.com".to_string(),
        "Exception assigned to you: ErrG".to_string(),
    );
    assert_eq!(shop.mailed().await?, [told]);
    assert_eq!(shop.mailed().await?, [], "each is told once");
    Ok(())
}

/// One person whose email is refused holds up nobody else, and whoever heard of it is not told
/// again with them.
#[tokio::test]
async fn whoever_could_not_be_told_of_an_assignment_is_told_by_a_later_run() -> TestResult {
    let Some(shop) = Shop::new().await? else {
        return Ok(());
    };
    let ana = shop.person("ana", &[whole("ProjectOwner")]).await?;
    for name in ["mia", "pat"] {
        shop.person(name, &[whole("ProjectMember")]).await?;
    }
    shop.mail.refuse_address("mia@example.com");
    let team = json!({ "assigneeTeamId": shop.members });
    shop.assign("ErrH", &ana, team).await?;

    let told = |name: &str| {
        let about = "Exception assigned to Members: ErrH";
        (format!("{name}@example.com"), about.to_string())
    };
    for _ in 0..2 {
        assert_eq!(shop.run().await?.len(), 1);
        assert_eq!(shop.mail.taken(), [told("pat")]);
    }
    shop.mail.take_every_address();
    assert_eq!(shop.mailed().await?, [told("mia")]);
    assert_eq!(shop.mailed().await?, [], "each is told once");
    Ok(())
}

#[test]
fn every_channel_says_what_was_assigned_by_whom_to_whom_and_in_which_project() {
    let [project, exception, person, team] = [1, 2, 3, 4].map(Uuid::from_u128);
    let url = format!("https://oneuptime.example.com/dashboard/{project}/exceptions/{exception}");
    let link = format!(r#"<a href="{url}">{url}</a>"#);
    let to_person = Assignment {
        project_id: project,
        telemetry_exception_id: exception,
        user_id: Some(Uuid::from_u128(6)),
        api_key_name: None,
        assignee_user_id: Some(person),
        assignee_team_id: Some(team),
    };
    let by_key_to_team = Assignment {
        user_id: None,
        api_key_name: Some("lab".to_string()),
        assignee_user_id: None,
        ..to_person.clone()
    };
    let facts = Facts {
        exception_type: Some("ErrA".to_string()),
        message: Some("<b>first</b> failed\nat checkout".to_string()),
        project_name: Some("Shop".to_string()),
        team_name: Some("Members".to_string()),
        assigned_by: None,
    };
    let by_ana = Facts {
        assigned_by: Some("Ana".to_string()),
        ..facts.clone()
    };
    let base_url = "https://oneuptime.example.com/";

    let told = message_to(person, &to_person, &by_ana, base_url);
    let subject = "Exception assigned to you: ErrA: <b>first</b> failed";
    assert_eq!(told.email_envelope.subject, subject);
    assert_eq!(told.email_envelope.vars["subject"], subject);
    assert_eq!(
        told.email_envelope.vars["message"],
        json!(format!("Ana assigned the exception ErrA: &lt;b&gt;first&lt;/b&gt; failed to you, in the project Shop. You can view it here: {link}"))
    );
    assert_eq!(told.sms_message, "OneUptime: An exception was assigned to you: ErrA: <b>first</b> failed. Turn off in User Settings > Notification Settings.");
    assert_eq!(told.call_message, "This is a message from OneUptime. Ana assigned an exception to you, in the project Shop. To unsubscribe from this notification go to User Settings in OneUptime Dashboard. Good bye.");
    assert_eq!(told.push_title, "Exception assigned to you");
    assert_eq!(
        told.push_body,
        "ErrA: <b>first</b> failed. Click to view it."
    );
    assert_eq!(told.push_url, Some(url.clone()));
    let name = r"ErrA: \<b>first\</b> failed";
    assert_eq!(
        told.workspace_markdown.unwrap_or_default(),
        format!("🔔 **Exception assigned to you: {name}**\n\nAna assigned the exception {name} to you, in the project Shop. [View the exception]({url})")
    );
    assert_eq!(told.about.team_id, None);

    let told = message_to(person, &by_key_to_team, &facts, base_url);
    assert_eq!(
        told.email_envelope.subject,
        "Exception assigned to Members: ErrA: <b>first</b> failed"
    );
    assert_eq!(
        told.email_envelope.vars["message"],
        json!(format!("The API key lab assigned the exception ErrA: &lt;b&gt;first&lt;/b&gt; failed to the team Members, which you are on, in the project Shop. You can view it here: {link}"))
    );
    assert_eq!(told.sms_message, "OneUptime: An exception was assigned to your team Members: ErrA: <b>first</b> failed. Turn off in User Settings > Notification Settings.");
    assert_eq!(told.call_message, "This is a message from OneUptime. The API key lab assigned an exception to the team Members, which you are on, in the project Shop. To unsubscribe from this notification go to User Settings in OneUptime Dashboard. Good bye.");
    assert_eq!(told.push_title, "Exception assigned to Members");
    assert_eq!(told.about.team_id, Some(team));
}

#[test]
fn an_exception_is_named_by_its_type_and_the_first_line_of_its_message() {
    assert_eq!(
        exception_name("TypeError", " x is undefined \r\n    at checkout.js:3"),
        "TypeError: x is undefined"
    );
    assert_eq!(exception_name("TypeError", ""), "TypeError");
    assert_eq!(exception_name("  ", "boom"), "boom");
    assert_eq!(exception_name("", " \nboom"), "An exception");
    let long = exception_name("E", &"a".repeat(200));
    assert_eq!(long, format!("E: {}…", "a".repeat(116)));
    assert_eq!(long.chars().count(), 120);
}
