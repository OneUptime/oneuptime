//! The platform's PostgreSQL store reads the rows Node's release writes and
//! writes the rows Node's release reads (#13962).

mod common;

use axum::http::{Method, StatusCode};
use chrono::{DateTime, TimeZone, Utc};
use common::{send_json, TestResult};
use ou_domain_platform::pg_store::{PgPlatformStore, STORE_UNAVAILABLE_MESSAGE};
use ou_domain_platform::state::*;
use ou_domain_platform::testing::{self, TwinResult, TwinStore};
use ou_domain_platform::PlatformError;
use serde_json::json;
use sqlx::Row;
use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;
use uuid::Uuid;

/// Values Node's own services made (`ts-node`, with ENCRYPTION_SECRET set to
/// [`node_secret`]): `PasswordHash.hash({ plainValue: "correct-horse",
/// salt: NODE_SALT })` and `Encryption.encrypt("f".repeat(64))`.
const NODE_SALT: &str = "0123456789abcdef0123456789abcdef";
const NODE_HASH: &str =
    "scrypt$N=16384,r=8,p=1$2d3ab0cf8327432d0f4c6b076ee0389048e14f1b5e88d2c339b25294d7639046";
const NODE_ENCRYPTED_TOKEN: &str = "U2FsdGVkX1/ZcAxMUcDoS23jkZWFXPvJKlwgjpBto5wKVnuvWNBLU84q2h9V/FEOpTFRlAcpayx7zq7yLAMvUC8uQl2HN9IYogUEMmKJf7ZpxNrgOfCT8hQD0CK5xOAe";

fn node_secret() -> String {
    concat!("platform-rows-", "fixture-key").to_string()
}

fn at(day: u32, hour: u32) -> TestResult<DateTime<Utc>> {
    Utc.with_ymd_and_hms(2026, 12, day, hour, 0, 0)
        .single()
        .ok_or_else(|| "a time".into())
}

fn id() -> String {
    Uuid::new_v4().to_string()
}

fn subscriber(project: &str, page: &str, token: &str) -> StatusPageSubscriberRecord {
    StatusPageSubscriberRecord {
        id: id(),
        status_page_id: page.to_string(),
        project_id: project.to_string(),
        subscriber_email: Some("reader@example.test".to_string()),
        unsubscribe_token: token.to_string(),
        is_confirmed: true,
        is_unsubscribed: false,
        subscribed_resource_ids: Vec::new(),
    }
}

