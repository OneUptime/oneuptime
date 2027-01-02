//! The platform's PostgreSQL store reads the rows Node's release writes and
//! writes the rows Node's release reads (#13962).
use crate::common;
use crate::common::{send_json, TestResult};
use axum::http::{Method, StatusCode};
use chrono::{DateTime, TimeZone, Utc};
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
        domains: vec![
            // The newest first, live or not.
            StatusPageDomainRecord {
                full_domain: "new.example.test".to_string(),
                cname_verification_token: "new-token".to_string(),
                ..StatusPageDomainRecord::default()
            },
            StatusPageDomainRecord {
                full_domain: "forms.example.test".to_string(),
                cname_verification_token: "form-token".to_string(),
                is_cname_verified: true,
                is_ssl_provisioned: true,
                is_custom_certificate: false,
            },
        ],
        title: "Intake".to_string(),
        description: "Tell us".to_string(),
        fields: vec![json!({ "name": "title", "type": "text" })],
        is_enabled: true,
        require_sign_in: true,
        ip_allowlist: vec!["203.0.113.7".to_string(), "2001:db8::/32".to_string()],
        ..FormRecord::default()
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
        asset_file_types: ["favicon", "logo", "dark-theme-logo", "cover-image"]
            .iter()
            .map(|name| (name.to_string(), "image/png".to_string()))
            .collect(),
        default_language: Some("en".to_string()),
        theme: Some("Light".to_string()),
        visual_theme: Some("Modern".to_string()),
        ..StatusPageRecord::default()
    };
    store.seed_status_page(page.clone()).await?;
    let plain = StatusPageRecord {
        id: id(),
        project_id: project.clone(),
        name: "Plain".to_string(),
        is_public: true,
        default_language: Some("en".to_string()),
        theme: Some("Light".to_string()),
        visual_theme: Some("Modern".to_string()),
        ..StatusPageRecord::default()
    };
    store.seed_status_page(plain.clone()).await?;

    // A page is read without its images, and each of them by itself.
    let without_images = StatusPageRecord {
        assets: BTreeMap::new(),
        asset_file_types: BTreeMap::new(),
        ..page.clone()
    };
    assert_eq!(
        store.find_status_page(&page.id).await?,
        Some(without_images.clone())
    );
    assert_eq!(
        store.find_status_page(" STATUS.example.test ").await?,
        Some(without_images)
    );
    for name in ["favicon", "logo", "dark-theme-logo", "cover-image"] {
        let image = store.image_of(ImageOwner::StatusPage, &page.id, name);
        let image = image.await?.ok_or(name)?;
        assert_eq!(image.file_type, "image/png", "{name}");
        assert_eq!(image.bytes, name.as_bytes(), "{name}");
    }
    for (owner_id, name) in [
        (plain.id.as_str(), "logo"),
        (page.id.as_str(), "banner"),
        ("page", "logo"),
    ] {
        let none = store
            .image_of(ImageOwner::StatusPage, owner_id, name)
            .await?;
        assert_eq!(none, None, "{owner_id} {name}");
    }
    // A file of another project is not shown, whatever the page's row says.
    if let Some(pool) = store.pool() {
        let elsewhere = Uuid::new_v4();
        testing::ensure_project(pool, elsewhere).await?;
        let moved = sqlx::query(
            r#"UPDATE "File" SET "projectId" = $1
               WHERE "_id" = (SELECT "coverImageFileId" FROM "StatusPage" WHERE "_id"::text = $2)"#,
        )
        .bind(elsewhere)
        .bind(&page.id)
        .execute(pool)
        .await?;
        assert_eq!(moved.rows_affected(), 1);
        let cover = store.image_of(ImageOwner::StatusPage, &page.id, "cover-image");
        assert_eq!(cover.await?, None);
    }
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
        domains: Vec::new(),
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

/// Every method answers from the run's store: non-UUID / unknown lookups
/// return empty/None cleanly on both in-memory and PostgreSQL stores, and
/// status page content is served from the run's store as well.
async fn every_store_method_answers_from_the_run_store() -> TwinResult {
    let store: Arc<TwinStore> = testing::store(&PlatformConfig::default());
    let now = at(1, 0)?;

    assert_eq!(store.get_slo("p", "s").await?, None);
    assert!(store.list_slos("p").await?.is_empty());
    assert!(store.list_burn_rate_rules("s").await?.is_empty());
    store.add_burn_rate_rules(Vec::new()).await?;
    assert!(store.list_policy_tiers("s").await?.is_empty());
    // The database's tiers are created through its service, never by its store.
    assert_eq!(
        store.add_policy_tiers(Vec::new()).await.is_ok(),
        store.pg_pool().is_none()
    );
    assert_eq!(store.get_follow_up("Incident", "r").await?, None);
    assert_eq!(store.get_security_case("p", "c").await?, None);
    assert!(store.list_security_cases("p").await?.is_empty());
    assert_eq!(store.get_playbook_run("p", "r").await?, None);
    assert!(
        !store
            .cas_playbook_run(1, PlaybookRunStatus::Queued, playbook_run())
            .await?
    );
    assert_eq!(store.get_blocklist_feed("f").await?, None);
    store.record_blocklist_feed_fetch("f", now).await?;
    assert_eq!(store.get_data_source("p", "d").await?, None);
    assert_eq!(store.find_dashboard("d").await?, None);
    assert_eq!(
        store
            .find_calendar_feed_by_token_hash(CalendarFeedKind::OnCallUser, "h")
            .await?,
        None
    );
    assert_eq!(
        store
            .find_calendar_feed_by_scope(CalendarFeedKind::OnCallUser, "p", None, None)
            .await?,
        None
    );
    assert!(store.list_member_project_ids("u").await?.is_empty());
    assert!(store
        .list_user_shift_schedules("u", &["p".to_string()], Utc::now(), Utc::now())
        .await?
        .is_empty());
    assert_eq!(store.find_short_link("s").await?, None);
    store.delete_short_link("s").await?;

    let project = id();
    let page = StatusPageRecord {
        id: id(),
        project_id: project,
        name: "Content Page".to_string(),
        is_public: true,
        ..StatusPageRecord::default()
    };
    store.seed_status_page(page.clone()).await?;
    store
        .seed_status_page_content(
            &page.id,
            StatusPageContent {
                overall_status: "Operational".to_string(),
                ..StatusPageContent::default()
            },
        )
        .await?;
    assert_eq!(
        store.status_page_content(&page.id).await?.overall_status,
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
    assert!(read.domains.is_empty());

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
    assert_eq!(
        ou_crypto::decrypt_strict(&cipher, &node_secret())
            .ok_or("not encrypted with this secret")?,
        "rust-token"
    );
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
        store.status_page_content(&page.id).await.err(),
        store.get_slo(&project, &page.id).await.err(),
        store.list_slos(&project).await.err(),
        store.list_burn_rate_rules(&page.id).await.err(),
        store.list_policy_tiers(&page.id).await.err(),
        store.get_follow_up("Incident", &page.id).await.err(),
        store.get_security_case(&project, &page.id).await.err(),
        store.list_security_cases(&project).await.err(),
        store.get_playbook_run(&project, &page.id).await.err(),
        store.get_blocklist_feed(&page.id).await.err(),
        store.get_data_source(&project, &page.id).await.err(),
        store.find_dashboard(&page.id).await.err(),
        store
            .find_calendar_feed_by_token_hash(CalendarFeedKind::OnCallUser, "hash")
            .await
            .err(),
        store
            .find_calendar_feed_by_scope(CalendarFeedKind::OnCallProject, &project, None, None)
            .await
            .err(),
        store.list_member_project_ids(&project).await.err(),
        store
            .list_user_shift_schedules(
                &project,
                std::slice::from_ref(&project),
                Utc::now(),
                Utc::now(),
            )
            .await
            .err(),
        store.find_short_link("short123").await.err(),
    ];
    for (index, error) in lost.into_iter().enumerate() {
        match error {
            Some(PlatformError::ServiceUnavailable { message, .. }) => {
                assert_eq!(message, STORE_UNAVAILABLE_MESSAGE, "{index}");
            }
            other => return Err(format!("{index}: {other:?}").into()),
        }
    }
    drop(database);
    Ok(())
}

