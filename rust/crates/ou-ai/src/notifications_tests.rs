use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use axum::http::StatusCode;
use axum::routing::post;
use axum::Router;
use chrono::{TimeZone, Utc};
use ou_cache::{AtomicCacheBackend, CacheBackend, CacheError, LocalCacheBackend};
use ou_db_pg::DbError;
use ou_http_kit::{AllowlistEntry, SsrfPolicy};
use uuid::Uuid;

use super::{
    build_dashboard_settings_link, cloud_marketplace_display_name, describe_person,
    escape_slack_mrkdwn_text, format_js_usd_number, should_send_ai_credit_recharge_failed_notice,
    AiAutoRechargeFailedOwnerNotice, AiBalanceRechargeOwnerNotice, AiCreditsUsedUpNoticeOutcome,
    AiCreditsUsedUpOwnerNotice, AiNotificationSender, DailyLimitNoticeTracker,
    HttpOperatorSlackSender, NoopAiNotificationSender, OperatorSlackMessage, OperatorSlackNotice,
    OwnerEmailMessage, ProjectAiDailyLimitNoticeOutcome, ProjectAiDailyLimitOwnerNotice,
    RecordingAiNotificationSender, MAX_REMEMBERED_DAYS,
};
use crate::daily_limits::{ProjectAiDailyLimit, ProjectAiDailyLimitValues, ProjectAiDailyUsage};
use crate::store::{ProjectAiRow, ProjectAiStore, ProjectBillingDetails, ProjectOwnerRecipient};
use crate::usage::ProjectAiDailyLimitStatus;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[derive(Debug)]
struct FailingAtomicCache;

#[async_trait]
impl AtomicCacheBackend for FailingAtomicCache {
    async fn set_if_absent(
        &self,
        _key: &str,
        _value: String,
        _ttl: Duration,
    ) -> Result<bool, CacheError> {
        Err(CacheError::Backend("redis down".to_string()))
    }

    async fn take(&self, _key: &str) -> Result<Option<String>, CacheError> {
        Err(CacheError::Backend("redis down".to_string()))
    }

    async fn delete_if_value(&self, _key: &str, _expected_value: &str) -> Result<bool, CacheError> {
        Ok(false)
    }
}

#[derive(Debug)]
struct MockNoticeStore {
    row: Option<ProjectAiRow>,
    fail_row: bool,
    claim_used_up: Result<bool, String>,
    claim_daily: Result<bool, String>,
    fail_billing: bool,
    fail_owners: bool,
}

impl Default for MockNoticeStore {
    fn default() -> Self {
        Self {
            row: None,
            fail_row: false,
            claim_used_up: Ok(false),
            claim_daily: Ok(false),
            fail_billing: false,
            fail_owners: false,
        }
    }
}

#[async_trait]
impl ProjectAiStore for MockNoticeStore {
    async fn project_ai_row(&self, _project_id: Uuid) -> Result<Option<ProjectAiRow>, DbError> {
        if self.fail_row {
            return Err(DbError::Database("row err".to_string()));
        }
        Ok(self.row.clone())
    }

    async fn project_billing_details(
        &self,
        _project_id: Uuid,
    ) -> Result<Option<ProjectBillingDetails>, DbError> {
        if self.fail_billing {
            return Err(DbError::Database("billing err".to_string()));
        }
        Ok(Some(ProjectBillingDetails {
            name: Some("Acme".to_string()),
            ..ProjectBillingDetails::default()
        }))
    }

    async fn deduct_ai_balance(&self, _project_id: Uuid, _amount: i64) -> Result<(), DbError> {
        Ok(())
    }

    async fn credit_ai_balance(&self, _project_id: Uuid, _amount: i64) -> Result<(), DbError> {
        Ok(())
    }

    async fn claim_ai_credits_used_up_notice(&self, _project_id: Uuid) -> Result<bool, DbError> {
        self.claim_used_up.clone().map_err(DbError::Database)
    }

