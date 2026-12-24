//! Who is told of a mention in a postmortem or in a comment on it, and what they are told.

use super::*;
use crate::execution::DeadlineReason;
use crate::notices_on_their_way;
use crate::test_helpers::{capture_mail_service, seed_person, seed_row, test_deps, CapturedEmails};
use chrono::Utc;
use ou_realtime::postmortem::{PgPostmortemDocumentStore, PostmortemDocumentStore as _};
use ou_testkit::TestPgDatabase;
use sqlx::PgPool;
use std::sync::Arc;
use std::time::Duration;
use tokio::time::sleep;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

struct Shop {
    _database: TestPgDatabase,
    pool: PgPool,
    deps: ExecutorDeps,
    mails: CapturedEmails,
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
        let (mail_service, mails) = capture_mail_service(&pool, false);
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
            deps: test_deps(pool.clone()).with_mail_service(mail_service),
            mails,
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

    /// The names of those who were mailed since this was asked last.
    async fn mailed(&self) -> Vec<String> {
        notices_on_their_way::finish().await;
        let sent = std::mem::take(&mut *self.mails.lock().await);
        let mut names: Vec<String> = sent
            .into_iter()
            .map(|(to, _, _)| to.replace("@example.com", ""))
            .collect();
        names.sort();
        names
    }

    /// One run of the job: how many comments it took, whom it mailed, and what failed.
    async fn run(&self, deadline: &JobDeadline) -> TestResult<(u64, Vec<String>, Option<String>)> {
        let report = CronRunReport::new();
        let taken = send_postmortem_mention_notifications(&self.deps, deadline, &report).await?;
        let failure = report.into_failure().map(|failure| failure.to_string());
        Ok((taken, self.mailed().await, failure))
    }

    /// One run of the job that settles the postmortems themselves: whom it mailed.
    async fn settle(&self) -> TestResult<Vec<String>> {
        let notifier = WorkerPostmortemMentionNotifier::new(self.deps.clone());
        let store = PgPostmortemDocumentStore::new(self.pool.clone())
            .with_mention_notifier(Arc::new(notifier));
        let now = Utc::now();
        store
            .settle_due_documents(now, now, 10)
            .await
            .map_err(|refusal| format!("{refusal:?}"))?;
        Ok(self.mailed().await)
    }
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
    let notifier = WorkerPostmortemMentionNotifier::new(shop.deps.clone());
    let in_the_text = PostmortemMentionDispatch {
        project_id: shop.project.clone(),
        incident_id: shop.incident.clone(),
        mentioned_by_user_id: Some(ana.clone()),
        user_ids: everybody.map(String::clone).to_vec(),
        context_text: "Is this the root cause?".to_string(),
    };
    shop.comment("Is this the root cause?", &ana, &everybody)
        .await?;
    let told = shop.run(&JobDeadline::none()).await?;
    assert_eq!(told, (1, vec!["mia".to_string(), "pat".to_string()], None));
    notifier.prepare(&in_the_text).await?.await;
    assert_eq!(shop.mailed().await, ["mia", "pat"]);

    // Now it is private: its owner and the project's owner may read it still.
    let owns = json!({ "incidentId": shop.incident, "userId": pat });
    seed_row(&shop.pool, &shop.project, "IncidentOwnerUser", owns).await?;
    sqlx::query(r#"UPDATE "Incident" SET "isPrivate" = TRUE"#)
        .execute(&shop.pool)
        .await?;
    shop.comment("And this?", &mia, &everybody).await?;
    let told = shop.run(&JobDeadline::none()).await?;
    assert_eq!(told, (1, vec!["ana".to_string(), "pat".to_string()], None));
    let by_mia = PostmortemMentionDispatch {
        mentioned_by_user_id: Some(mia),
        ..in_the_text
    };
    notifier.prepare(&by_mia).await?.await;
    assert_eq!(shop.mailed().await, ["ana", "pat"]);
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
    // An editing session of the postmortem itself was closed, and nobody was told yet.
    sqlx::query(
        r#"INSERT INTO "ou_postmortem_mentions"
             ("project_id", "incident_id", "mentioned_by", "people", "context")
           VALUES ($1::uuid, $2::uuid, $3::uuid, ARRAY[$4::uuid], 'Is this the root cause?')"#,
    )
    .bind(&shop.project)
    .bind(&shop.incident)
    .bind(&ana)
    .bind(&mia)
    .execute(&shop.pool)
    .await?;
    let rename = |from: &str, to: &str| {
        let sql = format!(r#"ALTER TABLE "{from}" RENAME TO "{to}""#);
        let pool = shop.pool.clone();
        async move { sqlx::raw_sql(sqlx::AssertSqlSafe(sql)).execute(&pool).await }
    };
    // What the message says, and what its person may read.
    for table in ["Project", "TeamPermission"] {
        rename(table, "NotReadable").await?;
        let run = shop.run(&JobDeadline::none()).await;
        let settled = shop.settle().await;
        rename("NotReadable", table).await?;
        let (taken, mailed, failure) = run?;
        assert_eq!((taken, mailed.len()), (0, 0), "{table}");
        assert!(failure.is_some(), "{table}");
        assert_eq!(settled?.len(), 0, "{table}");
    }
    let told = shop.run(&JobDeadline::none()).await?;
    assert_eq!(told, (1, vec!["mia".to_string()], None));
    assert_eq!(shop.settle().await?, ["mia"]);
    let again = shop.run(&JobDeadline::none()).await?;
    assert_eq!(again, (0, Vec::new(), None), "each is told once");
    assert_eq!(shop.settle().await?.len(), 0, "each is told once");
    Ok(())
}

/// The run's time is over while it tells of the first comment.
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

    // Until its time is over, the run waits for what the first of them has switched on.
    let deadline = JobDeadline::none();
    let mut settings = shop.pool.begin().await?;
    sqlx::raw_sql(r#"LOCK TABLE "UserNotificationSetting""#)
        .execute(&mut *settings)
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
        settings.rollback().await?;
        TestResult::Ok(())
    };
    let (told, ()) = tokio::try_join!(shop.run(&deadline), time_is_over)?;
    assert_eq!(told, (1, vec!["mia".to_string()], None));
    let told = shop.run(&JobDeadline::none()).await?;
    assert_eq!(told, (1, vec!["pat".to_string()], None));
    Ok(())
}

/// Somebody is added to a comment while the run reads what those it mentioned may read.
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
        let (_, mailed, failure) = shop.run(&JobDeadline::none()).await?;
        assert_eq!(failure, None);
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