/// Live PostgreSQL round-trip for SLOs, burn-rate rules, and error budget policy tiers.
#[tokio::test]
async fn pg_slos_burn_rate_rules_and_policy_tiers() -> TestResult {
    let Some((database, pool)) = database().await? else {
        return Ok(());
    };
    let project = Uuid::new_v4();
    testing::ensure_project(&pool, project).await?;

    let op_status = Uuid::new_v4();
    let down_status = Uuid::new_v4();
    for (sid, name, is_op, is_off, prio) in [
        (op_status, "Operational", true, false, 1i32),
        (down_status, "Offline", false, true, 3i32),
    ] {
        sqlx::query(
            r#"INSERT INTO "MonitorStatus" (
                   "_id", "projectId", "name", "slug", "color",
                   "isOperationalState", "isOfflineState", "priority",
                   "version", "createdByActorType", "createdAt", "updatedAt"
               ) VALUES ($1, $2, $3, $4, '#22C55E', $5, $6, $7, 1, 'System', now(), now())"#,
        )
        .bind(sid)
        .bind(project)
        .bind(name)
        .bind(format!("ms-{}", sid.simple()))
        .bind(is_op)
        .bind(is_off)
        .bind(prio)
        .execute(&pool)
        .await?;
    }

    let monitor = Uuid::new_v4();
    let first_measured = at(1, 0)?;
    sqlx::query(
        r#"INSERT INTO "Monitor" (
               "_id", "projectId", "name", "slug", "monitorType",
               "currentMonitorStatusId", "firstMeasuredAt",
               "version", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, $2, 'Checkout API', $3, 'API', $4, $5, 1, 'System', now(), now())"#,
    )
    .bind(monitor)
    .bind(project)
    .bind(format!("mon-{}", monitor.simple()))
    .bind(op_status)
    .bind(first_measured)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "MonitorStatusTimeline" (
               "_id", "projectId", "monitorId", "monitorStatusId",
               "startsAt", "endsAt", "isMonitoringOff",
               "version", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, $2, $3, $4, $5, $6, false, 1, 'System', now(), now())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(monitor)
    .bind(down_status)
    .bind(at(2, 10)?)
    .bind(at(2, 11)?)
    .execute(&pool)
    .await?;

    // Two share the top of the list and two its end: the older of each has the higher ID.
    let sev_crit = Uuid::from_u128(u128::MAX);
    let sev_warn = Uuid::new_v4();
    let sev_info = Uuid::from_u128(u128::MAX - 1);
    let newer_info = Uuid::from_u128(1);
    for (sid, name, order) in [
        (sev_crit, "Critical", 1i16),
        (sev_warn, "Warning", 2i16),
        (sev_info, "Info", 3i16),
        (Uuid::from_u128(2), "Newer critical", 1i16),
        (newer_info, "Newer info", 3i16),
    ] {
        sqlx::query(
            r#"INSERT INTO "AlertSeverity" (
                   "_id", "projectId", "name", "slug", "color", "order",
                   "version", "createdByActorType", "createdAt", "updatedAt"
               ) VALUES ($1, $2, $3, $4, '#EF4444', $5, 1, 'System', now(), now())"#,
        )
        .bind(sid)
        .bind(project)
        .bind(name)
        .bind(format!("sev-{}", sid.simple()))
        .bind(order)
        .execute(&pool)
        .await?;
    }

    let uptime_slo = Uuid::new_v4();
    let frozen_at = at(3, 12)?;
    sqlx::query(
        r#"INSERT INTO "ServiceLevelObjective" (
               "_id", "projectId", "name", "slug", "sliType", "multiMonitorMode",
               "targetPercentage", "windowType", "windowDays", "timezone",
               "atRiskThresholdPercentage", "sloStatus",
               "currentErrorBudgetPolicyTierName", "deploymentsAllowed", "deploymentsFrozenAt",
               "version", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES (
               $1, $2, 'Checkout Uptime', $3, 'Monitor Uptime', 'Monitor Seconds Average',
               99.95::float8::numeric, 'Rolling', 28, 'America/New_York',
               25, 'At Risk', 'Budget exhausted', false, $4,
               1, 'System', now(), now()
           )"#,
    )
    .bind(uptime_slo)
    .bind(project)
    .bind(format!("slo-{}", uptime_slo.simple()))
    .bind(frozen_at)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "ServiceLevelObjectiveMonitor" ("serviceLevelObjectiveId", "monitorId")
           VALUES ($1, $2)"#,
    )
    .bind(uptime_slo)
    .bind(monitor)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "ServiceLevelObjectiveDownMonitorStatus" ("serviceLevelObjectiveId", "monitorStatusId")
           VALUES ($1, $2)"#,
    )
    .bind(uptime_slo)
    .bind(down_status)
    .execute(&pool)
    .await?;

    let metric_slo = Uuid::new_v4();
    let metric_cfg = json!({
        "metricName": "http.server.request.duration",
        "kind": "Histogram",
        "goodAtOrUnder": 0.25,
        "filter": "@http.route:/checkout*"
    });
    sqlx::query(
        r#"INSERT INTO "ServiceLevelObjective" (
               "_id", "projectId", "name", "slug", "sliType", "metricQueryConfig",
               "targetPercentage", "windowType", "windowDays", "sloStatus",
               "version", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES (
               $1, $2, 'Checkout Latency', $3, 'Metric', $4,
               99.5::float8::numeric, 'Calendar Month', 30, 'Waiting',
               1, 'System', now(), now()
           )"#,
    )
    .bind(metric_slo)
    .bind(project)
    .bind(format!("slo-{}", metric_slo.simple()))
    .bind(&metric_cfg)
    .execute(&pool)
    .await?;

    let store = PgPlatformStore::new(pool.clone(), &PlatformConfig::default());
    let read_uptime = store
        .get_slo(&project.to_string(), &uptime_slo.to_string())
        .await?
        .ok_or("uptime slo")?;
    assert_eq!(read_uptime.name, "Checkout Uptime");
    assert_eq!(read_uptime.sli_type, SliType::MonitorUptime);
    assert!((read_uptime.target_percentage - 99.95).abs() < 1e-6);
    assert_eq!(read_uptime.window_type, SloWindowType::Rolling);
    assert_eq!(read_uptime.window_days, Some(28));
    assert_eq!(read_uptime.timezone.as_deref(), Some("America/New_York"));
    assert_eq!(
        read_uptime.multi_monitor_mode,
        SloMultiMonitorMode::MonitorSecondsAverage
    );
    assert_eq!(read_uptime.monitor_ids, vec![monitor.to_string()]);
    assert_eq!(
        read_uptime
            .monitor_names
            .get(&monitor.to_string())
            .map(String::as_str),
        Some("Checkout API")
    );
    assert_eq!(
        read_uptime.downtime_status_ids,
        vec![down_status.to_string()]
    );
    // Whoever measures the SLO reads the time it needs.
    assert!(read_uptime.monitor_timelines.is_empty());
    assert_eq!(read_uptime.status, SloStatus::AtRisk);
    assert!((read_uptime.at_risk_threshold_percentage - 25.0).abs() < 1e-6);
    assert!(!read_uptime.deployments_allowed);
    assert_eq!(read_uptime.deployments_frozen_at, Some(frozen_at));

    let all_slos = store.list_slos(&project.to_string()).await?;
    assert_eq!(all_slos.len(), 2);
    assert!(all_slos.iter().all(|slo| slo.monitor_timelines.is_empty()));
    let read_metric = all_slos
        .iter()
        .find(|s| s.id == metric_slo.to_string())
        .ok_or("metric slo")?;
    assert_eq!(read_metric.sli_type, SliType::Metric);
    assert_eq!(read_metric.window_type, SloWindowType::CalendarMonth);
    assert_eq!(read_metric.status, SloStatus::Waiting);
    assert_eq!(
        read_metric.metric_query_config.as_ref().map(|c| (
            c.metric_name.as_str(),
            c.kind,
            c.good_at_or_under
        )),
        Some((
            "http.server.request.duration",
            SloMetricKind::Histogram,
            Some(0.25)
        ))
    );

    // Burn rate rules: MostSevere, LeastSevere, and explicit middle UUID.
    let rule_fast = SloBurnRateRuleRecord {
        id: id(),
        slo_id: uptime_slo.to_string(),
        project_id: project.to_string(),
        name: "Fast burn".to_string(),
        budget_percentage: 2.0,
        burn_rate_threshold: 14.4,
        long_window_in_minutes: 60,
        short_window_in_minutes: 5,
        refire_suppression_minutes: Some(30),
        alert_severity: "MostSevere".to_string(),
        is_enabled: true,
    };
    let rule_slow = SloBurnRateRuleRecord {
        id: id(),
        slo_id: uptime_slo.to_string(),
        project_id: project.to_string(),
        name: "Slow burn".to_string(),
        budget_percentage: 10.0,
        burn_rate_threshold: 1.0,
        long_window_in_minutes: 4320,
        short_window_in_minutes: 360,
        refire_suppression_minutes: None,
        alert_severity: "LeastSevere".to_string(),
        is_enabled: true,
    };
    let rule_mid = SloBurnRateRuleRecord {
        id: id(),
        slo_id: uptime_slo.to_string(),
        project_id: project.to_string(),
        name: "Medium burn".to_string(),
        budget_percentage: 5.0,
        burn_rate_threshold: 6.0,
        long_window_in_minutes: 360,
        short_window_in_minutes: 30,
        refire_suppression_minutes: Some(60),
        alert_severity: sev_warn.to_string(),
        is_enabled: false,
    };
    store
        .add_burn_rate_rules(vec![rule_fast.clone(), rule_slow.clone(), rule_mid.clone()])
        .await?;
    let rules = store.list_burn_rate_rules(&uptime_slo.to_string()).await?;
    assert_eq!(rules.len(), 3);
    // Of two most severe the older, and of two least severe the newer: the first of the list and
    // the last.
    for (rule, severity) in [("Fast burn", sev_crit), ("Slow burn", newer_info)] {
        let kept: Uuid = sqlx::query_scalar(
            r#"SELECT "alertSeverityId" FROM "ServiceLevelObjectiveBurnRateRule"
               WHERE "projectId" = $1 AND "name" = $2"#,
        )
        .bind(project)
        .bind(rule)
        .fetch_one(&pool)
        .await?;
        assert_eq!(kept, severity, "{rule}");
    }
    let read_fast = rules
        .iter()
        .find(|r| r.name == "Fast burn")
        .ok_or("fast burn rule")?;
    assert!((read_fast.budget_percentage - 0.0).abs() < 1e-6);
    assert!((read_fast.burn_rate_threshold - 14.4).abs() < 1e-6);
    assert_eq!(read_fast.alert_severity, "MostSevere");
    assert_eq!(read_fast.refire_suppression_minutes, Some(30));

    let read_slow = rules
        .iter()
        .find(|r| r.name == "Slow burn")
        .ok_or("slow burn rule")?;
    assert_eq!(read_slow.alert_severity, "LeastSevere");

    let read_mid = rules
        .iter()
        .find(|r| r.name == "Medium burn")
        .ok_or("medium burn rule")?;
    assert_eq!(read_mid.alert_severity, sev_warn.to_string());
    assert!(!read_mid.is_enabled);

    // Policy tiers: ordered descending by thresholdPercentage.
    let tier_caution = SloErrorBudgetPolicyTierRecord {
        id: id(),
        slo_id: uptime_slo.to_string(),
        project_id: project.to_string(),
        name: "Caution".to_string(),
        threshold_percentage: 50.0,
        what_we_do: "Prioritize reliability fixes.".to_string(),
        freezes_deployments: false,
    };
    let tier_freeze = SloErrorBudgetPolicyTierRecord {
        id: id(),
        slo_id: uptime_slo.to_string(),
        project_id: project.to_string(),
        name: "Budget exhausted".to_string(),
        threshold_percentage: 0.0,
        what_we_do: "Freeze non-emergency releases.".to_string(),
        freezes_deployments: true,
    };
    for tier in [&tier_freeze, &tier_caution] {
        sqlx::query(
            r#"INSERT INTO "ServiceLevelObjectiveErrorBudgetPolicyTier" (
                   "_id", "version", "projectId", "serviceLevelObjectiveId", "name",
                   "thresholdPercentage", "whatWeDo", "freezesDeployments", "isEnabled",
                   "createdAt", "updatedAt"
               ) VALUES ($1::uuid, 1, $2, $3, $4, $5::float8::numeric, $6, $7, TRUE, NOW(), NOW())"#,
        )
        .bind(&tier.id)
        .bind(project)
        .bind(uptime_slo)
        .bind(&tier.name)
        .bind(tier.threshold_percentage)
        .bind(&tier.what_we_do)
        .bind(tier.freezes_deployments)
        .execute(&pool)
        .await?;
    }
    let tiers = store.list_policy_tiers(&uptime_slo.to_string()).await?;
    assert_eq!(tiers, vec![tier_caution, tier_freeze]);

    pool.close().await;
    drop(database);
    Ok(())
}

