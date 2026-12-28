//! What the subscribers of a page are sent links to the page where it opens: at its custom domain
//! once that is live, at its address on OneUptime until then (#18866).

use super::next_reports::every;
use super::subscribed::{waiting, Subscribed, TestResult};
use super::*;
use crate::test_helpers::mail_service_over;
use async_trait::async_trait;
use ou_notifications::email::{EmailError, EmailMessage, MailTransport};
use ou_notifications::email_service::{EmailSendError, MailTransports};
use ou_notifications::email_settings::SendGridConfig;
use std::collections::BTreeMap;
use std::time::Duration;

/// Sends a message about a new incident, and the page's report. Both are to link to
/// `when_issuing` on an installation that issues the certificates of custom domains, and to
/// `behind_a_proxy` on one that leaves them to its own proxy.
async fn check(shop: &mut Subscribed, when_issuing: &str, behind_a_proxy: &str) -> TestResult {
    let created = SubscriberNotificationJobKind::IncidentCreated;
    for (certificates, address) in [("letsencrypt", when_issuing), ("", behind_a_proxy)] {
        shop.deps.env = Arc::new(EnvSource::from_pairs([
            ("HTTP_PROTOCOL", "https"),
            ("HOST", "oneuptime.example.com"),
            ("CUSTOM_DOMAIN_CERTIFICATES", certificates),
            ("PRIVATE_NETWORK_WEBHOOK_ALLOWLIST", "127.0.0.1"),
        ]));
        shop.incident(waiting(created)).await?;
        let sent = shop.told_by(created).await?;
        let named: Vec<&Value> = sent.iter().map(|body| &body["statusPageUrl"]).collect();
        assert_eq!(named, [address], "{certificates:?}");

        sqlx::query(
            r#"UPDATE "StatusPage"
               SET "isReportEnabled" = TRUE, "reportRecurringInterval" = $1,
                   "sendNextReportBy" = NOW() - INTERVAL '1 minute'
               WHERE "_id" = $2"#,
        )
        .bind(every("Day", 1))
        .bind(shop.page)
        .execute(&shop.pool)
        .await?;
        let reports = send_status_page_reports(&shop.deps, &JobDeadline::none()).await?;
        assert_eq!(reports, 1, "{certificates:?}");

        let emails = std::mem::take(&mut *shop.emails.lock().await);
        assert_eq!(emails.len(), 2, "{emails:?}");
        let link = format!("href=\"{address}");
        for (_, subject, html) in &emails {
            assert!(html.contains(&link), "{subject}, {certificates:?}: {html}");
        }
    }
    Ok(())
}

/// Says of the page's domain `id` what `column` stands for.
async fn has(shop: &Subscribed, id: Uuid, column: &str) -> TestResult {
    let sql = format!(r#"UPDATE "StatusPageDomain" SET "{column}" = TRUE WHERE "_id" = $1"#);
    let update = sqlx::query(sqlx::AssertSqlSafe(sql)).bind(id);
    update.execute(&shop.pool).await?;
    Ok(())
}

#[tokio::test]
async fn messages_and_reports_link_to_the_custom_domain_of_a_page_once_it_is_live() -> TestResult {
    let Some(mut shop) = Subscribed::new().await? else {
        return Ok(());
    };
    let domain = json!({
        "domain": "example.com",
        "domainVerificationText": "one",
        "isVerified": true,
    });
    let domain = shop.row("Domain", domain).await?;
    let page = shop.page;
    let named = |name: &str| {
        json!({
            "statusPageId": page,
            "domainId": domain,
            "subdomain": "",
            "fullDomain": name,
            "cnameVerificationToken": name,
        })
    };
    let on_oneuptime = format!("https://oneuptime.example.com/status-page/{page}");
    let (first, second) = ("https://status.example.com", "https://new.example.com");

    let id = shop
        .row("StatusPageDomain", named("status.example.com"))
        .await?;
    check(&mut shop, &on_oneuptime, &on_oneuptime).await?;
    has(&shop, id, "isCnameVerified").await?;
    check(&mut shop, &on_oneuptime, first).await?;
    has(&shop, id, "isSslProvisioned").await?;
    check(&mut shop, first, first).await?;

    // One that it is given later takes the place of the first once it is live too.
    let id = shop
        .row("StatusPageDomain", named("new.example.com"))
        .await?;
    check(&mut shop, first, first).await?;
    has(&shop, id, "isSslProvisioned").await?;
    check(&mut shop, second, second).await
}

#[derive(Debug, Clone, Default)]
struct HeaderCaptureMail {
    headers: Arc<TokioMutex<Vec<BTreeMap<String, String>>>>,
}

#[async_trait]
impl MailTransport for HeaderCaptureMail {
    fn provider_name(&self) -> &'static str {
        "header-capture"
    }

    async fn send_mail(&self, email: &EmailMessage) -> Result<Option<String>, EmailError> {
        self.headers.lock().await.push(email.headers.clone());
        Ok(None)
    }
}

