//! The links in what a status page sends about a subscription, on PostgreSQL (#18866): they name
//! a custom domain of the page that is live, or the page's address on OneUptime.

use crate::common::{self, send, send_json, TestResult};
use axum::http::{Method, StatusCode};
use axum::Router;
use ou_domain_platform::pg_store::PgPlatformStore;
use ou_domain_platform::state::{
    InMemoryDataSourceExecutor, InMemoryHealthProbe, InMemoryOAuthProvider, PlatformConfig,
    PlatformDomainState, RecordingSubscriberNotifier, SubscriberNotificationKind,
};
use serde_json::json;
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

/// An installation, and what the subscribers of its status pages are sent.
struct Installation {
    router: Router,
    notifier: Arc<RecordingSubscriberNotifier>,
}

impl Installation {
    fn new(pool: &PgPool, issues_certificates: bool) -> Self {
        let config = PlatformConfig {
            host: "oneuptime.example.com".to_string(),
            issues_free_custom_domain_certificates: issues_certificates,
            ..PlatformConfig::default()
        };
        let store = Arc::new(PgPlatformStore::new(pool.clone(), &config));
        let notifier = Arc::new(RecordingSubscriberNotifier::default());
        let state = PlatformDomainState::with_components(
            config,
            store,
            Arc::new(InMemoryDataSourceExecutor::default()),
            Arc::new(InMemoryOAuthProvider),
            Arc::new(InMemoryHealthProbe::default()),
        )
        .with_subscriber_notifier(notifier.clone());
        Self {
            router: common::router(Arc::new(state)),
            notifier,
        }
    }

    /// Somebody subscribes to `page`, confirms it, and asks for the link to change it. All that
    /// they are sent is to link to the page at `address`.
    async fn check(&self, page: Uuid, address: &str) -> TestResult {
        let sent_before = self.notifier.messages().len();
        let email = format!("{}@example.com", Uuid::new_v4().simple());
        let contact = json!({ "subscriberEmail": email });
        let ask = async |what: &str| {
            let path = format!("/api/status-page/{what}/{page}");
            send_json(&self.router, Method::POST, &path, &[], &contact).await
        };
        let subscribed = ask("subscribe").await?;
        assert_eq!(subscribed.status, StatusCode::OK, "{}", subscribed.text()?);
        let confirmation = self.notifier.messages().pop().ok_or("nothing was sent")?;
        let link = &confirmation.action_url;
        let path = link.strip_prefix(address);
        let path = path.ok_or_else(|| format!("{link} is not at {address}"))?;
        let path = format!("/api/status-page{path}");
        let confirmed = send(&self.router, Method::GET, &path, &[], None).await?;
        assert_eq!(confirmed.status, StatusCode::OK, "{}", confirmed.text()?);
        let asked = ask("manage-subscription").await?;
        assert_eq!(asked.status, StatusCode::OK, "{}", asked.text()?);

        let sent = self.notifier.messages().split_off(sent_before);
        let kinds: Vec<_> = sent.iter().map(|message| message.kind).collect();
        assert_eq!(
            kinds,
            [
                SubscriberNotificationKind::Confirmation,
                SubscriberNotificationKind::Subscribed,
                SubscriberNotificationKind::ManageSubscriptionLink,
            ]
        );
        for message in &sent {
            assert_eq!(message.status_page_url, address);
            for link in [&message.action_url, &message.unsubscribe_url] {
                assert!(link.starts_with(&format!("{address}/")), "{link}");
            }
        }
        Ok(())
    }
}

#[tokio::test]
async fn a_subscriber_is_sent_to_the_custom_domain_of_a_page_once_it_is_live() -> TestResult {
    let (_database, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let [project, page, domain] = [(); 3].map(|()| Uuid::new_v4());
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
           VALUES ('{project}', 1, 'Shop', 'shop');
           INSERT INTO "StatusPage" ("_id", "version", "projectId", "name", "slug",
               "isPublicStatusPage")
           VALUES ('{page}', 1, '{project}', 'Shop Status', 'shop-status', true);
           INSERT INTO "Domain" ("_id", "version", "projectId", "domain", "slug",
               "domainVerificationText", "isVerified")
           VALUES ('{domain}', 1, '{project}', 'example.com', 'example-com', 'one', true);"#
    )))
    .execute(&pool)
    .await?;
    let add = |name: &str| {
        let id = Uuid::new_v4();
        format!(
            r#"INSERT INTO "StatusPageDomain" ("_id", "version", "projectId", "statusPageId",
                   "domainId", "subdomain", "fullDomain", "cnameVerificationToken")
               VALUES ('{id}', 1, '{project}', '{page}', '{domain}', '', '{name}', '{id}')"#
        )
    };
    let set = |name: &str, columns: &str| {
        format!(r#"UPDATE "StatusPageDomain" SET {columns} WHERE "fullDomain" = '{name}'"#)
    };
    let issuing = Installation::new(&pool, true);
    let behind_a_proxy = Installation::new(&pool, false);

    let on_oneuptime = format!("https://oneuptime.example.com/status-page/{page}");
    let on_oneuptime = on_oneuptime.as_str();
    let (old, new) = ("status.example.com", "new.example.com");
    let (at_old, at_new) = ("https://status.example.com", "https://new.example.com");
    // What becomes of the page's domains, and where the page is then linked by an installation
    // that issues certificates, and by one that leaves them to its proxy.
    for (change, when_issuing, when_behind_a_proxy) in [
        (add(old), on_oneuptime, on_oneuptime),
        (
            set(old, r#""isCustomCertificate" = true"#),
            on_oneuptime,
            on_oneuptime,
        ),
        (
            set(
                old,
                r#""isCustomCertificate" = false, "isCnameVerified" = true"#,
            ),
            on_oneuptime,
            at_old,
        ),
        (set(old, r#""isSslProvisioned" = true"#), at_old, at_old),
        (add(new), at_old, at_old),
        (set(new, r#""isSslProvisioned" = true"#), at_new, at_new),
    ] {
        let changed = sqlx::raw_sql(sqlx::AssertSqlSafe(change));
        assert_eq!(changed.execute(&pool).await?.rows_affected(), 1);
        issuing.check(page, when_issuing).await?;
        behind_a_proxy.check(page, when_behind_a_proxy).await?;
    }
    Ok(())
}