/// Live PostgreSQL computation of StatusPageContent: worst overall status,
/// uptime percentage over reportDataInDays, resources (direct + monitor group),
/// incidents, episodes, scheduled maintenances, announcements, and show* flags.
#[tokio::test]
async fn pg_status_page_content_computes_status_uptime_and_lists() -> TestResult {
    let Some((database, pool)) = database().await? else {
        return Ok(());
    };
    let project = Uuid::new_v4();
    testing::ensure_project(&pool, project).await?;

    let page_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "StatusPage" (
               "_id", "projectId", "name", "slug", "isPublicStatusPage",
               "reportDataInDays", "showIncidentsOnStatusPage", "showEpisodesOnStatusPage",
               "showScheduledMaintenanceEventsOnStatusPage", "showAnnouncementsOnStatusPage",
               "version", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, $2, 'Acme Live', $3, true, 10, true, true, true, true, 1, 'System', now(), now())"#,
    )
    .bind(page_id)
    .bind(project)
    .bind(format!("sp-{}", page_id.simple()))
    .execute(&pool)
    .await?;

    let op_st = Uuid::new_v4();
    let deg_st = Uuid::new_v4();
    let off_st = Uuid::new_v4();
    for (sid, name, is_op, is_off, prio) in [
        (op_st, "Operational", true, false, 1i32),
        (deg_st, "Degraded", false, false, 2i32),
        (off_st, "Offline", false, true, 3i32),
    ] {
        sqlx::query(
            r#"INSERT INTO "MonitorStatus" (
                   "_id", "projectId", "name", "slug", "color",
                   "isOperationalState", "isOfflineState", "priority",
                   "version", "createdByActorType", "createdAt", "updatedAt"
               ) VALUES ($1, $2, $3, $4, '#22C55E', $5, $6, $7, 1, 'System', now(), now())"#,
        )
        .bind(sid)
        .bind(project)
        .bind(name)
        .bind(format!("st-{}", sid.simple()))
        .bind(is_op)
        .bind(is_off)
        .bind(prio)
        .execute(&pool)
        .await?;
    }

    sqlx::query(
        r#"INSERT INTO "StatusPageDownMonitorStatus" ("statusPageId", "monitorStatusId")
           VALUES ($1, $2)"#,
    )
    .bind(page_id)
    .bind(off_st)
    .execute(&pool)
    .await?;

    let mon_direct = Uuid::new_v4();
    let mon_grouped = Uuid::new_v4();
    for (mid, name, st) in [
        (mon_direct, "API Gateway", deg_st),
        (mon_grouped, "EU Worker", off_st),
    ] {
        sqlx::query(
            r#"INSERT INTO "Monitor" (
                   "_id", "projectId", "name", "slug", "monitorType",
                   "currentMonitorStatusId", "version", "createdByActorType",
                   "createdAt", "updatedAt"
               ) VALUES ($1, $2, $3, $4, 'Website', $5, 1, 'System', now(), now())"#,
        )
        .bind(mid)
        .bind(project)
        .bind(name)
        .bind(format!("mon-{}", mid.simple()))
        .bind(st)
        .execute(&pool)
        .await?;
    }

    let mon_group = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "MonitorGroup" (
               "_id", "projectId", "name", "slug", "version",
               "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, $2, 'Workers', $3, 1, 'System', now(), now())"#,
    )
    .bind(mon_group)
    .bind(project)
    .bind(format!("mg-{}", mon_group.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "MonitorGroupResource" (
               "_id", "projectId", "monitorGroupId", "monitorId",
               "version", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, $2, $3, $4, 1, 'System', now(), now())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(mon_group)
    .bind(mon_grouped)
    .execute(&pool)
    .await?;

    let res_direct = Uuid::new_v4();
    let res_group = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "StatusPageResource" (
               "_id", "projectId", "statusPageId", "monitorId", "displayName",
               "order", "version", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, $2, $3, $4, 'API', 1, 1, 'System', now(), now())"#,
    )
    .bind(res_direct)
    .bind(project)
    .bind(page_id)
    .bind(mon_direct)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "StatusPageResource" (
               "_id", "projectId", "statusPageId", "monitorGroupId", "displayName",
               "order", "version", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, $2, $3, $4, 'Workers', 2, 1, 'System', now(), now())"#,
    )
    .bind(res_group)
    .bind(project)
    .bind(page_id)
    .bind(mon_group)
    .execute(&pool)
    .await?;

    // Timeline on mon_direct: 9h Operational + 1h Offline + 2h monitoring-off -> 90.0% uptime.
    let now = Utc::now();
    for (st, start_offset_h, end_offset_h, off) in [
        (op_st, 12i64, 3i64, false),
        (off_st, 3i64, 2i64, false),
        (off_st, 2i64, 0i64, true),
    ] {
        sqlx::query(
            r#"INSERT INTO "MonitorStatusTimeline" (
                   "_id", "projectId", "monitorId", "monitorStatusId",
                   "startsAt", "endsAt", "isMonitoringOff",
                   "version", "createdByActorType", "createdAt", "updatedAt"
               ) VALUES ($1, $2, $3, $4, $5, $6, $7, 1, 'System', now(), now())"#,
        )
        .bind(Uuid::new_v4())
        .bind(project)
        .bind(mon_direct)
        .bind(st)
        .bind(now - chrono::Duration::hours(start_offset_h))
        .bind(now - chrono::Duration::hours(end_offset_h))
        .bind(off)
        .execute(&pool)
        .await?;
    }

    // Incident (visible via monitor), private incident (must be excluded), and episode.
    let inc_state = Uuid::new_v4();
    let inc_sev = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentState" (
               "_id", "projectId", "name", "slug", "color", "isCreatedState", "order",
               "version", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, $2, 'Investigating', $3, '#EF4444', true, 1, 1, 'System', now(), now())"#,
    )
    .bind(inc_state)
    .bind(project)
    .bind(format!("is-{}", inc_state.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" (
               "_id", "projectId", "name", "slug", "color", "order",
               "version", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, $2, 'Sev1', $3, '#EF4444', 1, 1, 'System', now(), now())"#,
    )
    .bind(inc_sev)
    .bind(project)
    .bind(format!("isev-{}", inc_sev.simple()))
    .execute(&pool)
    .await?;

    let public_inc = Uuid::new_v4();
    let private_inc = Uuid::new_v4();
    for (iid, title, is_priv) in [
        (public_inc, "EU Worker Outage", false),
        (private_inc, "Internal Secret Incident", true),
    ] {
        sqlx::query(
            r#"INSERT INTO "Incident" (
                   "_id", "projectId", "title", "description", "slug",
                   "currentIncidentStateId", "incidentSeverityId",
                   "isVisibleOnStatusPage", "isPrivate", "declaredAt",
                   "version", "createdByActorType", "createdAt", "updatedAt"
               ) VALUES ($1, $2, $3, 'Details', $4, $5, $6, true, $7, now(), 1, 'System', now(), now())"#,
        )
        .bind(iid)
        .bind(project)
        .bind(title)
        .bind(format!("inc-{}", iid.simple()))
        .bind(inc_state)
        .bind(inc_sev)
        .bind(is_priv)
        .execute(&pool)
        .await?;
        sqlx::query(r#"INSERT INTO "IncidentMonitor" ("incidentId", "monitorId") VALUES ($1, $2)"#)
            .bind(iid)
            .bind(mon_grouped)
            .execute(&pool)
            .await?;
    }

    let episode_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentEpisode" (
               "_id", "projectId", "title", "description",
               "currentIncidentStateId", "incidentSeverityId",
               "isVisibleOnStatusPage", "isPrivate", "declaredAt",
               "version", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, $2, 'Regional Episode', 'Correlated', $3, $4, true, false, now(), 1, 'System', now(), now())"#,
    )
    .bind(episode_id)
    .bind(project)
    .bind(inc_state)
    .bind(inc_sev)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentEpisodeMember" (
               "_id", "projectId", "incidentEpisodeId", "incidentId",
               "version", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, $2, $3, $4, 1, 'System', now(), now())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(episode_id)
    .bind(public_inc)
    .execute(&pool)
    .await?;

    // Scheduled maintenance + announcement.
    let sm_state = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ScheduledMaintenanceState" (
               "_id", "projectId", "name", "slug", "color", "isScheduledState", "order",
               "version", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, $2, 'Scheduled', $3, '#4A90E2', true, 1, 1, 'System', now(), now())"#,
    )
    .bind(sm_state)
    .bind(project)
    .bind(format!("sms-{}", sm_state.simple()))
    .execute(&pool)
    .await?;
    let sm_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ScheduledMaintenance" (
               "_id", "projectId", "title", "description", "slug",
               "currentScheduledMaintenanceStateId", "startsAt", "endsAt",
               "isVisibleOnStatusPage", "version", "createdByActorType",
               "createdAt", "updatedAt"
           ) VALUES ($1, $2, 'DB Upgrade', 'Rolling', $3, $4, now(), now() + interval '2 hours', true, 1, 'System', now(), now())"#,
    )
    .bind(sm_id)
    .bind(project)
    .bind(format!("sm-{}", sm_id.simple()))
    .bind(sm_state)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "ScheduledMaintenanceStatusPage" ("scheduledMaintenanceId", "statusPageId")
           VALUES ($1, $2)"#,
    )
    .bind(sm_id)
    .bind(page_id)
    .execute(&pool)
    .await?;

    let ann_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "StatusPageAnnouncement" (
               "_id", "projectId", "title", "description", "showAnnouncementAt",
               "version", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, $2, 'New EU POP', 'Live now', now() - interval '1 hour', 1, 'System', now(), now())"#,
    )
    .bind(ann_id)
    .bind(project)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AnnouncementStatusPage" ("announcementId", "statusPageId")
           VALUES ($1, $2)"#,
    )
    .bind(ann_id)
    .bind(page_id)
    .execute(&pool)
    .await?;

    let store = PgPlatformStore::new(pool.clone(), &PlatformConfig::default());
    let content = store.status_page_content(&page_id.to_string()).await?;
    assert_eq!(content.overall_status, "Offline");
    assert!(
        (content.uptime_percentage - 90.0).abs() < 0.05,
        "uptime was {}",
        content.uptime_percentage
    );
    assert_eq!(content.resources.len(), 2);
    assert_eq!(content.incidents.len(), 1);
    assert_eq!(
        content.incidents[0]
            .get("id")
            .and_then(serde_json::Value::as_str),
        Some(public_inc.to_string().as_str())
    );
    assert_eq!(
        content.incidents[0]
            .get("_id")
            .and_then(serde_json::Value::as_str),
        Some(public_inc.to_string().as_str())
    );
    assert_eq!(content.episodes.len(), 1);
    assert_eq!(
        content.episodes[0]
            .get("id")
            .and_then(serde_json::Value::as_str),
        Some(episode_id.to_string().as_str())
    );
    assert_eq!(content.scheduled_maintenances.len(), 1);
    assert_eq!(
        content.scheduled_maintenances[0]
            .get("id")
            .and_then(serde_json::Value::as_str),
        Some(sm_id.to_string().as_str())
    );
    assert_eq!(content.announcements.len(), 1);
    assert_eq!(
        content.announcements[0]
            .get("id")
            .and_then(serde_json::Value::as_str),
        Some(ann_id.to_string().as_str())
    );

    // Verify HTTP item handlers match the emitted "id" field on PostgreSQL.
    let state = Arc::new(PlatformDomainState::with_components(
        PlatformConfig::default(),
        Arc::new(store.clone()),
        Arc::new(InMemoryDataSourceExecutor::default()),
        Arc::new(InMemoryOAuthProvider),
    ));
    let router = common::router(state);
    for uri in [
        format!("/api/status-page/incidents/{page_id}/{public_inc}"),
        format!("/api/status-page/episodes/{page_id}/{episode_id}"),
        format!("/api/status-page/scheduled-maintenance-events/{page_id}/{sm_id}"),
    ] {
        let resp = common::send(&router, Method::GET, &uri, &[], None).await?;
        assert_eq!(resp.status, StatusCode::OK, "{uri}");
    }

    // Turning off show* flags suppresses those sections.
    sqlx::query(
        r#"UPDATE "StatusPage"
           SET "showIncidentsOnStatusPage" = false,
               "showEpisodesOnStatusPage" = false,
               "showScheduledMaintenanceEventsOnStatusPage" = false,
               "showAnnouncementsOnStatusPage" = false
           WHERE "_id" = $1"#,
    )
    .bind(page_id)
    .execute(&pool)
    .await?;
    let hidden = store.status_page_content(&page_id.to_string()).await?;
    assert!(hidden.incidents.is_empty());
    assert!(hidden.episodes.is_empty());
    assert!(hidden.scheduled_maintenances.is_empty());
    assert!(hidden.announcements.is_empty());

    pool.close().await;
    drop(database);
    Ok(())
}