/// What a test seeds is what the store reads back, on either store.
async fn seeded_records_read_back_as_they_were_kept() -> TwinResult {
    let store = testing::store(&PlatformConfig::default());
    let project = id();
    let form = FormRecord {
        id: id(),
        project_id: project.clone(),
        share_key: id(),
        custom_domain: Some("forms.example.test".to_string()),
        cname_verification_token: Some("form-token".to_string()),
        title: "Intake".to_string(),
        description: "Tell us".to_string(),
        fields: vec![json!({ "name": "title", "type": "text" })],
        is_enabled: true,
        require_sign_in: true,
        ip_allowlist: vec!["203.0.113.7".to_string(), "2001:db8::/32".to_string()],
    };
    store.seed_form(form.clone()).await?;
    let page = StatusPageRecord {
        id: id(),
        project_id: project.clone(),
        name: "Acme".to_string(),
        description: "Status".to_string(),
        domains: vec![StatusPageDomainRecord {
            full_domain: "status.example.test".to_string(),
            cname_verification_token: "page-token".to_string(),
            is_cname_verified: true,
            is_ssl_provisioned: false,
            is_custom_certificate: true,
        }],
        is_public: false,
        is_archived: false,
        is_search_engine_indexing_enabled: false,
        master_password: Some(common::hashed("correct-horse")),
        sso_enabled: true,
        oidc_enabled: true,
        show_announcements: false,
        show_scheduled_maintenance_events: true,
        embedded_form_ids: vec![form.id.clone()],
        assets: ["favicon", "logo", "dark-theme-logo", "cover-image"]
            .iter()
            .map(|name| (name.to_string(), name.as_bytes().to_vec()))
            .collect(),
    };
    store.seed_status_page(page.clone()).await?;
    let plain = StatusPageRecord {
        id: id(),
        project_id: project.clone(),
        name: "Plain".to_string(),
        is_public: true,
        ..StatusPageRecord::default()
    };
    store.seed_status_page(plain.clone()).await?;

    assert_eq!(store.find_status_page(&page.id).await?, Some(page.clone()));
    assert_eq!(
        store.find_status_page(" STATUS.example.test ").await?,
        Some(page.clone())
    );
    assert_eq!(
        store.find_status_page(&plain.id).await?,
        Some(plain.clone())
    );
    assert_eq!(store.find_status_page(&id()).await?, None);
    assert_eq!(
        store.find_status_page("elsewhere.example.test").await?,
        None
    );
    assert_eq!(
        store.find_status_page_domains(&page.id).await?,
        page.domains
    );
    assert_eq!(store.find_status_page_domains("page").await?, Vec::new());

    store
        .seed_status_page_badge(&page.id, Some("badge"))
        .await?;
    assert_eq!(
        store.find_status_page_badge(&page.id).await?,
        Some(StatusPageBadgeRecord {
            project_id: project.clone(),
            token: Some("badge".to_string()),
        })
    );
    assert_eq!(store.find_status_page_badge(&plain.id).await?, None);
    assert_eq!(store.find_status_page_badge("page").await?, None);

    store
        .seed_acme_challenge("acme-token", "acme-token.print")
        .await?;
    assert_eq!(
        store.find_acme_challenge("acme-token").await?.as_deref(),
        Some("acme-token.print")
    );
    assert_eq!(store.find_acme_challenge("other").await?, None);

    assert_eq!(
        store.find_form_by_share_key(&form.share_key).await?,
        Some(form.clone())
    );
    assert_eq!(store.find_form_by_share_key("share").await?, None);
    assert_eq!(
        store
            .find_form_by_custom_domain("FORMS.example.test:443")
            .await?,
        Some(form.clone())
    );
    assert_eq!(
        store.find_form_by_custom_domain("nowhere.test").await?,
        None
    );
    assert_eq!(store.get_form(&form.id).await?, Some(form.clone()));
    assert_eq!(store.get_form("form").await?, None);
    // A form with no custom domain is reached by its share key alone.
    let bare = FormRecord {
        id: id(),
        share_key: id(),
        custom_domain: None,
        cname_verification_token: None,
        ip_allowlist: Vec::new(),
        ..form.clone()
    };
    store.seed_form(bare.clone()).await?;
    assert_eq!(store.get_form(&bare.id).await?, Some(bare.clone()));

    let maintenance = ScheduledMaintenanceRecord {
        id: id(),
        project_id: project.clone(),
        title: "Upgrade".to_string(),
        description: "Database".to_string(),
        starts_at: at(14, 9)?,
        ends_at: at(14, 11)?,
        current_state_name: "Scheduled".to_string(),
        status_page_ids: vec![page.id.clone()],
        is_visible_on_status_page: true,
        publish_on_status_page_at: Some(at(13, 9)?),
        updated_at: at(12, 9)?,
    };
    store
        .seed_scheduled_maintenance(maintenance.clone())
        .await?;
    assert_eq!(
        store
            .get_scheduled_maintenance(&project, &maintenance.id)
            .await?,
        Some(maintenance.clone())
    );
    assert_eq!(
        store.list_scheduled_maintenances(&project).await?,
        vec![maintenance.clone()]
    );
    assert_eq!(store.get_scheduled_maintenance(&project, "sm").await?, None);
    assert_eq!(
        store.list_scheduled_maintenances("project").await?,
        Vec::new()
    );

    let mut files: Vec<StoredFile> = Vec::new();
    for (project_id, name) in [(Some(project.clone()), "a.png"), (None, "b.pdf")] {
        let file = StoredFile {
            id: id(),
            project_id,
            name: name.to_string(),
            file_type: "image/png".to_string(),
            bytes: name.as_bytes().to_vec(),
        };
        store.seed_file(file.clone()).await?;
        assert_eq!(store.get_file(&file.id).await?, Some(file.clone()));
        files.push(file);
    }
    assert_eq!(store.get_file(&id()).await?, None);
    assert_eq!(store.get_file("file").await?, None);
    let mut file_ids: Vec<String> = files.iter().map(|file| file.id.clone()).collect();
    file_ids.sort();
    for (owner, show_at, maintenance_id, is_published, pages) in [
        (
            AttachmentOwner::StatusPageAnnouncement,
            Some(at(10, 9)?),
            None,
            true,
            vec![page.id.clone()],
        ),
        (
            AttachmentOwner::ScheduledMaintenancePublicNote,
            None,
            Some(maintenance.id.clone()),
            false,
            Vec::new(),
        ),
        (
            AttachmentOwner::ScheduledMaintenanceInternalNote,
            None,
            Some(maintenance.id.clone()),
            true,
            Vec::new(),
        ),
    ] {
        let holder = AttachmentHolder {
            id: id(),
            owner,
            project_id: project.clone(),
            file_ids: file_ids.clone(),
            status_page_ids: pages,
            show_at,
            scheduled_maintenance_id: maintenance_id,
            is_published,
        };
        store.seed_attachment_holder(holder.clone()).await?;
        assert_eq!(
            store.find_attachment_holder(owner, &holder.id).await?,
            Some(holder.clone()),
            "{owner:?}"
        );
        assert_eq!(store.find_attachment_holder(owner, &id()).await?, None);
        assert_eq!(store.find_attachment_holder(owner, "holder").await?, None);
    }

    let kept = subscriber(&project, &page.id, "kept-token");
    store.upsert_subscriber(kept.clone()).await?;
    assert_eq!(store.get_subscriber(&kept.id).await?, Some(kept.clone()));
    assert_eq!(store.list_subscribers(&page.id).await?, vec![kept.clone()]);
    assert_eq!(store.get_subscriber(&id()).await?, None);
    assert_eq!(store.get_subscriber("subscriber").await?, None);
    assert_eq!(store.list_subscribers("page").await?, Vec::new());
    Ok(())
}