    async fn mark_ai_daily_limit_reached(
        &self,
        _project_id: Uuid,
        _limit: ProjectAiDailyLimit,
        _now: chrono::DateTime<Utc>,
    ) -> Result<bool, DbError> {
        self.claim_daily.clone().map_err(DbError::Database)
    }

    async fn project_owner_recipients(
        &self,
        _project_id: Uuid,
    ) -> Result<Vec<ProjectOwnerRecipient>, DbError> {
        if self.fail_owners {
            return Err(DbError::Database("owners err".to_string()));
        }
        Ok(vec![ProjectOwnerRecipient {
            user_id: Uuid::new_v4(),
            email: "owner@acme.test".to_string(),
            name: Some("Owner".to_string()),
        }])
    }
}

#[test]
fn formatting_helpers_and_notices_cover_edge_cases() {
    assert_eq!(
        escape_slack_mrkdwn_text("<!channel> & *bold* _it_ ~s~ `c`"),
        "&lt;!channel&gt; &amp; \\*bold\\* \\_it\\_ \\~s\\~ \\`c\\`"
    );
    assert_eq!(cloud_marketplace_display_name("AWS"), "AWS Marketplace");
    assert_eq!(
        cloud_marketplace_display_name("Azure"),
        "Microsoft Marketplace"
    );
    assert_eq!(
        cloud_marketplace_display_name("GoogleCloud"),
        "Google Cloud Marketplace"
    );
    assert_eq!(
        cloud_marketplace_display_name("Vercel"),
        "Vercel Marketplace"
    );
    assert_eq!(cloud_marketplace_display_name("Custom"), "Custom");

    assert_eq!(format_js_usd_number(f64::NAN), "0");
    assert_eq!(format_js_usd_number(20.0), "20");
    assert_eq!(format_js_usd_number(20.5), "20.5");

    assert_eq!(OperatorSlackNotice::format_usd(f64::INFINITY), "N/A");
    assert_eq!(OperatorSlackNotice::format_usd(-12.5), "-$12.50\u{00A0}USD");
    assert_eq!(OperatorSlackNotice::format_usd(25.0), "$25\u{00A0}USD");

    assert_eq!(
        describe_person(Some("Ada"), Some("ada@x.io")),
        Some("Ada (ada@x.io)".to_string())
    );
    assert_eq!(describe_person(Some("Ada"), None), Some("Ada".to_string()));
    assert_eq!(
        describe_person(None, Some("ada@x.io")),
        Some("ada@x.io".to_string())
    );
    assert_eq!(describe_person(Some(" "), Some("")), None);

    let pid = Uuid::new_v4();
    assert_eq!(build_dashboard_settings_link(None, pid, "p"), None);
    assert_eq!(build_dashboard_settings_link(Some("   "), pid, "p"), None);
    assert_eq!(
        build_dashboard_settings_link(Some("not a url"), pid, "p"),
        None
    );
    assert_eq!(
        build_dashboard_settings_link(Some("mailto:x@y.com"), pid, "p"),
        None
    );
    assert!(
        build_dashboard_settings_link(Some("https://app.example/"), pid, "/settings").is_some()
    );

    assert!(
        AiBalanceRechargeOwnerNotice::body(Some("P"), 10.0, 2500, Some("AWS"))
            .contains("AWS Marketplace")
    );
    assert!(
        AiAutoRechargeFailedOwnerNotice::marketplace_failure_body(Some("P"), None)
            .contains("Please try again later.")
    );
    assert!(
        AiAutoRechargeFailedOwnerNotice::no_payment_methods_body(Some("P"))
            .contains("payment method")
    );
    assert!(AiAutoRechargeFailedOwnerNotice::charge_failed_body(Some("P")).contains("balance"));
    assert!(AiCreditsUsedUpOwnerNotice::html(None, pid, true)
        .to_lowercase()
        .contains("auto"));

    let status = ProjectAiDailyLimitStatus {
        reached_limit: Some(ProjectAiDailyLimit::Tokens),
        limits: ProjectAiDailyLimitValues {
            token_limit: Some(1_000),
            spend_limit_in_usd: None,
        },
        usage: ProjectAiDailyUsage {
            used_tokens_today: 1_200,
            spent_today_in_usd_cents: 0,
        },
        is_spend_counted: false,
        resets_at: Utc
            .with_ymd_and_hms(2026, 5, 2, 0, 0, 0)
            .single()
            .unwrap_or_else(Utc::now),
        last_reached_at: None,
    };
    assert!(ProjectAiDailyLimitOwnerNotice::html(None, pid, &status, false).contains("OneUptime"));
    assert!(ProjectAiDailyLimitOwnerNotice::html(None, pid, &status, true).contains("settings"));
    assert!(
        ProjectAiDailyLimitOwnerNotice::html(Some("https://app.example"), pid, &status, true)
            .contains("href=")
    );
}