/// Live PostgreSQL round-trip for Form Follow-Ups: case-insensitive record_type,
/// FK safety when target row exists vs does not exist, encrypted follower accessToken,
/// follower soft-delete & re-add, and FormSubmissionMessage replies.
#[tokio::test]
async fn pg_form_follow_ups_round_trip_with_fk_safety_and_encryption() -> TestResult {
    let Some((database, pool)) = database().await? else {
        return Ok(());
    };
    let config = PlatformConfig {
        encryption_secret: node_secret(),
        ..PlatformConfig::default()
    };
    let seeding = TwinStore::over(pool.clone(), &config);
    let project = Uuid::new_v4();
    let form_id = Uuid::new_v4();
    seeding
        .seed_form(FormRecord {
            id: form_id.to_string(),
            project_id: project.to_string(),
            share_key: id(),
            title: "Support".to_string(),
            description: "Help".to_string(),
            fields: vec![],
            is_enabled: true,
            require_sign_in: false,
            ip_allowlist: vec![],
            ..FormRecord::default()
        })
        .await?;

    // Real Incident target for FK binding test.
    let inc_state = Uuid::new_v4();
    let inc_sev = Uuid::new_v4();
    let real_inc = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentState" (
               "_id", "projectId", "name", "slug", "color", "order",
               "version", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, $2, 'Open', $3, '#EF4444', 1, 1, 'System', now(), now())"#,
    )
    .bind(inc_state)
    .bind(project)
    .bind(format!("ist-{}", inc_state.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" (
               "_id", "projectId", "name", "slug", "color", "order",
               "version", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, $2, 'High', $3, '#EF4444', 1, 1, 'System', now(), now())"#,
    )
    .bind(inc_sev)
    .bind(project)
    .bind(format!("isv-{}", inc_sev.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Incident" (
               "_id", "projectId", "title", "slug", "currentIncidentStateId",
               "incidentSeverityId", "version", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, $2, 'Broken checkout', $3, $4, $5, 1, 'System', now(), now())"#,
    )
    .bind(real_inc)
    .bind(project)
    .bind(format!("inc-{}", real_inc.simple()))
    .bind(inc_state)
    .bind(inc_sev)
    .execute(&pool)
    .await?;

    let store = PgPlatformStore::new(pool.clone(), &config);
    let follower_a = id();
    let follower_b = id();
    let staff_user = id();
    let reply_id = id();
    let rec = FormFollowUpRecord {
        record_id: real_inc.to_string(),
        record_type: "incident".to_string(),
        form_id: form_id.to_string(),
        project_id: project.to_string(),
        submitter_email: "alice@example.test".to_string(),
        answers: json!({ "summary": "Checkout returns 500" }),
        replies: vec![json!({
            "id": reply_id,
            "staffUserId": staff_user,
            "message": "Looking into it now.",
            "createdAt": at(5, 10)?.to_rfc3339(),
        })],
        followers: BTreeMap::from([
            (follower_a.clone(), "alice@example.test".to_string()),
            (follower_b.clone(), "bob@example.test".to_string()),
        ]),
    };
    store.create_follow_up(rec.clone()).await?;

    // Verify incidentId FK was bound and follower accessToken is encrypted.
    let linked_inc: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT "incidentId" FROM "FormSubmission" WHERE "incidentId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(real_inc)
    .fetch_optional(&pool)
    .await?;
    assert_eq!(linked_inc, Some(real_inc));

    let enc_token: String = sqlx::query_scalar(
        r#"SELECT "accessToken" FROM "FormSubmissionFollower" WHERE "_id" = $1::uuid"#,
    )
    .bind(&follower_a)
    .fetch_one(&pool)
    .await?;
    assert!(enc_token.starts_with(ou_crypto::ENCRYPTED_VALUE_PREFIX));
    assert_eq!(
        ou_crypto::decrypt_strict(&enc_token, &node_secret())
            .ok_or("not encrypted with this secret")?
            .len(),
        64
    );

    // Case-insensitive record_type lookup returns full follow-up.
    let loaded = store
        .get_follow_up("Incident", &real_inc.to_string())
        .await?
        .ok_or("follow up")?;
    assert_eq!(loaded.record_id, real_inc.to_string());
    assert_eq!(loaded.record_type, "Incident");
    assert_eq!(loaded.submitter_email, "alice@example.test");
    assert_eq!(loaded.answers, json!({ "summary": "Checkout returns 500" }));
    assert_eq!(loaded.followers.len(), 2);
    assert_eq!(loaded.replies.len(), 1);
    assert_eq!(
        loaded.replies[0]
            .get("message")
            .and_then(serde_json::Value::as_str),
        Some("Looking into it now.")
    );
    assert_eq!(
        loaded.replies[0]
            .get("staffUserId")
            .and_then(serde_json::Value::as_str),
        Some(staff_user.as_str())
    );

    // Removing follower_b takes their row away; the same email is added again under a new ID.
    let detail = store
        .find_form_follow_up_by_id(&rec.form_id, &rec.record_id)
        .await?
        .ok_or("detail")?;
    let bob = detail
        .followers
        .iter()
        .find(|person| person.id == follower_b)
        .ok_or("follower b")?;
    store.remove_follow_up_follower(&detail, bob).await?;
    let is_there: bool = sqlx::query_scalar(
        r#"SELECT EXISTS (SELECT 1 FROM "FormSubmissionFollower" WHERE "_id" = $1::uuid)"#,
    )
    .bind(&follower_b)
    .fetch_one(&pool)
    .await?;
    assert!(!is_there);

    let follower_b2 = id();
    let bob_again = FormFollowerRecord {
        id: follower_b2.clone(),
        ..bob.clone()
    };
    store.add_follow_up_follower(&detail, &bob_again).await?;
    let reloaded = store
        .get_follow_up("incident", &real_inc.to_string())
        .await?
        .ok_or("reloaded")?;
    assert_eq!(
        reloaded.followers.get(&follower_b2).map(String::as_str),
        Some("bob@example.test")
    );

    // FK safety: non-existent ScheduledMaintenance UUID stores _id = record_id with NULL FK.
    let detached_sm = id();
    store
        .create_follow_up(FormFollowUpRecord {
            record_id: detached_sm.clone(),
            record_type: "scheduled-maintenance".to_string(),
            form_id: form_id.to_string(),
            project_id: project.to_string(),
            submitter_email: "ops@example.test".to_string(),
            answers: json!({ "window": "Sunday" }),
            replies: Vec::new(),
            followers: BTreeMap::new(),
        })
        .await?;
    let detached = store
        .get_follow_up("ScheduledMaintenance", &detached_sm)
        .await?
        .ok_or("detached")?;
    assert_eq!(detached.record_id, detached_sm);
    assert_eq!(detached.record_type, "ScheduledMaintenance");

    pool.close().await;
    drop(database);
    Ok(())
}