fn follow_up() -> FormFollowUpRecord {
    FormFollowUpRecord {
        record_id: id(),
        record_type: "Incident".to_string(),
        form_id: id(),
        project_id: id(),
        submitter_email: "a@example.test".to_string(),
        answers: json!({}),
        replies: Vec::new(),
        followers: BTreeMap::new(),
        stopped_emails: HashSet::new(),
    }
}

fn security_case() -> SecurityCaseRecord {
    SecurityCaseRecord {
        id: id(),
        project_id: id(),
        title: "Case".to_string(),
        severity: "High".to_string(),
        status: "Open".to_string(),
        declared_incident_id: None,
        ai_triage_status: String::new(),
        ai_response_status: String::new(),
        ai_response_actions: BTreeMap::new(),
        evidence_files: BTreeMap::new(),
        attached_events: Vec::new(),
    }
}

fn playbook_run() -> SecurityPlaybookRunRecord {
    SecurityPlaybookRunRecord {
        id: id(),
        project_id: id(),
        security_case_id: None,
        playbook_name: "Contain".to_string(),
        status: PlaybookRunStatus::Queued,
        triggered_by_user_id: id(),
        current_step_index: 0,
        step_results: Vec::new(),
        version: 1,
    }
}

fn blocklist_feed() -> SecurityBlocklistFeedRecord {
    SecurityBlocklistFeedRecord {
        id: id(),
        project_id: id(),
        name: "Feed".to_string(),
        secret_hash: None,
        previous_secret_hash: None,
        previous_secret_expires_at: None,
        source_ip_allowlist: Vec::new(),
        entries: Vec::new(),
        protected_addresses: HashSet::new(),
        protection_check_unavailable: false,
        fetch_count: 0,
        last_fetched_at: None,
    }
}

fn calendar_feed(now: DateTime<Utc>) -> CalendarFeedRecord {
    CalendarFeedRecord {
        id: id(),
        kind: CalendarFeedKind::OnCallUser,
        project_id: id(),
        user_id: Some(id()),
        schedule_id: None,
        calendar_name: "On call".to_string(),
        is_enabled: true,
        plan_enabled: true,
        owner_is_project_member: true,
        encrypted_token: String::new(),
        token_hash: "hash".to_string(),
        token_hint: "hint".to_string(),
        rotated_at: now,
        previous_token_hash: None,
        previous_token_expires_at: None,
        past_days: 7,
        future_days: 30,
        refresh_interval: "PT1H".to_string(),
        last_modified: now,
        fetch_count: 0,
        last_fetched_at: None,
        last_fetched_client: None,
        last_render_truncated: false,
        simulate_render_error: false,
        simulate_render_delay_ms: 0,
    }
}

