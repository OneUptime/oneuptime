//! Who a page's report goes to, and how each of them stops it: the report is a choice of its own,
//! beside what else they hear about (#12474).

use super::deliveries::page_has_its_own_mail_server;
use super::next_reports::every;
use super::subscribed::{merged, waiting, Subscribed, TestResult};
use super::*;

impl Subscribed {
    /// A subscriber by email, with the columns of `with` on top.
    async fn reads_at(&self, address: &str, with: Value) -> TestResult<Uuid> {
        let reader = merged(json!({ "subscriberEmail": address }), with);
        self.subscriber(reader, false).await
    }

    /// Makes a report of the page due, and sends the reports that are. Every email that went out
    /// since the last time: to whom, and its HTML, in the order of the addresses.
    async fn report(&self) -> TestResult<Vec<(String, String)>> {
        sqlx::query(
            r#"UPDATE "StatusPage"
               SET "isReportEnabled" = TRUE, "reportRecurringInterval" = $1,
                   "sendNextReportBy" = NOW() - INTERVAL '1 minute'
               WHERE "_id" = $2"#,
        )
        .bind(every("Day", 1))
        .bind(self.page)
        .execute(&self.pool)
        .await?;
        let sent = send_status_page_reports(&self.deps, &JobDeadline::none()).await?;
        assert_eq!(sent, 1);
        let emails = std::mem::take(&mut *self.emails.lock().await);
        let mut emails: Vec<_> = emails.into_iter().map(|(to, _, html)| (to, html)).collect();
        emails.sort();
        Ok(emails)
    }
}

/// The addresses of `emails`.
fn addresses(emails: &[(String, String)]) -> Vec<&str> {
    emails.iter().map(|(to, _)| to.as_str()).collect()
}