/// Live PostgreSQL round-trip for Security Cases, AI actions, evidence files,
/// attached events, and FK safety on incidentId.
#[tokio::test]
async fn pg_security_cases_actions_and_evidence() -> TestResult {
    let Some((database, pool)) = database().await? else {
        return Ok(());
    };
    let project = Uuid::new_v4();
    testing::ensure_project(&pool, project).await?;

    let store = PgPlatformStore::new(pool.clone(), &PlatformConfig::default());
    let case_id = id();
    let action_uuid = id();
    let ev_uuid = id();
    let missing_incident = id();

    // Upsert with no pre-seeded statuses/priorities & a non-existent incidentId (FK safety!).
    let mut case = SecurityCaseRecord {
        id: case_id.clone(),
        project_id: project.to_string(),
        title: "Suspicious lateral movement".to_string(),
        severity: "Critical".to_string(),
        status: "Investigating".to_string(),
        declared_incident_id: Some(missing_incident),
        ai_triage_status: "Running".to_string(),
        ai_response_status: "TakenOver".to_string(),
        ai_response_actions: BTreeMap::from([
            (action_uuid.clone(), "Pending".to_string()),
            ("contain-host".to_string(), "Approved".to_string()),
        ]),
        evidence_files: BTreeMap::from([
            (
                ev_uuid.clone(),
                ("capture.pcap".to_string(), b"PCAP-BYTES".to_vec()),
            ),
            (
                "ev-log".to_string(),
                ("auth.log".to_string(), b"failed login".to_vec()),
            ),
        ]),
        attached_events: vec![json!({ "uid": "evt-1", "name": "SSH Brute Force" })],
    };
    store.upsert_security_case(case.clone()).await?;

    let read = store
        .get_security_case(&project.to_string(), &case_id)
        .await?
        .ok_or("case")?;
    assert_eq!(read.title, "Suspicious lateral movement");
    assert_eq!(read.severity, "Critical");
    assert_eq!(read.status, "Investigating");
    // Non-existent incident was safely omitted rather than violating FK.
    assert_eq!(read.declared_incident_id, None);
    assert_eq!(read.ai_triage_status, "Running");
    assert_eq!(read.ai_response_status, "TakenOver");
    assert_eq!(read.ai_response_actions, case.ai_response_actions);
    assert_eq!(read.evidence_files, case.evidence_files);
    assert_eq!(read.attached_events, case.attached_events);

    let listed = store.list_security_cases(&project.to_string()).await?;
    assert_eq!(listed, vec![read]);

    // Now update decision, add an event, and remove one evidence file.
    case.ai_response_actions
        .insert(action_uuid.clone(), "Declined".to_string());
    case.evidence_files.remove("ev-log");
    case.attached_events
        .push(json!({ "uid": "evt-2", "name": "Privilege Escalation" }));
    store.upsert_security_case(case.clone()).await?;

    let updated = store
        .get_security_case(&project.to_string(), &case_id)
        .await?
        .ok_or("updated case")?;
    assert_eq!(
        updated
            .ai_response_actions
            .get(&action_uuid)
            .map(String::as_str),
        Some("Declined")
    );
    assert_eq!(updated.evidence_files.len(), 1);
    assert_eq!(updated.attached_events.len(), 2);

    pool.close().await;
    drop(database);
    Ok(())
}

/// Live PostgreSQL round-trip and true atomic SQL CAS for Security Playbook Runs.
#[tokio::test]
async fn pg_security_playbook_runs_atomic_cas_and_node_format() -> TestResult {
    let Some((database, pool)) = database().await? else {
        return Ok(());
    };
    let project = Uuid::new_v4();
    testing::ensure_project(&pool, project).await?;
    let store = Arc::new(PgPlatformStore::new(
        pool.clone(),
        &PlatformConfig::default(),
    ));

    // Run without an explicit security_case_id must still satisfy PG NOT NULL FK
    // without polluting active list_security_cases.
    let run_id = id();
    let starter = id();
    let approver = id();
    let initial = SecurityPlaybookRunRecord {
        id: run_id.clone(),
        project_id: project.to_string(),
        security_case_id: None,
        playbook_name: "Block attacker IP".to_string(),
        status: PlaybookRunStatus::WaitingForApproval,
        triggered_by_user_id: starter.clone(),
        current_step_index: 0,
        step_results: vec![PlaybookStepResult {
            step_id: "step-1".to_string(),
            step_index: 0,
            title: "Block edge IP".to_string(),
            targets: vec![PlaybookStepTarget {
                value: "203.0.113.42".to_string(),
                kind: "ip".to_string(),
                state: "Pending".to_string(),
            }],
            decision: None,
            decided_by_user_id: None,
            decision_comment: None,
            kept_targets: Vec::new(),
        }],
        version: 1,
    };
    store.upsert_playbook_run(initial.clone()).await?;
    assert!(store
        .list_security_cases(&project.to_string())
        .await?
        .is_empty());

    let loaded = store
        .get_playbook_run(&project.to_string(), &run_id)
        .await?
        .ok_or("run")?;
    assert_eq!(loaded, initial);

    // Wrong version or wrong status fails CAS cleanly.
    assert!(
        !store
            .cas_playbook_run(99, PlaybookRunStatus::WaitingForApproval, loaded.clone())
            .await?
    );
    assert!(
        !store
            .cas_playbook_run(1, PlaybookRunStatus::Queued, loaded.clone())
            .await?
    );

    // Two concurrent CAS attempts racing on version 1: exactly ONE succeeds!
    let mut approved = loaded.clone();
    approved.status = PlaybookRunStatus::Completed;
    approved.step_results[0].decision = Some("Approved".to_string());
    approved.step_results[0].decided_by_user_id = Some(approver.clone());
    approved.step_results[0].decision_comment = Some("Confirmed malicious".to_string());
    approved.step_results[0].kept_targets = vec!["203.0.113.42".to_string()];
    approved.step_results[0].targets[0].state = "Contained".to_string();

    let mut rejected = loaded.clone();
    rejected.status = PlaybookRunStatus::Rejected;
    rejected.step_results[0].decision = Some("Rejected".to_string());

    let (r1, r2) = tokio::join!(
        store.cas_playbook_run(1, PlaybookRunStatus::WaitingForApproval, approved),
        store.cas_playbook_run(1, PlaybookRunStatus::WaitingForApproval, rejected),
    );
    assert_ne!(r1?, r2?, "exactly one concurrent CAS winner must succeed");

    let after = store
        .get_playbook_run(&project.to_string(), &run_id)
        .await?
        .ok_or("after cas")?;
    assert_eq!(after.version, 2);
    assert!(matches!(
        after.status,
        PlaybookRunStatus::Completed | PlaybookRunStatus::Rejected
    ));
    let completed_at: Option<DateTime<Utc>> = sqlx::query_scalar(
        r#"SELECT "completedAt" FROM "SecurityPlaybookRun" WHERE "_id" = $1::uuid"#,
    )
    .bind(&run_id)
    .fetch_one(&pool)
    .await?;
    assert!(completed_at.is_some());

    // Verify reading a Node-written row with plain JSON array stepResults & real SecurityCase.
    let real_case_id = id();
    store
        .upsert_security_case(SecurityCaseRecord {
            id: real_case_id.clone(),
            project_id: project.to_string(),
            title: "Node Case".to_string(),
            severity: "High".to_string(),
            status: "Open".to_string(),
            declared_incident_id: None,
            ai_triage_status: String::new(),
            ai_response_status: String::new(),
            ai_response_actions: BTreeMap::new(),
            evidence_files: BTreeMap::new(),
            attached_events: Vec::new(),
        })
        .await?;
    let node_run_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityPlaybookRun" (
               "_id", "projectId", "securityCaseId", "playbookName",
               "triggeredByUserId", "status", "stepResults", "currentStepIndex",
               "version", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES (
               $1, $2, $3::uuid, 'Node Playbook', $4::uuid, 'Pending Approval',
               '[{"stepId":"node-s1","title":"Isolate","targets":[{"value":"198.51.100.8","kind":"ip","status":"Pending"}]}]'::jsonb,
               0, 1, 'System', now(), now()
           )"#,
    )
    .bind(node_run_id)
    .bind(project)
    .bind(&real_case_id)
    .bind(&starter)
    .execute(&pool)
    .await?;

    let node_read = store
        .get_playbook_run(&project.to_string(), &node_run_id.to_string())
        .await?
        .ok_or("node playbook run")?;
    assert_eq!(
        node_read.security_case_id.as_deref(),
        Some(real_case_id.as_str())
    );
    assert_eq!(node_read.status, PlaybookRunStatus::WaitingForApproval);
    assert_eq!(node_read.step_results.len(), 1);
    assert_eq!(node_read.step_results[0].step_id, "node-s1");
    assert_eq!(node_read.step_results[0].targets[0].value, "198.51.100.8");

    pool.close().await;
    drop(database);
    Ok(())
}