#[tokio::test]
async fn http_slack_sender_throttle_and_owner_notice_error_paths() -> TestResult {
    // Noop sender & HttpOperatorSlackSender default + inner mailer forwarding
    let pid = Uuid::new_v4();
    let email = OwnerEmailMessage {
        project_id: pid,
        recipients: Vec::new(),
        subject: "S".to_string(),
        body: "B".to_string(),
        is_html: false,
    };
    NoopAiNotificationSender
        .send_owner_email(email.clone())
        .await
        .map_err(|e| e.to_string())?;
    NoopAiNotificationSender
        .post_operator_slack(OperatorSlackMessage {
            project_id: Some(pid),
            about: "test".to_string(),
            webhook_url: "https://hooks.example/test".to_string(),
            text: "hi".to_string(),
        })
        .await
        .map_err(|e| e.to_string())?;

    let recorder = Arc::new(RecordingAiNotificationSender::new());
    let sender_default = HttpOperatorSlackSender::default();
    sender_default.send_owner_email(email.clone()).await?;
    let sender_with_inner = HttpOperatorSlackSender::new(Some(recorder.clone()));
    sender_with_inner.send_owner_email(email).await?;
    assert_eq!(recorder.emails().len(), 1);
    recorder.clear();
    assert!(recorder.emails().is_empty());

    // Loopback webhook server returning 200 and 500
    let app = Router::new()
        .route("/ok", post(|| async { StatusCode::OK }))
        .route(
            "/fail",
            post(|| async { StatusCode::INTERNAL_SERVER_ERROR }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let srv = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let loopback_policy = SsrfPolicy {
        allowed_protocols: vec!["http".to_string(), "https".to_string()],
        allow_private_networks: true,
        allowlist: ["127.0.0.1", "localhost", "::1"]
            .into_iter()
            .filter_map(AllowlistEntry::parse)
            .collect(),
        opaque_errors: false,
    };
    let sender = HttpOperatorSlackSender::new(None).with_ssrf_policy(loopback_policy);

    // Invalid URL
    assert!(sender
        .post_operator_slack(OperatorSlackMessage {
            project_id: None,
            about: "bad".to_string(),
            webhook_url: "not a url".to_string(),
            text: "hi".to_string(),
        })
        .await
        .is_err());
    // Missing host
    assert!(sender
        .post_operator_slack(OperatorSlackMessage {
            project_id: None,
            about: "nohost".to_string(),
            webhook_url: "mailto:a@b.com".to_string(),
            text: "hi".to_string(),
        })
        .await
        .is_err());
    // 200 OK via IP
    sender
        .post_operator_slack(OperatorSlackMessage {
            project_id: Some(pid),
            about: "ok".to_string(),
            webhook_url: format!("http://{addr}/ok"),
            text: "hello".to_string(),
        })
        .await?;
    // 500 error
    assert!(sender
        .post_operator_slack(OperatorSlackMessage {
            project_id: Some(pid),
            about: "err".to_string(),
            webhook_url: format!("http://{addr}/fail"),
            text: "hello".to_string(),
        })
        .await
        .is_err());
    // Hostname path via localhost
    sender
        .post_operator_slack(OperatorSlackMessage {
            project_id: None,
            about: "localhost".to_string(),
            webhook_url: format!("http://localhost:{}/ok", addr.port()),
            text: "hello".to_string(),
        })
        .await?;
    srv.abort();

    // Throttle: local atomic cache claims once, then denies; failing atomic fails open; None fails open
    let local: Arc<dyn AtomicCacheBackend> = Arc::new(LocalCacheBackend::new(16));
    assert!(should_send_ai_credit_recharge_failed_notice(pid, Some(&local), None).await);
    assert!(!should_send_ai_credit_recharge_failed_notice(pid, Some(&local), None).await);
    let failing: Arc<dyn AtomicCacheBackend> = Arc::new(FailingAtomicCache);
    assert!(should_send_ai_credit_recharge_failed_notice(pid, Some(&failing), None).await);
    let non_valkey: Arc<dyn CacheBackend> = Arc::new(LocalCacheBackend::new(16));
    assert!(should_send_ai_credit_recharge_failed_notice(pid, None, Some(&non_valkey)).await);
    assert!(should_send_ai_credit_recharge_failed_notice(pid, None, None).await);

    // AiCreditsUsedUpOwnerNotice error & edge paths
    let notifier = RecordingAiNotificationSender::new();
    let claim_err = MockNoticeStore {
        claim_used_up: Err("db".to_string()),
        ..Default::default()
    };
    assert_eq!(
        AiCreditsUsedUpOwnerNotice::notify_if_first(&claim_err, &notifier, None, pid, false, false)
            .await,
        AiCreditsUsedUpNoticeOutcome::Failed
    );
    let billing_err = MockNoticeStore {
        claim_used_up: Ok(true),
        fail_billing: true,
        ..Default::default()
    };
    assert_eq!(
        AiCreditsUsedUpOwnerNotice::notify_if_first(
            &billing_err,
            &notifier,
            None,
            pid,
            false,
            false
        )
        .await,
        AiCreditsUsedUpNoticeOutcome::Failed
    );
    let owners_err = MockNoticeStore {
        claim_used_up: Ok(true),
        fail_owners: true,
        ..Default::default()
    };
    assert_eq!(
        AiCreditsUsedUpOwnerNotice::notify_if_first(
            &owners_err,
            &notifier,
            None,
            pid,
            false,
            false
        )
        .await,
        AiCreditsUsedUpNoticeOutcome::Failed
    );
    let ok_store = MockNoticeStore {
        claim_used_up: Ok(true),
        claim_daily: Ok(true),
        ..Default::default()
    };
    notifier.set_fail_owner_emails(Some("smtp fail".to_string()));
    assert_eq!(
        AiCreditsUsedUpOwnerNotice::notify_if_first(&ok_store, &notifier, None, pid, false, false)
            .await,
        AiCreditsUsedUpNoticeOutcome::Failed
    );
    notifier.set_fail_owner_emails(None);

    // notify_if_used_up: row err, missing row, positive balance
    let row_err = MockNoticeStore {
        fail_row: true,
        ..Default::default()
    };
    assert_eq!(
        AiCreditsUsedUpOwnerNotice::notify_if_used_up(&row_err, &notifier, None, pid).await,
        AiCreditsUsedUpNoticeOutcome::Failed
    );
    assert_eq!(
        AiCreditsUsedUpOwnerNotice::notify_if_used_up(&ok_store, &notifier, None, pid).await,
        AiCreditsUsedUpNoticeOutcome::NotUsedUp
    );
    let rich_store = MockNoticeStore {
        row: Some(ProjectAiRow {
            ai_current_balance_in_usd_cents: 500,
            ..Default::default()
        }),
        ..Default::default()
    };
    assert_eq!(
        AiCreditsUsedUpOwnerNotice::notify_if_used_up(&rich_store, &notifier, None, pid).await,
        AiCreditsUsedUpNoticeOutcome::NotUsedUp
    );

    // DailyLimitNoticeTracker error paths + remember eviction
    let tracker = DailyLimitNoticeTracker::new();
    let now = Utc
        .with_ymd_and_hms(2026, 6, 10, 12, 0, 0)
        .single()
        .unwrap_or_else(Utc::now);
    let status = ProjectAiDailyLimitStatus {
        reached_limit: Some(ProjectAiDailyLimit::Spend),
        limits: ProjectAiDailyLimitValues {
            token_limit: None,
            spend_limit_in_usd: Some(1),
        },
        usage: ProjectAiDailyUsage {
            used_tokens_today: 0,
            spent_today_in_usd_cents: 150,
        },
        is_spend_counted: true,
        resets_at: now,
        last_reached_at: None,
    };
    let daily_claim_err = MockNoticeStore {
        claim_daily: Err("db".to_string()),
        ..Default::default()
    };
    assert_eq!(
        tracker
            .notify_if_first_today(&daily_claim_err, &notifier, None, pid, &status, None, now)
            .await,
        ProjectAiDailyLimitNoticeOutcome::Failed
    );
    let pid2 = Uuid::new_v4();
    let daily_not_claimed = MockNoticeStore {
        claim_daily: Ok(false),
        ..Default::default()
    };
    assert_eq!(
        tracker
            .notify_if_first_today(
                &daily_not_claimed,
                &notifier,
                None,
                pid2,
                &status,
                None,
                now
            )
            .await,
        ProjectAiDailyLimitNoticeOutcome::AlreadyTold
    );
    let pid3 = Uuid::new_v4();
    let daily_bill_err = MockNoticeStore {
        claim_daily: Ok(true),
        fail_billing: true,
        ..Default::default()
    };
    assert_eq!(
        tracker
            .notify_if_first_today(&daily_bill_err, &notifier, None, pid3, &status, None, now)
            .await,
        ProjectAiDailyLimitNoticeOutcome::Failed
    );
    let pid4 = Uuid::new_v4();
    let daily_owner_err = MockNoticeStore {
        claim_daily: Ok(true),
        fail_owners: true,
        ..Default::default()
    };
    assert_eq!(
        tracker
            .notify_if_first_today(&daily_owner_err, &notifier, None, pid4, &status, None, now)
            .await,
        ProjectAiDailyLimitNoticeOutcome::Failed
    );
    let pid5 = Uuid::new_v4();
    notifier.set_fail_owner_emails(Some("smtp".to_string()));
    assert_eq!(
        tracker
            .notify_if_first_today(&ok_store, &notifier, None, pid5, &status, None, now)
            .await,
        ProjectAiDailyLimitNoticeOutcome::Failed
    );

    // Fill remember map past MAX_REMEMBERED_DAYS (both same day -> clear, and older day -> retain)
    let yesterday = Utc
        .with_ymd_and_hms(2026, 6, 9, 0, 0, 0)
        .single()
        .unwrap_or_else(Utc::now);
    let today = Utc
        .with_ymd_and_hms(2026, 6, 10, 0, 0, 0)
        .single()
        .unwrap_or_else(Utc::now);
    let fresh = DailyLimitNoticeTracker::new();
    for _ in 0..MAX_REMEMBERED_DAYS {
        fresh.remember((Uuid::new_v4(), ProjectAiDailyLimit::Tokens), yesterday);
    }
    fresh.remember((Uuid::new_v4(), ProjectAiDailyLimit::Tokens), today);
    for _ in 0..MAX_REMEMBERED_DAYS {
        fresh.remember((Uuid::new_v4(), ProjectAiDailyLimit::Spend), today);
    }
    fresh.remember((Uuid::new_v4(), ProjectAiDailyLimit::Spend), today);
    Ok(())
}