fn import_run(now: DateTime<Utc>) -> ToolImportRunRecord {
    ToolImportRunRecord {
        id: id(),
        project_id: id(),
        created_by_user_id: id(),
        created_by_user_name: None,
        source: ToolImportSource::PagerDuty,
        region: None,
        transient_api_key: None,
        status: ToolImportRunStatus::Reading,
        account_name: None,
        progress: None,
        preview: None,
        report: None,
        counts: None,
        error: None,
        created_at: now,
        completed_at: None,
    }
}

/// Every method answers from the run's store; on PostgreSQL what the store
/// does not keep there yet is refused as a store that cannot be reached -
/// never "nothing there".
async fn every_store_method_answers_from_the_run_store() -> TwinResult {
    let store: Arc<TwinStore> = testing::store(&PlatformConfig::default());
    let now = at(1, 0)?;
    let not_kept = [
        store.get_slo("p", "s").await.err(),
        store.list_slos("p").await.err(),
        store.list_burn_rate_rules("s").await.err(),
        store.add_burn_rate_rules(Vec::new()).await.err(),
        store.list_policy_tiers("s").await.err(),
        store.add_policy_tiers(Vec::new()).await.err(),
        store.get_follow_up("Incident", "r").await.err(),
        store.upsert_follow_up(follow_up()).await.err(),
        store.get_security_case("p", "c").await.err(),
        store.list_security_cases("p").await.err(),
        store.upsert_security_case(security_case()).await.err(),
        store.get_playbook_run("p", "r").await.err(),
        store
            .cas_playbook_run(1, PlaybookRunStatus::Queued, playbook_run())
            .await
            .err(),
        store.upsert_playbook_run(playbook_run()).await.err(),
        store.get_blocklist_feed("f").await.err(),
        store.upsert_blocklist_feed(blocklist_feed()).await.err(),
        store.record_blocklist_feed_fetch("f", now).await.err(),
        store.get_data_source("p", "d").await.err(),
        store.find_dashboard("d").await.err(),
        store
            .find_calendar_feed_by_token_hash(CalendarFeedKind::OnCallUser, "h")
            .await
            .err(),
        store
            .find_calendar_feed_by_scope(CalendarFeedKind::OnCallUser, "p", None, None)
            .await
            .err(),
        store.upsert_calendar_feed(calendar_feed(now)).await.err(),
        store.list_calendar_shifts("p", None, None).await.err(),
        store.find_short_link("s").await.err(),
        store.delete_short_link("s").await.err(),
        store.list_tool_import_runs("p", 10).await.err(),
        store.get_tool_import_run("p", "r").await.err(),
        store.upsert_tool_import_run(import_run(now)).await.err(),
    ];
    let on_postgres = store.pool().is_some();
    for (index, refused) in not_kept.iter().enumerate() {
        match refused {
            Some(PlatformError::ServiceUnavailable { message, .. }) => {
                assert!(on_postgres, "{index}");
                assert!(
                    message.ends_with("are not stored in PostgreSQL by this OneUptime server yet."),
                    "{message}"
                );
            }
            Some(other) => return Err(format!("{index}: {other}").into()),
            None => assert!(!on_postgres, "{index}"),
        }
    }
    // What a page shows is kept in memory on both runs.
    store.seed_status_page_content(
        "page",
        StatusPageContent {
            overall_status: "Operational".to_string(),
            ..StatusPageContent::default()
        },
    );
    assert_eq!(
        store.status_page_content("page").await?.overall_status,
        "Operational"
    );
    Ok(())
}

ou_domain_platform::twin_tests!(
    seeded_records_read_back_as_they_were_kept,
    every_store_method_answers_from_the_run_store,
);

/// A database of its own, or nothing when none is configured.
async fn database() -> TestResult<Option<(ou_testkit::TestPgDatabase, sqlx::PgPool)>> {
    Ok(ou_db_pg::testing::fresh_pool().await?)
}