/// Live PostgreSQL round-trip for Security Blocklist Feeds, active SecurityBlocks,
/// SecurityProtectedEntity, fetch logging, and revocation.
#[tokio::test]
async fn pg_blocklist_feeds_blocks_protected_entities_and_fetches() -> TestResult {
    let Some((database, pool)) = database().await? else {
        return Ok(());
    };
    let project = Uuid::new_v4();
    testing::ensure_project(&pool, project).await?;
    let store = PgPlatformStore::new(pool.clone(), &PlatformConfig::default());

    let feed_id = id();
    let grace = Utc::now() + chrono::Duration::hours(24);
    let mut feed = SecurityBlocklistFeedRecord {
        id: feed_id.clone(),
        project_id: project.to_string(),
        name: "Palo Alto Edge".to_string(),
        secret_hash: Some("hash-current-123".to_string()),
        previous_secret_hash: Some("hash-previous-000".to_string()),
        previous_secret_expires_at: Some(grace),
        source_ip_allowlist: vec!["198.51.100.1".to_string(), "203.0.113.0/24".to_string()],
        entries: Vec::new(),
        protected_addresses: HashSet::new(),
        protection_check_unavailable: false,
        fetch_count: 0,
        last_fetched_at: None,
    };
    store.upsert_blocklist_feed(feed.clone()).await?;

    // Seed blocks: active IPv4 Block, active IPv6 CIDR Block, Challenge w/ fallback (included),
    // Challenge w/o fallback (excluded), expired Block (excluded), Lifted Block (excluded).
    let future = Utc::now() + chrono::Duration::hours(2);
    let past = Utc::now() - chrono::Duration::hours(2);
    for (ind_type, val, action, state, exp, fallback, reason) in [
        (
            "IpAddress",
            "203.0.113.55",
            "Block",
            "Active",
            Some(future),
            false,
            Some("scanner"),
        ),
        (
            "Cidr",
            "2001:db8::/32",
            "Block",
            "Active",
            None,
            false,
            None,
        ),
        (
            "IpAddress",
            "198.51.100.9",
            "Challenge",
            "Active",
            None,
            true,
            Some("fallback"),
        ),
        (
            "IpAddress",
            "198.51.100.10",
            "Challenge",
            "Active",
            None,
            false,
            None,
        ),
        (
            "IpAddress",
            "198.51.100.11",
            "Block",
            "Active",
            Some(past),
            false,
            None,
        ),
        (
            "IpAddress",
            "198.51.100.12",
            "Block",
            "Lifted",
            None,
            false,
            None,
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "SecurityBlock" (
                   "_id", "projectId", "indicatorType", "value", "action", "state",
                   "expiresAt", "reason", "challengeFallsBackToBlock",
                   "version", "createdByActorType", "createdAt", "updatedAt"
               ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, 1, 'System', now(), now())"#,
        )
        .bind(Uuid::new_v4())
        .bind(project)
        .bind(ind_type)
        .bind(val)
        .bind(action)
        .bind(state)
        .bind(exp)
        .bind(reason)
        .bind(fallback)
        .execute(&pool)
        .await?;
    }

    sqlx::query(
        r#"INSERT INTO "SecurityProtectedEntity" (
               "_id", "projectId", "entityType", "value",
               "version", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, $2, 'IP Address', '203.0.113.1', 1, 'System', now(), now())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .execute(&pool)
    .await?;

    let fetch_t1 = at(10, 8)?;
    let fetch_t2 = at(10, 9)?;
    store
        .record_blocklist_feed_fetch(&feed_id, fetch_t1)
        .await?;
    store
        .record_blocklist_feed_fetch(&feed_id, fetch_t2)
        .await?;

    let loaded = store.get_blocklist_feed(&feed_id).await?.ok_or("feed")?;
    assert_eq!(loaded.name, "Palo Alto Edge");
    assert_eq!(loaded.secret_hash.as_deref(), Some("hash-current-123"));
    assert_eq!(
        loaded.previous_secret_hash.as_deref(),
        Some("hash-previous-000")
    );
    assert_eq!(
        loaded.source_ip_allowlist,
        vec!["198.51.100.1", "203.0.113.0/24"]
    );
    // What a feed serves, and what the project protects, is read once a fetch is let in, not with
    // the feed.
    assert!(loaded.entries.is_empty() && loaded.protected_addresses.is_empty());
    let held = store
        .hold_blocklist_feed_to_protections(loaded.clone())
        .await?;
    assert!(held.protected_addresses.contains("203.0.113.1"));
    assert!(!held.protection_check_unavailable);
    // In the order of the addresses, each with until when it is blocked and not its reason.
    let served: Vec<(&str, bool, Option<&str>)> = held
        .entries
        .iter()
        .map(|entry| {
            (
                entry.address.as_str(),
                entry.is_ipv6,
                entry.comment.as_deref(),
            )
        })
        .collect();
    let until = format!(
        "OneUptime blocklist until {} UTC",
        future.format("%Y-%m-%d %H:%M")
    );
    let until_lifted = Some("OneUptime blocklist until lifted");
    assert_eq!(
        served,
        [
            ("198.51.100.9", false, until_lifted),
            ("203.0.113.55", false, Some(until.as_str())),
            ("2001:db8::/32", true, until_lifted),
        ]
    );
    assert_eq!(loaded.fetch_count, 2);
    assert_eq!(loaded.last_fetched_at, Some(fetch_t2));

    // Revoking clears secret & sets revokedAt.
    feed.secret_hash = None;
    feed.previous_secret_hash = None;
    feed.previous_secret_expires_at = None;
    store.upsert_blocklist_feed(feed).await?;
    let revoked = store.get_blocklist_feed(&feed_id).await?.ok_or("revoked")?;
    assert_eq!(revoked.secret_hash, None);
    let revoked_at: Option<DateTime<Utc>> = sqlx::query_scalar(
        r#"SELECT "revokedAt" FROM "SecurityBlocklistFeed" WHERE "_id" = $1::uuid"#,
    )
    .bind(&feed_id)
    .fetch_one(&pool)
    .await?;
    assert!(revoked_at.is_some());

    pool.close().await;
    drop(database);
    Ok(())
}

