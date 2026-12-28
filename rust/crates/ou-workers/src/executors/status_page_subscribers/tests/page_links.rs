//! What the subscribers of a page are sent links to the page where it opens: at its custom domain
//! once that is live, at its address on OneUptime until then (#18866).

use super::next_reports::every;
use super::subscribed::{waiting, Subscribed, TestResult};
use super::*;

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