/// Rows as Node writes them are read as Node reads them: a master password
/// Node hashed lets the reader in, a token Node encrypted is the token, a
/// token kept before the column was encrypted is read as it is, and what
/// Node leaves unset reads as Node reads it.
#[tokio::test]
async fn rows_node_wrote_are_read_as_node_reads_them() -> TestResult {
    let Some((database, pool)) = database().await? else {
        return Ok(());
    };
    let config = PlatformConfig {
        encryption_secret: node_secret(),
        ..PlatformConfig::default()
    };
    let project = Uuid::new_v4();
    let page = Uuid::new_v4();
    testing::ensure_project(&pool, project).await?;
    let insert_page = |id: Uuid, enabled: bool, hash: Option<&'static str>| {
        let pool = pool.clone();
        async move {
            sqlx::query(
                r#"INSERT INTO "StatusPage" ("_id", "projectId", "name", "slug",
                       "isPublicStatusPage", "enableMasterPassword", "masterPassword",
                       "masterPasswordSalt", "version", "createdAt", "updatedAt")
                   VALUES ($1, $2, 'Node page', $3, false, $4, $5, $6, 1, now(), now())"#,
            )
            .bind(id)
            .bind(project)
            .bind(format!("node-page-{}", id.simple()))
            .bind(enabled)
            .bind(hash)
            .bind(NODE_SALT)
            .execute(&pool)
            .await
        }
    };
    insert_page(page, true, Some(NODE_HASH)).await?;
    let turned_off = Uuid::new_v4();
    insert_page(turned_off, false, Some(NODE_HASH)).await?;
    let unset = Uuid::new_v4();
    insert_page(unset, true, None).await?;
    // An image whose file was deleted is not served.
    let deleted_file = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "File" ("_id", "file", "name", "fileType", "slug", "version",
               "createdAt", "updatedAt", "deletedAt")
           VALUES ($1, '\x00', 'gone.png', 'image/png', $2, 1, now(), now(), now())"#,
    )
    .bind(deleted_file)
    .bind(format!("gone-{}", deleted_file.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(r#"UPDATE "StatusPage" SET "logoFileId" = $1 WHERE "_id" = $2"#)
        .bind(deleted_file)
        .bind(page)
        .execute(&pool)
        .await?;
    let store = PgPlatformStore::new(pool.clone(), &config);
    let read = store
        .find_status_page(&page.to_string())
        .await?
        .ok_or("page")?;
    let secret = read.master_password.clone().ok_or("a master password")?;
    assert_eq!(secret.hash, NODE_HASH);
    assert!(ou_crypto::verify_password(
        "correct-horse",
        &secret.hash,
        secret.salt.as_deref(),
        &node_secret()
    )?);
    assert!(read.assets.is_empty());
    assert!(!read.sso_enabled && !read.oidc_enabled);
    for id in [turned_off, unset] {
        let other = store
            .find_status_page(&id.to_string())
            .await?
            .ok_or("page")?;
        assert_eq!(other.master_password, None, "{id}");
    }

    // The master-password route lets in the reader of Node's password.
    let state = Arc::new(PlatformDomainState::with_components(
        PlatformConfig {
            encryption_secret: node_secret(),
            ..PlatformConfig::default()
        },
        Arc::new(store.clone()),
        Arc::new(InMemoryDataSourceExecutor::default()),
        Arc::new(InMemoryOAuthProvider),
        Arc::new(InMemoryHealthProbe::default()),
        Arc::new(InMemoryImporterClient::default()),
    ));
    let router = common::router(state);
    let accepted = send_json(
        &router,
        Method::POST,
        &format!("/api/status-page/master-password/{page}"),
        &[],
        &json!({ "password": "correct-horse" }),
    )
    .await?;
    assert_eq!(accepted.status, StatusCode::OK);

    // Subscribers: Node's ciphertext, and a token from before encryption.
    let mut tokens = Vec::new();
    for stored in [
        NODE_ENCRYPTED_TOKEN,
        "legacy-plain-token",
        "U2FsdGVkX1broken",
    ] {
        let subscriber = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "StatusPageSubscriber" ("_id", "projectId", "statusPageId",
                   "subscriberEmail", "unsubscribeToken", "version", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, 'reader@example.test', $4, 1, now(), now())"#,
        )
        .bind(subscriber)
        .bind(project)
        .bind(page)
        .bind(stored)
        .execute(&pool)
        .await?;
        let read = store
            .get_subscriber(&subscriber.to_string())
            .await?
            .ok_or("subscriber")?;
        assert!(!read.is_confirmed && !read.is_unsubscribed);
        tokens.push(read.unsubscribe_token);
    }
    assert_eq!(
        tokens,
        vec![
            "f".repeat(64),
            "legacy-plain-token".to_string(),
            String::new()
        ]
    );

    // A form Node made with no questions, no description and a list typed
    // with blank lines and Windows line ends.
    let form = Uuid::new_v4();
    let share_key = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Form" ("_id", "projectId", "name", "shareKey", "ipWhitelist",
               "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'Node form', $3, $4, 1, now(), now())"#,
    )
    .bind(form)
    .bind(project)
    .bind(share_key)
    .bind(" 203.0.113.7 \r\n\r\n2001:db8::/32\n")
    .execute(&pool)
    .await?;
    let read = store
        .find_form_by_share_key(&share_key.to_string())
        .await?
        .ok_or("form")?;
    assert!(read.fields.is_empty());
    assert_eq!(read.description, "");
    assert_eq!(read.ip_allowlist, vec!["203.0.113.7", "2001:db8::/32"]);
    assert_eq!(read.custom_domain, None);

    // An event whose visibility Node left unset is not on any page.
    let state_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ScheduledMaintenanceState" ("_id", "projectId", "name", "slug", "color",
               "order", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'Ongoing', $3, '#000000', 2, 1, now(), now())"#,
    )
    .bind(state_id)
    .bind(project)
    .bind(format!("ongoing-{}", state_id.simple()))
    .execute(&pool)
    .await?;
    let event = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ScheduledMaintenance" ("_id", "projectId", "title", "slug",
               "currentScheduledMaintenanceStateId", "startsAt", "endsAt",
               "isVisibleOnStatusPage", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'Node event', $3, $4, now(), now(), NULL, 1, now(), now())"#,
    )
    .bind(event)
    .bind(project)
    .bind(format!("node-event-{}", event.simple()))
    .bind(state_id)
    .execute(&pool)
    .await?;
    let read = store
        .get_scheduled_maintenance(&project.to_string(), &event.to_string())
        .await?
        .ok_or("event")?;
    assert!(!read.is_visible_on_status_page);
    assert_eq!(read.description, "");
    assert_eq!(read.current_state_name, "Ongoing");
    pool.close().await;
    drop(database);
    Ok(())
}