/// Live PostgreSQL round-trip for DataSource and Dashboard (UUID + custom domain,
/// assets, master password, and PublicDashboardPromQLPolicy extraction).
#[tokio::test]
async fn pg_data_sources_and_dashboards_with_promql_and_assets() -> TestResult {
    let Some((database, pool)) = database().await? else {
        return Ok(());
    };
    let project = Uuid::new_v4();
    testing::ensure_project(&pool, project).await?;

    let ds_url = Uuid::new_v4();
    let ds_db = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DataSource" (
               "_id", "projectId", "name", "slug", "dataSourceType", "url",
               "version", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, $2, 'Prod Prom', $3, 'Prometheus', 'https://prom.example.test', 1, 'System', now(), now())"#,
    )
    .bind(ds_url)
    .bind(project)
    .bind(format!("ds-{}", ds_url.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "DataSource" (
               "_id", "projectId", "name", "slug", "dataSourceType",
               "databaseHost", "databasePort",
               "version", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, $2, 'Analytics DB', $3, 'Postgres', 'pg.internal', 5432, 1, 'System', now(), now())"#,
    )
    .bind(ds_db)
    .bind(project)
    .bind(format!("ds-{}", ds_db.simple()))
    .execute(&pool)
    .await?;

    let store = PgPlatformStore::new(pool.clone(), &PlatformConfig::default());
    let read_prom = store
        .get_data_source(&project.to_string(), &ds_url.to_string())
        .await?
        .ok_or("prom ds")?;
    assert_eq!(read_prom.data_source_type, "Prometheus");
    assert_eq!(read_prom.endpoint, "https://prom.example.test");

    let read_db = store
        .get_data_source(&project.to_string(), &ds_db.to_string())
        .await?
        .ok_or("pg ds")?;
    assert_eq!(read_db.data_source_type, "Postgres");
    assert_eq!(read_db.endpoint, "pg.internal:5432");

    // Dashboard with files, custom domain, master password, and PromQL widgets.
    let favicon_id = Uuid::new_v4();
    let logo_id = Uuid::new_v4();
    let dark_logo_id = Uuid::new_v4();
    for (fid, name, bytes) in [
        (favicon_id, "favicon.ico", b"ICO".as_slice()),
        (logo_id, "logo.png", b"LOGO".as_slice()),
        (dark_logo_id, "dark.png", b"DARK".as_slice()),
    ] {
        sqlx::query(
            r#"INSERT INTO "File" (
                   "_id", "projectId", "file", "name", "fileType", "slug",
                   "isPublic", "version", "createdByActorType", "createdAt", "updatedAt"
               ) VALUES ($1, $2, $3, $4, 'image/png', $5, false, 1, 'System', now(), now())"#,
        )
        .bind(fid)
        .bind(project)
        .bind(bytes)
        .bind(name)
        .bind(format!("f-{}", fid.simple()))
        .execute(&pool)
        .await?;
    }

    let dash_id = Uuid::new_v4();
    let view_config = json!({
        "_type": "DashboardViewConfig",
        "value": {
            "components": [
                {
                    "componentId": "widget-req-rate",
                    "componentType": "DataSourceChart",
                    "arguments": {
                        "queries": [{
                            "dataSourceId": "oneuptime-metrics",
                            "query": "rate(http_requests_total[5m])"
                        }]
                    }
                },
                {
                    "componentId": "widget-external-sql",
                    "componentType": "DataSourceTable",
                    "arguments": {
                        "query": {
                            "dataSourceId": ds_db.to_string(),
                            "query": "SELECT * FROM secrets"
                        }
                    }
                },
                {
                    "componentId": "widget-err-val",
                    "componentType": "DataSourceValue",
                    "arguments": {
                        "query": {
                            "dataSourceId": "oneuptime-metrics",
                            "query": "sum(http_errors_total)"
                        }
                    }
                }
            ]
        }
    });
    let expected_secret = common::hashed("secret-pass");
    sqlx::query(
        r#"INSERT INTO "Dashboard" (
               "_id", "projectId", "name", "slug", "description", "dashboardViewConfig",
               "isPublicDashboard", "isArchived", "enableMasterPassword",
               "masterPassword", "masterPasswordSalt",
               "faviconFileId", "logoFileId", "darkThemeLogoFileId",
               "version", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES (
               $1, $2, 'Edge Metrics', $3, 'Live traffic', $4,
               true, false, true, $5, $6,
               $7, $8, $9, 1, 'System', now(), now()
           )"#,
    )
    .bind(dash_id)
    .bind(project)
    .bind(format!("dash-{}", dash_id.simple()))
    .bind(&view_config)
    .bind(&expected_secret.hash)
    .bind(&expected_secret.salt)
    .bind(favicon_id)
    .bind(logo_id)
    .bind(dark_logo_id)
    .execute(&pool)
    .await?;

    let domain_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Domain" (
               "_id", "projectId", "domain", "slug", "isVerified",
               "domainVerificationText", "version", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, $2, 'metrics.example.test', $3, true, 'verify', 1, 'System', now(), now())"#,
    )
    .bind(domain_id)
    .bind(project)
    .bind(format!("dom-{}", domain_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "DashboardDomain" (
               "_id", "projectId", "domainId", "dashboardId", "subdomain", "fullDomain",
               "cnameVerificationToken", "isCnameVerified",
               "version", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, $2, $3, $4, 'metrics', 'metrics.example.test', 'tok', true, 1, 'System', now(), now())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(domain_id)
    .bind(dash_id)
    .execute(&pool)
    .await?;

    let by_id = store
        .find_dashboard(&dash_id.to_string())
        .await?
        .ok_or("dash by id")?;
    let by_domain = store
        .find_dashboard("METRICS.example.test:443")
        .await?
        .ok_or("dash by domain")?;
    assert_eq!(by_id, by_domain);
    assert_eq!(by_id.custom_domain.as_deref(), Some("metrics.example.test"));
    assert_eq!(by_id.master_password.as_ref(), Some(&expected_secret));
    assert!(by_id.assets.is_empty());
    for (name, bytes) in [
        ("favicon", "ICO"),
        ("logo", "LOGO"),
        ("dark-theme-logo", "DARK"),
    ] {
        let image = store.image_of(ImageOwner::Dashboard, &by_id.id, name);
        assert_eq!(image.await?.ok_or(name)?.bytes, bytes.as_bytes(), "{name}");
    }
    // A file of another project is not shown, whatever the dashboard's row says.
    let elsewhere = Uuid::new_v4();
    testing::ensure_project(&pool, elsewhere).await?;
    sqlx::query(r#"UPDATE "File" SET "projectId" = $1 WHERE "_id" = $2"#)
        .bind(elsewhere)
        .bind(logo_id)
        .execute(&pool)
        .await?;
    let logo = store.image_of(ImageOwner::Dashboard, &by_id.id, "logo");
    assert_eq!(logo.await?, None);
    // External SQL widget MUST be excluded; only oneuptime-metrics PromQL widgets kept!
    assert_eq!(by_id.stored_promql_queries.len(), 2);
    assert_eq!(
        by_id
            .stored_promql_queries
            .get("widget-req-rate")
            .map(String::as_str),
        Some("rate(http_requests_total[5m])")
    );
    assert_eq!(
        by_id
            .stored_promql_queries
            .get("widget-err-val")
            .map(String::as_str),
        Some("sum(http_errors_total)")
    );
    assert!(!by_id
        .stored_promql_queries
        .contains_key("widget-external-sql"));

    pool.close().await;
    drop(database);
    Ok(())
}

/// Live PostgreSQL round-trip for ALL 4 CalendarFeedKinds (including verbatim
/// encrypted_token storage without double-encryption, token rotation grace,
/// TeamMember ownership check), and the projects of a member who left.
#[tokio::test]
async fn pg_calendar_feeds_all_four_kinds_rotation_and_leaving() -> TestResult {
    let Some((database, pool)) = database().await? else {
        return Ok(());
    };
    let config = PlatformConfig {
        encryption_secret: node_secret(),
        ..PlatformConfig::default()
    };
    let project = Uuid::new_v4();
    testing::ensure_project(&pool, project).await?;

    let user_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "User" (
               "_id", "name", "email", "slug", "version",
               "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, 'Alice OnCall', $2, $3, 1, 'System', now(), now())"#,
    )
    .bind(user_id)
    .bind(format!("alice-{}@example.test", user_id.simple()))
    .bind(format!("u-{}", user_id.simple()))
    .execute(&pool)
    .await?;

    let team_member_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "TeamMember" (
               "_id", "projectId", "userId", "hasAcceptedInvitation",
               "version", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, $2, $3, true, 1, 'System', now(), now())"#,
    )
    .bind(team_member_id)
    .bind(project)
    .bind(user_id)
    .execute(&pool)
    .await?;

    let schedule_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicySchedule" (
               "_id", "projectId", "name", "slug",
               "version", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, $2, 'Primary SRE', $3, 1, 'System', now(), now())"#,
    )
    .bind(schedule_id)
    .bind(project)
    .bind(format!("sched-{}", schedule_id.simple()))
    .execute(&pool)
    .await?;

    let store = PgPlatformStore::new(pool.clone(), &config);
    let now = at(12, 10)?;

    for (kind, u_opt, s_opt, hash_prefix) in [
        (
            CalendarFeedKind::OnCallUser,
            Some(user_id.to_string()),
            None,
            "u",
        ),
        (
            CalendarFeedKind::OnCallSchedule,
            None,
            Some(schedule_id.to_string()),
            "s",
        ),
        (CalendarFeedKind::OnCallProject, None, None, "p"),
        (
            CalendarFeedKind::ScheduledMaintenanceProject,
            None,
            None,
            "m",
        ),
    ] {
        let already_encrypted = ou_crypto::encrypt(&format!("plain-{hash_prefix}"), &node_secret());
        let mut feed = CalendarFeedRecord {
            id: id(),
            kind,
            project_id: project.to_string(),
            user_id: u_opt.clone(),
            schedule_id: s_opt.clone(),
            calendar_name: "Name".to_string(),
            is_enabled: true,
            plan_enabled: true,
            owner_is_project_member: true,
            include_covering_shifts: true,
            include_coverage_gaps: false,
            minimum_gap_minutes: 60,
            rotate_when_member_leaves: false,
            encrypted_token: already_encrypted.clone(),
            token_hash: format!("hash-{hash_prefix}-v1"),
            token_hint: "v1hi".to_string(),
            rotated_at: now,
            previous_token_hash: None,
            previous_token_expires_at: None,
            past_days: 5,
            future_days: 60,
            refresh_interval: "PT1H".to_string(),
            last_modified: now,
            fetch_count: 1,
            last_fetched_at: Some(now),
            last_fetched_client: Some("Google-Calendar".to_string()),
            last_render_truncated: false,
        };
        store.upsert_calendar_feed(feed.clone()).await?;

        let by_scope = store
            .find_calendar_feed_by_scope(
                kind,
                &project.to_string(),
                u_opt.as_deref(),
                s_opt.as_deref(),
            )
            .await?
            .ok_or("feed by scope")?;
        // Verbatim check: NOT double-encrypted!
        assert_eq!(by_scope.encrypted_token, already_encrypted, "{kind:?}");
        assert_eq!(
            ou_crypto::decrypt_strict(&by_scope.encrypted_token, &node_secret())
                .ok_or("not encrypted with this secret")?,
            format!("plain-{hash_prefix}")
        );
        assert!(by_scope.owner_is_project_member);
        assert_eq!(by_scope.fetch_count, 1);

        // Rotate token and verify both current (matched_previous = false) and previous (true).
        feed.previous_token_hash = Some(feed.token_hash.clone());
        feed.previous_token_expires_at = Some(now + chrono::Duration::days(30));
        feed.token_hash = format!("hash-{hash_prefix}-v2");
        feed.fetch_count = 2;
        store.upsert_calendar_feed(feed).await?;

        let (cur, is_prev_cur) = store
            .find_calendar_feed_by_token_hash(kind, &format!("hash-{hash_prefix}-v2"))
            .await?
            .ok_or("cur token")?;
        assert!(!is_prev_cur);
        assert_eq!(cur.fetch_count, 2);

        let (prev, is_prev_old) = store
            .find_calendar_feed_by_token_hash(kind, &format!("hash-{hash_prefix}-v1"))
            .await?
            .ok_or("prev token")?;
        assert!(is_prev_old);
        assert_eq!(prev.id, cur.id);

        // A calendar app's fetch that began before a change is recorded after it: it says that the
        // link was fetched, and leaves the link as it is by then - new, turned off or deleted.
        let mut began_before = by_scope;
        let stored = |fetches: i32| {
            let pool = pool.clone();
            let table = match kind {
                CalendarFeedKind::OnCallUser => "UserOnCallCalendarFeed",
                CalendarFeedKind::OnCallSchedule => "OnCallDutyPolicyScheduleCalendarFeed",
                CalendarFeedKind::OnCallProject => "ProjectOnCallCalendarFeed",
                CalendarFeedKind::ScheduledMaintenanceProject => "ScheduledMaintenanceCalendarFeed",
            };
            let feed = began_before.id.clone();
            async move {
                let row: (String, Option<String>, bool, bool, i32) =
                    sqlx::query_as(sqlx::AssertSqlSafe(format!(
                        r#"SELECT "tokenHash", "previousTokenHash", "isEnabled",
                                  "deletedAt" IS NOT NULL, "fetchCount"
                           FROM "{table}" WHERE "_id"::text = $1"#
                    )))
                    .bind(&feed)
                    .fetch_one(&pool)
                    .await?;
                assert_eq!(row.4, fetches, "{table}");
                Ok::<_, sqlx::Error>((table, (row.0, row.1, row.2, row.3)))
            }
        };
        let renewed = |is_enabled: bool, is_deleted: bool| {
            (
                format!("hash-{hash_prefix}-v2"),
                Some(format!("hash-{hash_prefix}-v1")),
                is_enabled,
                is_deleted,
            )
        };
        began_before.fetch_count = 7;
        store.record_calendar_feed_fetch(&began_before).await?;
        let (table, now_stored) = stored(7).await?;
        assert_eq!(now_stored, renewed(true, false), "{kind:?}");
        for (change, fetches, now_is) in [
            (r#""isEnabled" = false"#, 8, renewed(false, false)),
            (r#""deletedAt" = now()"#, 8, renewed(false, true)),
        ] {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                r#"UPDATE "{table}" SET {change} WHERE "_id"::text = $1"#
            )))
            .bind(&began_before.id)
            .execute(&pool)
            .await?;
            began_before.fetch_count += 1;
            store.record_calendar_feed_fetch(&began_before).await?;
            assert_eq!(stored(fetches).await?.1, now_is, "{kind:?}");
        }
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"UPDATE "{table}" SET "deletedAt" = NULL WHERE "_id"::text = $1"#
        )))
        .bind(&began_before.id)
        .execute(&pool)
        .await?;
    }

    // Soft-deleting TeamMember flips owner_is_project_member to false on OnCallUser feed.
    sqlx::query(r#"UPDATE "TeamMember" SET "deletedAt" = now() WHERE "_id" = $1"#)
        .bind(team_member_id)
        .execute(&pool)
        .await?;
    let user_feed = store
        .find_calendar_feed_by_scope(
            CalendarFeedKind::OnCallUser,
            &project.to_string(),
            Some(&user_id.to_string()),
            None,
        )
        .await?
        .ok_or("user feed after leave")?;
    assert!(!user_feed.owner_is_project_member);

    // A project they left is never among theirs (`getMemberProjectIds`).
    assert!(store
        .list_member_project_ids(&user_id.to_string())
        .await?
        .is_empty());

    pool.close().await;
    drop(database);
    Ok(())
}

