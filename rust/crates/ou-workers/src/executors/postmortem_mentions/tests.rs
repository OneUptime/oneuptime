//! Who is told of a mention in a postmortem or in a comment on it, and what they are told.

use super::*;
use crate::catalog::DomainExecutorRegistry;
use crate::execution::DeadlineReason;
use crate::executors::incidents;
use crate::test_helpers::{seed_person, seed_row, test_deps};
use crate::testing::run_owed_notices;
use ou_notifications::test_mail::TestMail;
use ou_testkit::TestPgDatabase;
use serde_json::json;
use sqlx::PgPool;
use std::sync::Arc;
use std::time::Duration;
use tokio::time::sleep;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

struct Shop {
    _database: TestPgDatabase,
    pool: PgPool,
    deps: ExecutorDeps,
    mail: TestMail,
    project: String,
    /// "Checkout is down", which carries the label "Payments".
    incident: String,
    payments: String,
    vault: String,
}

impl Shop {
    async fn new() -> TestResult<Option<Self>> {
        let Some((database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(None);
        };
        let project = seed_row(&pool, "", "Project", json!({ "name": "Shop" })).await?;
        let (deps, mail) = (test_deps(pool.clone()), TestMail::default());
        let mail_service = mail.service(Arc::clone(&deps.service));
        let named = |table: &'static str, name: &'static str| {
            let mut row = json!({ "name": name, "color": "#64748b" });
            // Severities and states stand in an order, labels do not.
            if table != "Label" {
                row["order"] = json!(1);
            }
            seed_row(&pool, &project, table, row)
        };
        let (payments, vault) = (
            named("Label", "Payments").await?,
            named("Label", "Vault").await?,
        );
        let incident = json!({
            "title": "Checkout is down", "incidentNumber": 5,
            "incidentSeverityId": named("IncidentSeverity", "Critical").await?,
            "currentIncidentStateId": named("IncidentState", "Open").await?,
        });
        let incident = seed_row(&pool, &project, "Incident", incident).await?;
        let labelled = json!({ "incidentId": incident, "labelId": payments });
        seed_row(&pool, &project, "IncidentLabel", labelled).await?;
        Ok(Some(Self {
            _database: database,
            deps: deps.with_mail_service(mail_service),
            mail,
            incident,
            payments,
            vault,
            project,
            pool,
        }))
    }

    async fn person(
        &self,
        name: &str,
        permissions: &[(Value, Option<&str>)],
    ) -> TestResult<String> {
        Ok(seed_person(&self.pool, &self.project, name, permissions).await?)
    }

    /// `by` writes `note`, a comment on the postmortem that mentions `people`.
    async fn comment(&self, note: &str, by: &str, people: &[&String]) -> TestResult<String> {
        let comment = json!({
            "incidentId": self.incident, "createdByUserId": by, "note": note,
            "mentionedUserIds": people, "notifiedUserIds": [],
            "isMentionNotificationPending": true, "isResolved": false,
        });
        Ok(seed_row(
            &self.pool,
            &self.project,
            "IncidentPostmortemComment",
            comment,
        )
        .await?)
    }

    /// An editing session of the postmortem itself, in which `by` mentioned `people`, was closed.
    async fn session(&self, by: &str, people: &[&String]) -> TestResult {
        let mentioned = PostmortemMentionDispatch {
            project_id: self.project.clone(),
            incident_id: self.incident.clone(),
            mentioned_by_user_id: Some(by.to_string()),
            user_ids: people.iter().map(|person| person.to_string()).collect(),
            context_text: "Is this the root cause?".to_string(),
        };
        let name = Uuid::new_v4().to_string();
        mentioned.owed(name).write_down(&self.pool).await?;
        Ok(())
    }

    /// One run of the job, and of each notice that is owed then: how many comments it took, whom
    /// the notices mailed, and how many of them are not told to everybody.
    async fn run(&self, deadline: &JobDeadline) -> TestResult<(u64, Vec<String>, usize)> {
        let before = self.mail.taken().len();
        let taken = send_postmortem_mention_notifications(&self.deps, deadline).await?;
        let mut jobs = DomainExecutorRegistry::ported_only();
        incidents::register(&mut jobs, &self.deps);
        let failures = run_owed_notices(&jobs, &self.pool).await?;
        let mailed = self.mail.taken().split_off(before);
        let mut names: Vec<String> = mailed
            .into_iter()
            .map(|(to, _)| to.replace("@example.com", ""))
            .collect();
        names.sort();
        Ok((taken, names, failures.len()))
    }
}

/// What a run says that took `comments` and mailed `people`.
fn told(comments: u64, people: &[&str]) -> (u64, Vec<String>, usize) {
    let people = people.iter().map(|name| name.to_string()).collect();
    (comments, people, 0)
}

fn whole(permission: &str) -> (Value, Option<&'static str>) {
    (json!({ "permission": permission }), None)
}

#[tokio::test]
async fn only_those_who_may_read_the_incident_are_told_of_a_mention() -> TestResult {
    let Some(shop) = Shop::new().await? else {
        return Ok(());
    };
    let labelled = json!({ "permission": "IncidentMember", "scope": "Labels" });
    let ana = shop.person("ana", &[whole("ProjectOwner")]).await?;
    let mia = shop.person("mia", &[whole("ProjectMember")]).await?;
    let payments = Some(shop.payments.as_str());
    let pat = shop.person("pat", &[(labelled.clone(), payments)]).await?;
    // These may not read it: a role without incidents, another label, a block, no role at all.
    let billie = shop.person("billie", &[whole("BillingViewer")]).await?;
    let vault = Some(shop.vault.as_str());
    let vera = shop.person("vera", &[(labelled, vault)]).await?;
    let block = json!({ "permission": "ReadProjectIncident", "isBlockPermission": true });
    let bob = shop
        .person("bob", &[whole("ProjectMember"), (block, None)])
        .await?;
    let nils = shop.person("nils", &[]).await?;
    // This one may read it, and has turned these messages off.
    let nora = shop.person("nora", &[whole("ProjectMember")]).await?;
    let off =
        json!({ "userId": nora, "eventType": EVENT_POSTMORTEM_MENTION, "alertByEmail": false });
    seed_row(&shop.pool, &shop.project, "UserNotificationSetting", off).await?;

    let everybody = [&ana, &mia, &pat, &billie, &vera, &bob, &nils, &nora];
    let no_end = JobDeadline::none();
    shop.comment("Is this the root cause?", &ana, &everybody)
        .await?;
    assert_eq!(shop.run(&no_end).await?, told(1, &["mia", "pat"]));
    shop.session(&ana, &everybody).await?;
    assert_eq!(shop.run(&no_end).await?, told(0, &["mia", "pat"]));

    // Now it is private: its owner and the project's owner may read it still.
    let owns = json!({ "incidentId": shop.incident, "userId": pat });
    seed_row(&shop.pool, &shop.project, "IncidentOwnerUser", owns).await?;
    sqlx::query(r#"UPDATE "Incident" SET "isPrivate" = TRUE"#)
        .execute(&shop.pool)
        .await?;
    shop.comment("And this?", &mia, &everybody).await?;
    assert_eq!(shop.run(&no_end).await?, told(1, &["ana", "pat"]));
    shop.session(&mia, &everybody).await?;
    assert_eq!(shop.run(&no_end).await?, told(0, &["ana", "pat"]));
    Ok(())
}

/// A database that fails for a moment takes nobody's message from them.
#[tokio::test]
async fn a_mention_that_cannot_be_read_now_is_told_by_the_next_run() -> TestResult {
    let Some(shop) = Shop::new().await? else {
        return Ok(());
    };
    let ana = shop.person("ana", &[whole("ProjectOwner")]).await?;
    let mia = shop.person("mia", &[whole("ProjectMember")]).await?;
    shop.comment("Is this the root cause?", &ana, &[&mia])
        .await?;
    shop.session(&ana, &[&mia]).await?;
    let no_end = JobDeadline::none();
    let rename = |from: &str, to: &str| {
        let sql = format!(r#"ALTER TABLE "{from}" RENAME TO "{to}""#);
        let pool = shop.pool.clone();
        async move { sqlx::raw_sql(sqlx::AssertSqlSafe(sql)).execute(&pool).await }
    };
    // What the message says, and what its person may read.
    for table in ["Project", "TeamPermission"] {
        rename(table, "NotReadable").await?;
        let run = shop.run(&no_end).await;
        rename("NotReadable", table).await?;
        let (_, mailed, failures) = run?;
        assert_eq!((mailed.len(), failures), (0, 2), "{table}");
    }
    assert_eq!(shop.run(&no_end).await?, told(0, &["mia", "mia"]));
    assert_eq!(shop.run(&no_end).await?, told(0, &[]), "each is told once");
    Ok(())
}

/// Somebody whose email is refused holds up nobody else, and hears of what still mentions them.
#[tokio::test]
async fn whoever_could_not_be_told_of_a_mention_is_told_by_a_later_run() -> TestResult {
    let Some(shop) = Shop::new().await? else {
        return Ok(());
    };
    let ana = shop.person("ana", &[whole("ProjectOwner")]).await?;
    let mia = shop.person("mia", &[whole("ProjectMember")]).await?;
    let pat = shop.person("pat", &[whole("ProjectMember")]).await?;
    shop.mail.refuse_address("mia@example.com");
    shop.comment("Is this the root cause?", &ana, &[&mia, &pat])
        .await?;
    let deleted = shop.comment("Never mind.", &ana, &[&mia]).await?;
    shop.session(&ana, &[&mia, &pat]).await?;
    let no_end = JobDeadline::none();
    let (taken, mailed, failures) = shop.run(&no_end).await?;
    assert_eq!((taken, failures), (2, 3));
    assert_eq!(mailed, ["pat", "pat"]);

    sqlx::query(
        r#"UPDATE "IncidentPostmortemComment" SET "deletedAt" = now() WHERE "_id" = $1::uuid"#,
    )
    .bind(deleted)
    .execute(&shop.pool)
    .await?;
    shop.mail.take_every_address();
    assert_eq!(shop.run(&no_end).await?, told(0, &["mia", "mia"]));
    assert_eq!(shop.run(&no_end).await?, told(0, &[]), "each is told once");
    Ok(())
}

/// The run's time is over while it notes the first comment.
#[tokio::test]
async fn a_mention_the_run_has_no_time_for_is_told_by_the_next_run() -> TestResult {
    let Some(shop) = Shop::new().await? else {
        return Ok(());
    };
    let ana = shop.person("ana", &[whole("ProjectOwner")]).await?;
    let mia = shop.person("mia", &[whole("ProjectMember")]).await?;
    let pat = shop.person("pat", &[whole("ProjectMember")]).await?;
    for (person, at) in [
        (&mia, "2026-01-01T00:00:00Z"),
        (&pat, "2026-01-02T00:00:00Z"),
    ] {
        let comment = shop
            .comment("Is this the root cause?", &ana, &[person])
            .await?;
        sqlx::query(
            r#"UPDATE "IncidentPostmortemComment" SET "createdAt" = $2::timestamptz
               WHERE "_id" = $1::uuid"#,
        )
        .bind(comment)
        .bind(at)
        .execute(&shop.pool)
        .await?;
    }

    // Until its time is over, the run waits to note the first of them.
    let deadline = JobDeadline::none();
    let mut comments = shop.pool.begin().await?;
    sqlx::raw_sql(r#"LOCK TABLE "IncidentPostmortemComment" IN SHARE MODE"#)
        .execute(&mut *comments)
        .await?;
    let time_is_over = async {
        let waits = r#"SELECT EXISTS (
            SELECT 1 FROM pg_locks l JOIN pg_database d ON d.oid = l.database
            WHERE NOT l.granted AND d.datname = current_database())"#;
        while !sqlx::query_scalar::<_, bool>(waits)
            .fetch_one(&shop.pool)
            .await?
        {
            sleep(Duration::from_millis(5)).await;
        }
        deadline.end(DeadlineReason::Timeout(
            "The run took too long.".to_string(),
        ));
        comments.rollback().await?;
        TestResult::Ok(())
    };
    let (run, ()) = tokio::try_join!(shop.run(&deadline), time_is_over)?;
    assert_eq!(run, told(1, &["mia"]));
    assert_eq!(shop.run(&JobDeadline::none()).await?, told(1, &["pat"]));
    Ok(())
}

/// Somebody is added to a comment while those it mentioned before are told.
#[tokio::test]
async fn whoever_is_added_to_a_comment_while_it_is_told_is_told_too() -> TestResult {
    let Some(shop) = Shop::new().await? else {
        return Ok(());
    };
    let ana = shop.person("ana", &[whole("ProjectOwner")]).await?;
    let mia = shop.person("mia", &[whole("ProjectMember")]).await?;
    let pat = shop.person("pat", &[whole("ProjectMember")]).await?;
    shop.comment("Whose change was it?", &ana, &[&mia]).await?;
    let edit = format!(
        r#"CREATE FUNCTION add_pat() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN
               UPDATE "IncidentPostmortemComment"
               SET "mentionedUserIds" = "mentionedUserIds" || '["{pat}"]'::jsonb,
                   "isMentionNotificationPending" = TRUE
               WHERE NOT "mentionedUserIds" ? '{pat}';
               RETURN NEW;
           END $$;
           CREATE TRIGGER add_pat AFTER INSERT ON "UserNotificationSetting"
               FOR EACH ROW EXECUTE FUNCTION add_pat()"#
    );
    sqlx::raw_sql(sqlx::AssertSqlSafe(edit))
        .execute(&shop.pool)
        .await?;

    let mut told = Vec::new();
    for _ in 0..3 {
        let (_, mailed, failures) = shop.run(&JobDeadline::none()).await?;
        assert_eq!(failures, 0);
        told.extend(mailed);
    }
    told.sort();
    assert_eq!(told, ["mia", "pat"]);
    Ok(())
}

#[test]
fn every_channel_says_who_mentioned_them_where_and_in_which_project() {
    let [project, incident, person] = [1, 2, 3].map(Uuid::from_u128);
    let url = format!(
        "https://oneuptime.example.com/dashboard/{project}/incidents/{incident}/postmortem"
    );
    let link = format!(r#"<a href="{url}">{url}</a>"#);
    let in_a_comment = Mentions {
        project_id: project,
        incident_id: incident,
        by: Some(Uuid::from_u128(4)),
        people: vec![person],
        place: Place::Comment,
        text: "Is <b>this</b>\n\n  the root cause?".to_string(),
    };
    let facts = Facts {
        title: Some("Checkout is down".to_string()),
        number: Some(5),
        number_with_prefix: None,
        project_name: Some("Shop".to_string()),
        mentioned_by: Some("Ana".to_string()),
    };
    let base_url = "https://oneuptime.example.com/";

    let told = message_to(person, &in_a_comment, &facts, base_url);
    let subject = "Ana mentioned you in the postmortem of Incident #5 (Checkout is down)";
    assert_eq!(told.email_envelope.subject, subject);
    assert_eq!(told.email_envelope.vars["subject"], subject);
    assert_eq!(
        told.email_envelope.vars["message"],
        json!(format!("Ana mentioned you in a comment on the postmortem of Incident #5 (Checkout is down), in the project Shop: &quot;Is &lt;b&gt;this&lt;/b&gt; the root cause?&quot; You can open the postmortem here: {link}"))
    );
    assert_eq!(told.sms_message, "OneUptime: Ana mentioned you in the postmortem of Incident #5 (Checkout is down). Turn off in User Settings > Notification Settings.");
    assert_eq!(told.call_message, "This is a message from OneUptime. Ana mentioned you in the postmortem of Incident #5, in the project Shop. To unsubscribe from this notification go to User Settings in OneUptime Dashboard. Good bye.");
    assert_eq!(told.push_title, "Ana mentioned you");
    assert_eq!(
        told.push_body,
        "Incident #5 (Checkout is down): Is <b>this</b> the root cause?"
    );
    assert_eq!(told.push_url, Some(url.clone()));
    assert!(told.whatsapp.is_none());
    assert_eq!(
        told.workspace_markdown.unwrap_or_default(),
        format!("🔔 **Ana mentioned you in the postmortem of Incident #5 (Checkout is down)**\n\nAna mentioned you in a comment on the postmortem of Incident #5 (Checkout is down), in the project Shop: \"Is \\<b>this\\</b> the root cause?\" [Open the postmortem]({url})")
    );
    assert_eq!(told.about.incident_id, Some(incident));

    // Without words to quote, by somebody who is gone, about an incident with a prefix.
    let in_the_text = Mentions {
        by: None,
        place: Place::Postmortem,
        text: " \n ".to_string(),
        ..in_a_comment
    };
    let facts = Facts {
        number_with_prefix: Some("INC-5".to_string()),
        mentioned_by: None,
        ..facts
    };
    let told = message_to(person, &in_the_text, &facts, base_url);
    assert_eq!(
        told.email_envelope.vars["message"],
        json!(format!("Someone mentioned you in the postmortem of Incident INC-5 (Checkout is down), in the project Shop. You can open the postmortem here: {link}"))
    );
    assert_eq!(
        told.push_body,
        "In the postmortem of Incident INC-5 (Checkout is down). Click to open it."
    );
}

#[test]
fn a_message_quotes_the_words_on_one_line_and_no_more_than_280_characters() {
    assert_eq!(
        excerpt("  Is this\r\n\n the root cause? "),
        "Is this the root cause?"
    );
    assert_eq!(excerpt(&"a".repeat(280)), "a".repeat(280));
    let long = excerpt(&format!("{} {}", "a".repeat(278), "b".repeat(10)));
    assert_eq!(long, format!("{}…", "a".repeat(278)));
}