#[async_trait]
impl MailTransports for HeaderCaptureMail {
    async fn transport(
        &self,
        _server: &EmailServer,
        _timeout: Option<Duration>,
    ) -> Result<Box<dyn MailTransport>, EmailSendError> {
        Ok(Box::new(self.clone()))
    }

    fn server_sendgrid(&self, _config: &SendGridConfig) -> Box<dyn MailTransport> {
        Box::new(self.clone())
    }
}

/// Regression (#21742): status page event notifications and scheduled reports carry RFC 8058
/// `List-Unsubscribe` and `List-Unsubscribe-Post` headers pointing to the one-click POST route
/// on both the installation host and live custom domains.
#[tokio::test]
async fn subscriber_event_and_report_emails_carry_list_unsubscribe_headers() -> TestResult {
    let Some(mut shop) = Subscribed::new().await? else {
        return Ok(());
    };
    let capture = HeaderCaptureMail::default();
    shop.deps.mail_service = Some(mail_service_over(&shop.pool, Arc::new(capture.clone())));
    shop.deps.env = Arc::new(EnvSource::from_pairs([
        ("HTTP_PROTOCOL", "https"),
        ("HOST", "oneuptime.example.com"),
        ("PRIVATE_NETWORK_WEBHOOK_ALLOWLIST", "127.0.0.1"),
    ]));

    let sub_id: Uuid = sqlx::query_scalar(
        r#"SELECT "_id" FROM "StatusPageSubscriber"
           WHERE "statusPageId" = $1 AND "subscriberEmail" IS NOT NULL LIMIT 1"#,
    )
    .bind(shop.page)
    .fetch_one(&shop.pool)
    .await?;

    let created = SubscriberNotificationJobKind::IncidentCreated;
    shop.incident(waiting(created)).await?;
    let _ = shop.told_by(created).await?;

    sqlx::query(
        r#"UPDATE "StatusPage"
           SET "isReportEnabled" = TRUE, "reportRecurringInterval" = $1,
               "sendNextReportBy" = NOW() - INTERVAL '1 minute'
           WHERE "_id" = $2"#,
    )
    .bind(every("Day", 1))
    .bind(shop.page)
    .execute(&shop.pool)
    .await?;
    let reports = send_status_page_reports(&shop.deps, &JobDeadline::none()).await?;
    assert_eq!(reports, 1);

    let default_prefix = format!(
        "<https://oneuptime.example.com/api/status-page/unsubscribe/{}/{sub_id}/",
        shop.page
    );
    let captured = std::mem::take(&mut *capture.headers.lock().await);
    assert_eq!(captured.len(), 2, "{captured:?}");
    for headers in &captured {
        let unsub = headers
            .get("List-Unsubscribe")
            .ok_or("missing List-Unsubscribe header")?;
        assert!(
            unsub.starts_with(&default_prefix) && unsub.ends_with('>'),
            "unexpected List-Unsubscribe header: {unsub}"
        );
        assert_eq!(
            headers.get("List-Unsubscribe-Post").map(String::as_str),
            Some("List-Unsubscribe=One-Click")
        );
    }

    // With a live custom domain, the one-click POST header uses /status-page-api/unsubscribe/...
    let domain = shop
        .row(
            "Domain",
            json!({
                "domain": "example.com",
                "domainVerificationText": "one",
                "isVerified": true,
            }),
        )
        .await?;
    let sp_domain = shop
        .row(
            "StatusPageDomain",
            json!({
                "statusPageId": shop.page,
                "domainId": domain,
                "subdomain": "",
                "fullDomain": "status.example.com",
                "cnameVerificationToken": "tok",
            }),
        )
        .await?;
    has(&shop, sp_domain, "isCnameVerified").await?;
    has(&shop, sp_domain, "isSslProvisioned").await?;

    shop.incident(waiting(created)).await?;
    let _ = shop.told_by(created).await?;

    let custom_prefix = format!(
        "<https://status.example.com/status-page-api/unsubscribe/{}/{sub_id}/",
        shop.page
    );
    let captured_custom = std::mem::take(&mut *capture.headers.lock().await);
    assert_eq!(captured_custom.len(), 1, "{captured_custom:?}");
    let unsub = captured_custom[0]
        .get("List-Unsubscribe")
        .ok_or("missing List-Unsubscribe header on custom domain")?;
    assert!(
        unsub.starts_with(&custom_prefix) && unsub.ends_with('>'),
        "unexpected custom-domain List-Unsubscribe header: {unsub}"
    );
    assert_eq!(
        captured_custom[0]
            .get("List-Unsubscribe-Post")
            .map(String::as_str),
        Some("List-Unsubscribe=One-Click")
    );
    Ok(())
}