/// A schedule has one published link, whoever asks for it: another project can neither replace it
/// nor turn it back on, and a link another project once wrote for a schedule is the schedule's own
/// project's again with its next publish, and names nothing of the schedule until then.
#[tokio::test]
async fn a_schedules_calendar_feed_is_written_only_for_its_own_project() -> TestResult {
    let Some((database, pool)) = database().await? else {
        return Ok(());
    };
    let (owner, stranger) = (Uuid::new_v4(), Uuid::new_v4());
    for project in [owner, stranger] {
        testing::ensure_project(&pool, project).await?;
    }
    let schedule = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicySchedule" (
               "_id", "projectId", "name", "slug",
               "version", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, $2, 'Primary SRE', $3, 1, 'System', now(), now())"#,
    )
    .bind(schedule)
    .bind(owner)
    .bind(format!("sched-{}", schedule.simple()))
    .execute(&pool)
    .await?;
    let config = PlatformConfig {
        encryption_secret: node_secret(),
        ..PlatformConfig::default()
    };
    let store = PgPlatformStore::new(pool.clone(), &config);
    let now = at(12, 10)?;
    let feed = |project: Uuid, token: &str, is_enabled: bool| CalendarFeedRecord {
        id: id(),
        kind: CalendarFeedKind::OnCallSchedule,
        project_id: project.to_string(),
        user_id: None,
        schedule_id: Some(schedule.to_string()),
        calendar_name: "Name".to_string(),
        is_enabled,
        plan_enabled: true,
        owner_is_project_member: true,
        include_covering_shifts: true,
        include_coverage_gaps: false,
        minimum_gap_minutes: 60,
        rotate_when_member_leaves: false,
        encrypted_token: ou_crypto::encrypt(token, &node_secret()),
        token_hash: format!("hash-{token}"),
        token_hint: "hint".to_string(),
        rotated_at: now,
        previous_token_hash: None,
        previous_token_expires_at: None,
        past_days: 5,
        future_days: 60,
        refresh_interval: "PT1H".to_string(),
        last_modified: now,
        fetch_count: 0,
        last_fetched_at: None,
        last_fetched_client: None,
        last_render_truncated: false,
    };
    let stored = async || {
        sqlx::query_as::<_, (Uuid, String, bool)>(
            r#"SELECT "projectId", "tokenHash", "isEnabled" FROM "OnCallDutyPolicyScheduleCalendarFeed"
               WHERE "onCallDutyPolicyScheduleId" = $1"#,
        )
        .bind(schedule)
        .fetch_optional(&pool)
        .await
    };

    // No link yet, one that is on, and one that its project turned off.
    for published in [None, Some(true), Some(false)] {
        if let Some(is_enabled) = published {
            store
                .upsert_calendar_feed(feed(owner, "published", is_enabled))
                .await?;
        }
        let refused = store
            .upsert_calendar_feed(feed(stranger, "planted", true))
            .await;
        assert!(
            matches!(&refused, Err(PlatformError::NotFound(said)) if said == "On-call schedule not found."),
            "{published:?}: {refused:?}"
        );
        assert_eq!(
            stored().await?,
            published.map(|is_enabled| (owner, "hash-published".to_string(), is_enabled)),
        );
    }

    sqlx::query(
        r#"UPDATE "OnCallDutyPolicyScheduleCalendarFeed" SET "projectId" = $1, "tokenHash" = 'hash-planted'"#,
    )
    .bind(stranger)
    .execute(&pool)
    .await?;
    let (planted, _) = store
        .find_calendar_feed_by_token_hash(CalendarFeedKind::OnCallSchedule, "hash-planted")
        .await?
        .ok_or("the planted link")?;
    assert_eq!(planted.calendar_name, "On-Call Schedule");
    store
        .upsert_calendar_feed(feed(owner, "published", true))
        .await?;
    assert_eq!(
        stored().await?,
        Some((owner, "hash-published".to_string(), true))
    );

    pool.close().await;
    drop(database);
    Ok(())
}

/// Live PostgreSQL round-trip for ShortLinks (lookup + soft delete).
#[tokio::test]
async fn pg_short_links() -> TestResult {
    let Some((database, pool)) = database().await? else {
        return Ok(());
    };
    let config = PlatformConfig {
        encryption_secret: node_secret(),
        ..PlatformConfig::default()
    };
    let project = Uuid::new_v4();
    testing::ensure_project(&pool, project).await?;
    let store = PgPlatformStore::new(pool.clone(), &config);

    // ShortLink lookup + soft-delete.
    let sl_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ShortLink" (
               "_id", "shortId", "link", "version",
               "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, 'ab12cd34', 'https://oneuptime.com/dashboard', 1, 'System', now(), now())"#,
    )
    .bind(sl_id)
    .execute(&pool)
    .await?;

    let found_sl = store
        .find_short_link("ab12cd34")
        .await?
        .ok_or("short link")?;
    assert_eq!(found_sl.id, sl_id.to_string());
    assert_eq!(found_sl.link, "https://oneuptime.com/dashboard");

    store.delete_short_link("ab12cd34").await?;
    assert_eq!(store.find_short_link("ab12cd34").await?, None);
    let sl_deleted: Option<DateTime<Utc>> =
        sqlx::query_scalar(r#"SELECT "deletedAt" FROM "ShortLink" WHERE "_id" = $1"#)
            .bind(sl_id)
            .fetch_one(&pool)
            .await?;
    assert!(sl_deleted.is_some());

    pool.close().await;
    drop(database);
    Ok(())
}

/// A custom domain opens its status page, dashboard or form only while the project's domain it
/// is under is verified (`StatusPageService.resolveCustomDomainOrNull`, and the dashboard's and
/// form's reads by host): under a domain renamed, or never proved, it opens nothing, and the
/// page under the verified domain is the one that opens, however new the other row is.
#[tokio::test]
async fn a_custom_domain_opens_only_under_a_verified_domain() -> TestResult {
    let Some((_db, pool)) = database().await? else {
        return Ok(());
    };
    let project = Uuid::new_v4();
    testing::ensure_project(&pool, project).await?;
    let store = PgPlatformStore::new(pool.clone(), &PlatformConfig::default());

    let domain = |name: &'static str, verified: bool| {
        let pool = pool.clone();
        async move {
            let id = Uuid::new_v4();
            sqlx::query(
                r#"INSERT INTO "Domain" ("_id", "projectId", "domain", "slug", "isVerified",
                       "domainVerificationText", "version", "createdByActorType", "createdAt",
                       "updatedAt")
                   VALUES ($1, $2, $3, $4, $5, $6, 1, 'System', now(), now())"#,
            )
            .bind(id)
            .bind(project)
            .bind(name)
            .bind(format!("domain-{}", id.simple()))
            .bind(verified)
            .bind(format!("oneuptime-verification-{}", id.simple()))
            .execute(&pool)
            .await?;
            Ok::<_, Box<dyn std::error::Error + Send + Sync>>(id)
        }
    };
    let proved = domain("acme.test", true).await?;
    let unproved = domain("globex.test", false).await?;

    // Two pages on one host: the older under the verified domain, the newer under the other.
    let page = |name: &'static str, domain: Uuid, host: &'static str, age: &'static str| {
        let pool = pool.clone();
        async move {
            let id = Uuid::new_v4();
            sqlx::query(
                r#"INSERT INTO "StatusPage" ("_id", "projectId", "name", "slug", "version",
                       "createdAt", "updatedAt")
                   VALUES ($1, $2, $3, $4, 1, now(), now())"#,
            )
            .bind(id)
            .bind(project)
            .bind(name)
            .bind(format!("page-{}", id.simple()))
            .execute(&pool)
            .await?;
            sqlx::query(
                r#"INSERT INTO "StatusPageDomain" ("_id", "projectId", "domainId", "statusPageId",
                       "subdomain", "fullDomain", "cnameVerificationToken", "isCnameVerified",
                       "version", "createdByActorType", "createdAt", "updatedAt")
                   VALUES ($1, $2, $3, $4, 'status', $5, $7, true, 1, 'System',
                       now() - $6::interval, now())"#,
            )
            .bind(Uuid::new_v4())
            .bind(project)
            .bind(domain)
            .bind(id)
            .bind(host)
            .bind(age)
            .bind(format!("cname-{}", Uuid::new_v4().simple()))
            .execute(&pool)
            .await?;
            Ok::<_, Box<dyn std::error::Error + Send + Sync>>(id.to_string())
        }
    };
    let ours = page("Ours", proved, "status.acme.test", "1 hour").await?;
    page("Theirs", unproved, "status.acme.test", "0 seconds").await?;
    page("Unproved", unproved, "status.globex.test", "0 seconds").await?;
    let found = store.find_status_page("status.acme.test").await?;
    assert_eq!(found.map(|page| page.id), Some(ours));
    assert_eq!(store.find_status_page("status.globex.test").await?, None);

    for (domain, host, opens) in [
        (proved, "dashboards.acme.test", true),
        (unproved, "dashboards.globex.test", false),
    ] {
        let dashboard = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Dashboard" ("_id", "projectId", "name", "slug", "dashboardViewConfig",
                   "version", "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, $2, 'Edge', $3, $4, 1, 'System', now(), now())"#,
        )
        .bind(dashboard)
        .bind(project)
        .bind(format!("dashboard-{}", dashboard.simple()))
        .bind(json!({ "_type": "DashboardViewConfig", "components": [], "heightInDashboardUnits": 60 }))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "DashboardDomain" ("_id", "projectId", "domainId", "dashboardId",
                   "subdomain", "fullDomain", "cnameVerificationToken", "isCnameVerified",
                   "version", "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, $4, 'dashboards', $5, $6, true, 1, 'System', now(),
                   now())"#,
        )
        .bind(Uuid::new_v4())
        .bind(project)
        .bind(domain)
        .bind(dashboard)
        .bind(host)
        .bind(format!("cname-{}", Uuid::new_v4().simple()))
        .execute(&pool)
        .await?;
        let found = store.find_dashboard(host).await?.map(|found| found.id);
        assert_eq!(found, opens.then(|| dashboard.to_string()), "{host}");

        let form = Uuid::new_v4();
        let form_host = host.replace("dashboards", "forms");
        sqlx::query(
            r#"INSERT INTO "Form" ("_id", "projectId", "name", "shareKey", "version",
                   "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, $2, 'Intake', $3, 1, 'System', now(), now())"#,
        )
        .bind(form)
        .bind(project)
        .bind(Uuid::new_v4())
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "FormDomain" ("_id", "projectId", "domainId", "formId", "subdomain",
                   "fullDomain", "cnameVerificationToken", "isCnameVerified", "version",
                   "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, $4, 'forms', $5, $6, true, 1, 'System', now(), now())"#,
        )
        .bind(Uuid::new_v4())
        .bind(project)
        .bind(domain)
        .bind(form)
        .bind(&form_host)
        .bind(format!("cname-{}", Uuid::new_v4().simple()))
        .execute(&pool)
        .await?;
        let found = store
            .find_form_by_custom_domain(&form_host)
            .await?
            .map(|found| found.id);
        assert_eq!(found, opens.then(|| form.to_string()), "{form_host}");
    }
    Ok(())
}