/// A subscriber the store writes is the row Node's service writes: the
/// token encrypted under the installation's secret (Node's
/// `Encryption.decrypt` reads it: ou-crypto's golden fixtures pin the
/// format), written once; `unsubscribedAt` stamped when they unsubscribe
/// and cleared when they come back; `version` counting the writes; and only
/// the page's own resources linked.
#[tokio::test]
async fn rows_the_store_writes_are_the_rows_node_reads() -> TestResult {
    let Some((database, pool)) = database().await? else {
        return Ok(());
    };
    let config = PlatformConfig {
        encryption_secret: node_secret(),
        ..PlatformConfig::default()
    };
    let seeding = ou_domain_platform::testing::TwinStore::over(pool.clone(), &config);
    let project = id();
    let page = StatusPageRecord {
        id: id(),
        project_id: project.clone(),
        name: "Page".to_string(),
        ..StatusPageRecord::default()
    };
    let other_page = StatusPageRecord {
        id: id(),
        project_id: project.clone(),
        name: "Other".to_string(),
        ..StatusPageRecord::default()
    };
    seeding.seed_status_page(page.clone()).await?;
    seeding.seed_status_page(other_page.clone()).await?;
    let mut resources = Vec::new();
    for status_page in [&page.id, &other_page.id] {
        let resource = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "StatusPageResource" ("_id", "projectId", "statusPageId",
                   "displayName", "order", "version", "createdAt", "updatedAt")
               VALUES ($1, $2::uuid, $3::uuid, 'API', 1, 1, now(), now())"#,
        )
        .bind(resource)
        .bind(&project)
        .bind(status_page)
        .execute(&pool)
        .await?;
        resources.push(resource.to_string());
    }
    let store = PgPlatformStore::new(pool.clone(), &config);
    let mut record = subscriber(&project, &page.id, "rust-token");
    store.upsert_subscriber(record.clone()).await?;
    let row = |id: String| {
        let pool = pool.clone();
        async move {
            sqlx::query(
                r#"SELECT "unsubscribeToken", "isUnsubscribed", "unsubscribedAt" IS NOT NULL
                       AS "stamped", "isSubscribedToAllResources", "version",
                       "createdByActorType", "isSubscriptionConfirmed",
                       ARRAY(SELECT "statusPageResourceId"::text
                             FROM "StatusPageSubscriberStatusPageResource"
                             WHERE "statusPageSubscriberId" = s."_id") AS "linked"
                   FROM "StatusPageSubscriber" s WHERE "_id" = $1::uuid"#,
            )
            .bind(id)
            .fetch_one(&pool)
            .await
        }
    };
    let made = row(record.id.clone()).await?;
    let cipher: String = made.try_get("unsubscribeToken")?;
    assert!(cipher.starts_with(ou_crypto::ENCRYPTED_VALUE_PREFIX));
    assert_eq!(ou_crypto::decrypt(&cipher, &node_secret())?, "rust-token");
    assert!(!made.try_get::<bool, _>("stamped")?);
    assert!(made.try_get::<bool, _>("isSubscribedToAllResources")?);
    assert_eq!(made.try_get::<i32, _>("version")?, 1);
    assert_eq!(made.try_get::<String, _>("createdByActorType")?, "System");
    assert!(made.try_get::<bool, _>("isSubscriptionConfirmed")?);

    record.is_unsubscribed = true;
    record.unsubscribe_token = "a-token-nobody-may-change".to_string();
    record.subscribed_resource_ids = vec![
        resources[0].clone(),
        resources[1].clone(),
        "not-a-resource".to_string(),
    ];
    store.upsert_subscriber(record.clone()).await?;
    let left = row(record.id.clone()).await?;
    assert_eq!(left.try_get::<String, _>("unsubscribeToken")?, cipher);
    assert!(left.try_get::<bool, _>("isUnsubscribed")?);
    assert!(left.try_get::<bool, _>("stamped")?);
    assert!(!left.try_get::<bool, _>("isSubscribedToAllResources")?);
    assert_eq!(left.try_get::<i32, _>("version")?, 2);
    assert_eq!(
        left.try_get::<Vec<String>, _>("linked")?,
        vec![resources[0].clone()]
    );

    record.is_unsubscribed = false;
    record.subscribed_resource_ids = Vec::new();
    store.upsert_subscriber(record.clone()).await?;
    let back = row(record.id.clone()).await?;
    assert!(!back.try_get::<bool, _>("stamped")?);
    assert_eq!(
        back.try_get::<Vec<String>, _>("linked")?,
        Vec::<String>::new()
    );

    // IDs Node could not keep are refused, not written.
    let unkept_file = StoredFile {
        id: "file".to_string(),
        ..StoredFile::default()
    };
    assert!(seeding.seed_file(unkept_file).await.is_err());
    let mut unkeepable = record.clone();
    unkeepable.id = "subscriber".to_string();
    let refused = store.upsert_subscriber(unkeepable).await;
    assert!(matches!(
        refused,
        Err(PlatformError::ServiceUnavailable { .. })
    ));

    // A database that cannot be reached is reported, never read as empty.
    pool.close().await;
    let lost = [
        store.find_status_page(&page.id).await.err(),
        store.find_status_page("status.example.test").await.err(),
        store.find_status_page_domains(&page.id).await.err(),
        store.find_acme_challenge("token").await.err(),
        store.find_status_page_badge(&page.id).await.err(),
        store.get_subscriber(&record.id).await.err(),
        store.list_subscribers(&page.id).await.err(),
        store.upsert_subscriber(record.clone()).await.err(),
        store
            .get_scheduled_maintenance(&project, &page.id)
            .await
            .err(),
        store.list_scheduled_maintenances(&project).await.err(),
        store
            .find_attachment_holder(AttachmentOwner::StatusPageAnnouncement, &page.id)
            .await
            .err(),
        store.get_file(&page.id).await.err(),
        store.find_form_by_share_key(&page.id).await.err(),
        store
            .find_form_by_custom_domain("forms.example.test")
            .await
            .err(),
        store.get_form(&page.id).await.err(),
    ];
    for (index, error) in lost.into_iter().enumerate() {
        match error {
            Some(PlatformError::ServiceUnavailable { message, .. }) => {
                assert_eq!(message, STORE_UNAVAILABLE_MESSAGE, "{index}");
            }
            other => return Err(format!("{index}: {other:?}").into()),
        }
    }
    match store.status_page_content(&page.id).await {
        Err(PlatformError::ServiceUnavailable { message, .. }) => assert_eq!(
            message,
            "Status page contents are not stored in PostgreSQL by this OneUptime server yet."
        ),
        other => return Err(format!("{other:?}").into()),
    }
    drop(database);
    Ok(())
}