/// Whatever they picked before there was a report to pick, everyone goes on getting it until they
/// turn it off; and whoever turns it off goes on hearing about incidents.
#[tokio::test]
async fn a_report_goes_to_everyone_who_did_not_turn_it_off() -> TestResult {
    let Some(shop) = Subscribed::new().await? else {
        return Ok(());
    };
    sqlx::query(r#"UPDATE "StatusPage" SET "allowSubscribersToChooseEventTypes" = TRUE"#)
        .execute(&shop.pool)
        .await?;
    // The kinds of event these picked, before the report was one more thing to choose.
    for (address, events) in [
        ("incidents@example.com", json!(["Incident"])),
        ("maintenance@example.com", json!(["Scheduled Event"])),
        ("nothing-picked@example.com", json!([])),
    ] {
        let picked = json!({
            "isSubscribedToAllEventTypes": false, "statusPageEventTypes": events,
        });
        shop.reads_at(address, picked).await?;
    }
    let off = json!({ "isSubscribedToReports": false });
    shop.reads_at("no-reports@example.com", off).await?;
    // Nobody else is sent one: they left, never confirmed, or read no email.
    let left = json!({ "isUnsubscribed": true });
    shop.reads_at("left@example.com", left).await?;
    let unconfirmed = json!({ "isSubscriptionConfirmed": false });
    shop.reads_at("unconfirmed@example.com", unconfirmed)
        .await?;
    let by_text = json!({ "subscriberPhone": "+15555550123" });
    shop.subscriber(by_text, false).await?;

    let emails = shop.report().await?;
    assert_eq!(
        addresses(&emails),
        [
            "incidents@example.com",
            "maintenance@example.com",
            "nothing-picked@example.com",
            "reader@example.com",
        ]
    );

    let created = SubscriberNotificationJobKind::IncidentCreated;
    shop.incident(waiting(created)).await?;
    shop.told_by(created).await?;
    let mut told: Vec<String> = shop.emailed().await.into_iter().map(|(to, _)| to).collect();
    told.sort();
    assert_eq!(
        told,
        [
            "incidents@example.com",
            "no-reports@example.com",
            "reader@example.com",
        ]
    );
    Ok(())
}

/// Turned off by every reader, the report is sent to nobody: that is no failure, and the next one
/// is still to come.
#[tokio::test]
async fn a_report_nobody_wants_is_sent_to_nobody_and_is_no_failure() -> TestResult {
    let Some(shop) = Subscribed::new().await? else {
        return Ok(());
    };
    let everyone = |gets_it: bool| {
        sqlx::query(r#"UPDATE "StatusPageSubscriber" SET "isSubscribedToReports" = $1"#)
            .bind(gets_it)
            .execute(&shop.pool)
    };
    everyone(false).await?;
    let emails = shop.report().await?;
    assert!(emails.is_empty(), "{emails:?}");
    let next: DateTime<Utc> =
        sqlx::query_scalar(r#"SELECT "sendNextReportBy" FROM "StatusPage" WHERE "_id" = $1"#)
            .bind(shop.page)
            .fetch_one(&shop.pool)
            .await?;
    assert!(next > Utc::now(), "{next}");
    assert_eq!(undelivered_report(&shop.pool, shop.page).await?, None);

    // Wanted again, the next one comes.
    everyone(true).await?;
    assert_eq!(addresses(&shop.report().await?), ["reader@example.com"]);
    Ok(())
}

/// More readers than one batch holds: a batch in which nobody wants the report is not the last.
#[tokio::test]
async fn a_batch_of_readers_who_want_no_report_does_not_end_it() -> TestResult {
    let Some(shop) = Subscribed::new().await? else {
        return Ok(());
    };
    sqlx::query(r#"DELETE FROM "StatusPageSubscriber""#)
        .execute(&shop.pool)
        .await?;
    // By their ids, a whole batch of them comes before the one who wants it.
    sqlx::query(
        r#"INSERT INTO "StatusPageSubscriber" (
               "_id", "version", "projectId", "statusPageId", "subscriberEmail",
               "isSubscriptionConfirmed", "isSubscribedToReports"
           )
           SELECT LPAD(TO_HEX(n), 32, '0')::uuid, 1, $1, $2, 'reader-' || n || '@example.com',
                  TRUE, n > $3
           FROM generate_series(1, $3 + 1) AS n"#,
    )
    .bind(shop.project)
    .bind(shop.page)
    .bind(i32::try_from(SUBSCRIBER_BATCH_SIZE)?)
    .execute(&shop.pool)
    .await?;
    let last = format!("reader-{}@example.com", SUBSCRIBER_BATCH_SIZE + 1);
    assert_eq!(addresses(&shop.report().await?), [last.as_str()]);
    Ok(())
}

/// Each report ends with two ways out, of the reader's own subscription and in their language: to
/// the page where the report alone is stopped, and to leaving altogether.
#[tokio::test]
async fn each_report_leads_its_reader_to_their_own_subscription() -> TestResult {
    let Some(shop) = Subscribed::new().await? else {
        return Ok(());
    };
    let shop = shop.with_settings(&[("HTTP_PROTOCOL", "https"), ("HOST", "oneuptime.test")]);
    let mut readers = Vec::new();
    for (language, token) in [
        ("ar", "a1".repeat(32)),
        ("de", "b2".repeat(32)),
        ("en", "c3".repeat(32)),
    ] {
        let address = format!("in-{language}@example.com");
        let with = json!({ "language": language, "unsubscribeToken": token });
        let id = shop.reads_at(&address, with).await?;
        readers.push((language, address, format!("{id}-{token}")));
    }

    let emails = shop.report().await?;
    let page = format!("https://oneuptime.test/status-page/{}", shop.page);
    for (language, address, subscription) in readers {
        let (_, html) = emails
            .iter()
            .find(|(to, _)| *to == address)
            .ok_or_else(|| format!("nothing to {address}"))?;
        let words = ServerTranslator::for_reader(Some(language));
        let mut last = 0;
        for text in [
            format!("href=\"{page}/update-subscription/{subscription}\""),
            words.translate_text("Manage Subscription"),
            words.translate_text("Stop this report and keep the other updates from this status page."),
            format!("href=\"{page}/unsubscribe/{subscription}\""),
            words.translate_text("Unsubscribe"),
            words.translate_text(
                "Stop every update from this status page, this report included. You will be asked to confirm.",
            ),
        ] {
            let at = html
                .find(&text)
                .ok_or_else(|| format!("{language}: no {text}: {html}"))?;
            assert!(at > last, "{language}: {text}: {html}");
            last = at;
        }
        // Nobody else's subscription.
        assert_eq!(html.matches("/update-subscription/").count(), 1, "{html}");
        assert_eq!(html.matches("/unsubscribe/").count(), 1, "{html}");
    }
    Ok(())
}

/// The page's own report template leads there too, wherever it places the link.
#[tokio::test]
async fn a_page_s_own_report_template_is_given_the_link() -> TestResult {
    let Some(shop) = Subscribed::new().await? else {
        return Ok(());
    };
    let shop = shop.with_settings(&[("HTTP_PROTOCOL", "https"), ("HOST", "oneuptime.test")]);
    page_has_its_own_mail_server(&shop, "status@example.com").await?;
    let template = json!({
        "templateName": "Report",
        "eventType": "Subscriber Report",
        "notificationMethod": "Email",
        "emailSubject": "Our month",
        "templateBody": "stop: {{manageSubscriptionUrl}} leave: {{unsubscribeUrl}}",
    });
    let template = shop
        .row("StatusPageSubscriberNotificationTemplate", template)
        .await?;
    let linked = json!({
        "statusPageId": shop.page,
        "statusPageSubscriberNotificationTemplateId": template,
    });
    let link = "StatusPageSubscriberNotificationTemplateStatusPage";
    shop.row(link, linked).await?;
    let token = "ab".repeat(32);
    let with = json!({ "unsubscribeToken": token });
    let id = shop.reads_at("own@example.com", with).await?;

    let emails = shop.report().await?;
    let (_, html) = emails
        .iter()
        .find(|(to, _)| to == "own@example.com")
        .ok_or("nothing to them")?;
    let page = format!("https://oneuptime.test/status-page/{}", shop.page);
    let links = format!(
        "stop: {page}/update-subscription/{id}-{token} leave: {page}/unsubscribe/{id}-{token}"
    );
    assert!(html.contains(&links), "{html}");
    Ok(())
}

/// A test report goes to someone of the team and belongs to no subscription: it shows neither link.
#[tokio::test]
async fn a_test_report_offers_no_way_out_of_a_subscription() -> TestResult {
    let Some(shop) = Subscribed::new().await? else {
        return Ok(());
    };
    let mail = shop.deps.mail_service.as_deref().ok_or("no mail service")?;
    let test = build_test_status_page_report(
        &shop.pool,
        mail,
        &shop.deps.page_addresses(),
        shop.project,
        shop.page,
        "team@example.com",
        Utc::now(),
    )
    .await?
    .map_err(|refusal| refusal.message().to_owned())?;
    let values = test.email.envelope.vars;
    for link in ["manageSubscriptionUrl", "unsubscribeUrl"] {
        assert_eq!(values[link], json!(""), "{link}");
    }
    let html = render_email_template("StatusPageSubscriberReport.hbs", &Value::Object(values))?;
    for words in [
        "Manage Subscription",
        "Unsubscribe",
        "Stop this report",
        "Stop every update",
    ] {
        assert!(!html.contains(words), "{words}: {html}");
    }
    Ok(())
}
