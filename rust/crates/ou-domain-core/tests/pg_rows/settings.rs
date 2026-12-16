//! Stored files, custom fields, custom domains, a project's domains, ACME
//! challenges and GitHub's calls: rows `FileService`, the custom field
//! definition and record services, the custom domain and `DomainService`s,
//! the certificate orderer and `GitHubAPI` write, read by `PgCoreStore`, and
//! what it writes, as they write it.

use super::{node_project, node_user, pool, TestResult, PROJECT, USER};
use chrono::{DateTime, Utc};
use ou_domain_core::pg_store::{
    PgCoreStore, NOT_A_UUID_MESSAGE, REFERS_TO_NOTHING_MESSAGE, STORE_UNAVAILABLE_MESSAGE,
};
use ou_domain_core::{
    CustomDomainKind, CustomDomainRecord, CustomFieldCopier, CustomFieldOptionCount, DomainError,
    DomainRecord, GitHubConnectStateRecord, SettingsStore,
};
use ou_testkit::or_skip;
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

const OTHER_PROJECT: &str = "22222222-2222-4222-8222-222222222222";
const IMAGE: &str = "f1000000-0000-4000-8000-0000000000a1";
const DELETED_FILE: &str = "f1000000-0000-4000-8000-0000000000a2";
const CONTRACT: &str = "f1000000-0000-4000-8000-0000000000a3";
const EVIDENCE: &str = "f1000000-0000-4000-8000-0000000000a4";
const INCIDENT: &str = "1c000000-0000-4000-8000-000000000001";
const DELETED_INCIDENT: &str = "1c000000-0000-4000-8000-000000000002";
const TEAM_RECORD: &str = "1c000000-0000-4000-8000-000000000003";
const TIER: &str = "cf000000-0000-4000-8000-000000000001";
const NOTES: &str = "cf000000-0000-4000-8000-000000000002";
const SIZE: &str = "cf000000-0000-4000-8000-000000000003";
const GONE: &str = "cf000000-0000-4000-8000-000000000004";
const NAMELESS: &str = "cf000000-0000-4000-8000-000000000005";
const STATUS_PAGE: &str = "5a000000-0000-4000-8000-000000000001";
const APEX: &str = "d0000000-0000-4000-8000-000000000001";
const STATUS_DOMAIN: &str = "d0000000-0000-4000-8000-000000000011";
const NEWER_STATUS_DOMAIN: &str = "d0000000-0000-4000-8000-000000000012";
const DELETED_STATUS_DOMAIN: &str = "d0000000-0000-4000-8000-000000000013";
const MISSING: &str = "99999999-9999-4999-8999-999999999999";

fn id(raw: &str) -> Result<Uuid, uuid::Error> {
    Uuid::parse_str(raw)
}

fn time(raw: &str) -> Result<DateTime<Utc>, chrono::ParseError> {
    Ok(DateTime::parse_from_rfc3339(raw)?.with_timezone(&Utc))
}

/// Every table these scenarios write, rows that refer to others first.
const WRITTEN_TABLES: [&str; 17] = [
    "StatusPageDomain",
    "Domain",
    "StatusPage",
    "Incident",
    "IncidentState",
    "IncidentSeverity",
    "IncidentCustomField",
    "MonitorCustomField",
    "AlertCustomField",
    "TeamCustomField",
    "Team",
    "AcmeChallenge",
    "CodeRepository",
    "File",
    "Project",
    "User",
    "UserSession",
];

/// Empties what a scenario wrote, its foreign keys unchecked.
async fn clear(pool: &PgPool) -> TestResult {
    let mut tx = pool.begin().await?;
    sqlx::query("SET LOCAL session_replication_role = replica")
        .execute(&mut *tx)
        .await?;
    for table in WRITTEN_TABLES {
        sqlx::query(sqlx::AssertSqlSafe(format!(r#"DELETE FROM "{table}""#)))
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(())
}

/// The person and the projects every scenario's rows belong to.
async fn projects(pool: &PgPool) -> TestResult {
    node_user(pool, USER, "owner@acme.test").await?;
    node_project(pool).await?;
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "version")
           VALUES ($1, 'Other Co', 'other-co-1234567890', 1)"#,
    )
    .bind(id(OTHER_PROJECT)?)
    .execute(pool)
    .await?;
    Ok(())
}

fn store(pool: &PgPool) -> PgCoreStore {
    PgCoreStore::new(pool.clone())
}

/// Every scenario below, in one database: each starts from what the one
/// before wrote cleared away.
#[tokio::test]
async fn settings_rows_are_the_rows_both_releases_read_and_write() -> TestResult {
    let (_db, pool) = or_skip!(pool().await?);
    projects(&pool).await?;
    files_node_stored_are_read_by_id_and_by_token(&pool).await?;
    clear(&pool).await?;
    projects(&pool).await?;
    a_records_file_fields_say_which_files_it_holds(&pool).await?;
    clear(&pool).await?;
    projects(&pool).await?;
    a_dropdowns_options_are_counted_and_its_copiers_named(&pool).await?;
    clear(&pool).await?;
    projects(&pool).await?;
    custom_domains_are_nodes_rows(&pool).await?;
    clear(&pool).await?;
    projects(&pool).await?;
    a_projects_domains_and_acme_challenges_are_nodes_rows(&pool).await?;
    clear(&pool).await?;
    projects(&pool).await?;
    an_uninstalled_github_app_is_cleared_where_node_clears_it(&pool).await?;
    a_started_github_connection_is_spent_once(&pool).await?;
    a_database_that_cannot_be_reached_is_said_so(&pool).await
}

/// A file as `FileService` keeps an upload.
async fn node_file(
    pool: &PgPool,
    file: &str,
    token: Option<&str>,
    is_public: bool,
    deleted: bool,
) -> TestResult {
    sqlx::query(
        r#"INSERT INTO "File" ("_id", "projectId", "createdByUserId", "imageAccessToken",
           "isPublic", "name", "fileType", "file", "slug", "version", "deletedAt")
           VALUES ($1, $2, $3, $4, $5, 'chart.png', 'image/png', '\x89504e47'::bytea, $6, 1,
           CASE WHEN $7 THEN now() END)"#,
    )
    .bind(id(file)?)
    .bind(id(PROJECT)?)
    .bind(id(USER)?)
    .bind(token)
    .bind(is_public)
    .bind(format!("chart-{file}"))
    .bind(deleted)
    .execute(pool)
    .await?;
    Ok(())
}

/// A file is read by its ID or the token of its address, bytes and all, as
/// `FileViewerAccess` reads it; a deleted one is not there.
async fn files_node_stored_are_read_by_id_and_by_token(pool: &PgPool) -> TestResult {
    node_file(pool, IMAGE, Some("inline-token"), false, false).await?;
    node_file(pool, DELETED_FILE, Some("deleted-token"), true, true).await?;
    let store = store(pool);
    for file in [
        store.get_file_by_id(&IMAGE.to_uppercase()).await?,
        store.get_file_by_access_token("inline-token").await?,
    ] {
        let file = file.ok_or("the file is not read")?;
        assert_eq!(
            (
                file.id.as_str(),
                file.project_id.as_deref(),
                file.uploader_user_id.as_deref(),
                file.image_access_token.as_deref(),
                file.is_public,
                file.is_icon,
                file.name.as_str(),
                file.mime_type.as_str(),
                file.bytes.as_slice(),
                file.readable_record_project_ids.is_empty(),
            ),
            (
                IMAGE,
                Some(PROJECT),
                Some(USER),
                Some("inline-token"),
                false,
                false,
                "chart.png",
                "image/png",
                [0x89, b'P', b'N', b'G'].as_slice(),
                true,
            )
        );
    }
    for file in [DELETED_FILE, MISSING, "not-a-uuid"] {
        assert!(store.get_file_by_id(file).await?.is_none());
    }
    for token in ["deleted-token", "nobody's-token"] {
        assert!(store.get_file_by_access_token(token).await?.is_none());
    }
    Ok(())
}

/// A custom field of the project, as its definition API makes one.
async fn node_field(
    pool: &PgPool,
    table: &str,
    (field, project): (Option<&str>, &str),
    (name, field_type): (&str, &str),
    copies: Option<&str>,
    (created, deleted): (&str, bool),
) -> TestResult {
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "{table}" ("_id", "projectId", "name", "customFieldType",
           "mapFromResourceType", "mapFromCustomFieldName", "version", "createdAt", "deletedAt")
           VALUES (COALESCE($1, gen_random_uuid()), $2, $3, $4,
           CASE WHEN $5::text IS NOT NULL THEN 'Monitor' END, $5, 1, $6,
           CASE WHEN $7 THEN now() END)"#
    )))
    .bind(field.map(id).transpose()?)
    .bind(id(project)?)
    .bind(name)
    .bind(field_type)
    .bind(copies)
    .bind(time(created)?)
    .bind(deleted)
    .execute(pool)
    .await?;
    Ok(())
}

const AT: &str = "2026-01-01T00:00:00Z";

/// An incident of `PROJECT`, in a state and of a severity of its own.
async fn node_incident(pool: &PgPool, incident: &str, fields: Value, deleted: bool) -> TestResult {
    let mut made = Vec::new();
    for table in ["IncidentState", "IncidentSeverity"] {
        let row: Uuid = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "{table}" ("projectId", "name", "slug", "color", "order", "version")
               VALUES ($1, 'Identified', $2, '#e74c3c', 1, 1) RETURNING "_id""#
        )))
        .bind(id(PROJECT)?)
        .bind(format!("{table}-{incident}"))
        .fetch_one(pool)
        .await?;
        made.push(row);
    }
    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", "projectId", "title", "slug", "currentIncidentStateId",
           "incidentSeverityId", "customFields", "version", "deletedAt")
           VALUES ($1, $2, 'Database down', $3, $4, $5, $6, 1, CASE WHEN $7 THEN now() END)"#,
    )
    .bind(id(incident)?)
    .bind(id(PROJECT)?)
    .bind(format!("database-down-{incident}"))
    .bind(made.first().copied())
    .bind(made.get(1).copied())
    .bind(fields)
    .bind(deleted)
    .execute(pool)
    .await?;
    Ok(())
}

/// A record holds the files its project's File and Multiple files fields
/// name in its `customFields`, as `CustomFieldFileAPI` reads them: an entry
/// with the file's ID and a name, each file once. Who may read it Node
/// decides as each person asks, so it is nobody but a master admin's.
async fn a_records_file_fields_say_which_files_it_holds(pool: &PgPool) -> TestResult {
    let field = "IncidentCustomField";
    node_field(
        pool,
        field,
        (None, PROJECT),
        ("Contract", "File"),
        None,
        (AT, false),
    )
    .await?;
    node_field(
        pool,
        field,
        (None, PROJECT),
        ("Evidence", "MultipleFiles"),
        None,
        (AT, false),
    )
    .await?;
    node_field(
        pool,
        field,
        (None, PROJECT),
        ("Notes", "Text"),
        None,
        (AT, false),
    )
    .await?;
    node_field(
        pool,
        field,
        (None, PROJECT),
        ("Old", "File"),
        None,
        (AT, true),
    )
    .await?;
    node_field(
        pool,
        field,
        (None, OTHER_PROJECT),
        ("Theirs", "File"),
        None,
        (AT, false),
    )
    .await?;
    let other = "f1000000-0000-4000-8000-0000000000b9";
    let fields = json!({
        "Contract": { "fileId": CONTRACT.to_uppercase(), "name": "contract.pdf", "size": 10 },
        "Evidence": [
            { "fileId": EVIDENCE, "name": "one.png" },
            { "fileId": CONTRACT, "name": "again.pdf" },
            { "fileId": other },
        ],
        "Notes": { "fileId": other, "name": "notes.txt" },
        "Old": { "fileId": other, "name": "old.txt" },
        "Theirs": { "fileId": other, "name": "theirs.txt" },
    });
    node_incident(pool, INCIDENT, fields.clone(), false).await?;
    node_incident(pool, DELETED_INCIDENT, fields, true).await?;
    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "projectId", "name", "slug", "customFields", "version")
           VALUES ($1, $2, 'Ops', 'ops-1234567890', NULL, 1)"#,
    )
    .bind(id(TEAM_RECORD)?)
    .bind(id(PROJECT)?)
    .execute(pool)
    .await?;
    let store = store(pool);

    let incident = store
        .get_custom_field_record(&PROJECT.to_uppercase(), "Incident", INCIDENT)
        .await?
        .ok_or("the incident is not read")?;
    assert_eq!(
        (
            incident.project_id.as_str(),
            incident.record_kind.as_str(),
            incident.record_id.as_str(),
            incident.allowed_reader_user_ids,
            incident.custom_fields_readable,
            incident.held_file_ids,
        ),
        (
            PROJECT,
            "incident",
            INCIDENT,
            Some(Vec::new()),
            true,
            vec![CONTRACT.to_string(), EVIDENCE.to_string()],
        )
    );
    let team = store
        .get_custom_field_record(PROJECT, "team", TEAM_RECORD)
        .await?
        .ok_or("the team is not read")?;
    assert!(team.held_file_ids.is_empty());
    for (project, kind, record) in [
        (OTHER_PROJECT, "incident", INCIDENT),
        (PROJECT, "incident", DELETED_INCIDENT),
        (PROJECT, "alert", INCIDENT),
        (PROJECT, "not-a-kind", INCIDENT),
        ("not-a-uuid", "incident", INCIDENT),
        (PROJECT, "incident", "not-a-uuid"),
    ] {
        assert!(store
            .get_custom_field_record(project, kind, record)
            .await?
            .is_none());
    }
    Ok(())
}

/// A dropdown's options are counted on its project's records as Node's
/// option editor counts them, the most held first, a list counted entry by
/// entry; a monitor's field names the fields copying it, each resource's in
/// the order Node reads them: an incident's fields in their list's order,
/// the oldest first where two share a place, an alert's newest first. A
/// field of another kind counts nothing.
async fn a_dropdowns_options_are_counted_and_its_copiers_named(pool: &PgPool) -> TestResult {
    node_field(
        pool,
        "TeamCustomField",
        (Some(SIZE), PROJECT),
        ("Size", "Dropdown"),
        None,
        (AT, false),
    )
    .await?;
    for (n, (project, fields, deleted)) in [
        (PROJECT, json!({ "Size": "Large" }), false),
        (
            PROJECT,
            json!({ "Size": ["Large", "Small", "Large", { "no": 1 }] }),
            false,
        ),
        (PROJECT, json!({ "Size": 3 }), false),
        (PROJECT, json!({ "Size": "" }), false),
        (PROJECT, json!({ "Size": null }), false),
        (PROJECT, json!(["not", "a", "bag"]), false),
        (PROJECT, json!({ "Size": "Large" }), true),
        (OTHER_PROJECT, json!({ "Size": "Large" }), false),
    ]
    .into_iter()
    .enumerate()
    {
        sqlx::query(
            r#"INSERT INTO "Team" ("projectId", "name", "slug", "customFields", "version",
               "deletedAt") VALUES ($1, 'Team', $2, $3, 1, CASE WHEN $4 THEN now() END)"#,
        )
        .bind(id(project)?)
        .bind(format!("team-{n}"))
        .bind(fields)
        .bind(deleted)
        .execute(pool)
        .await?;
    }
    node_field(
        pool,
        "MonitorCustomField",
        (Some(TIER), PROJECT),
        ("Tier", "MultiSelectDropdown"),
        None,
        (AT, false),
    )
    .await?;
    for (table, name, created, deleted, project) in [
        (
            "AlertCustomField",
            "Alert tier",
            "2026-01-01T00:00:00Z",
            false,
            PROJECT,
        ),
        (
            "IncidentCustomField",
            "Older",
            "2026-01-01T00:00:00Z",
            false,
            PROJECT,
        ),
        (
            "IncidentCustomField",
            "Newer",
            "2026-01-02T00:00:00Z",
            false,
            PROJECT,
        ),
        (
            "IncidentCustomField",
            "Deleted",
            "2026-01-03T00:00:00Z",
            true,
            PROJECT,
        ),
        (
            "IncidentCustomField",
            "Theirs",
            "2026-01-03T00:00:00Z",
            false,
            OTHER_PROJECT,
        ),
    ] {
        node_field(
            pool,
            table,
            (None, project),
            (name, "Dropdown"),
            Some("Tier"),
            (created, deleted),
        )
        .await?;
    }
    node_field(
        pool,
        "MonitorCustomField",
        (Some(NOTES), PROJECT),
        ("Notes", "Text"),
        None,
        (AT, false),
    )
    .await?;
    node_field(
        pool,
        "MonitorCustomField",
        (Some(GONE), PROJECT),
        ("Gone", "Dropdown"),
        None,
        (AT, true),
    )
    .await?;
    node_field(
        pool,
        "MonitorCustomField",
        (Some(NAMELESS), PROJECT),
        ("", "Dropdown"),
        None,
        (AT, false),
    )
    .await?;
    let store = store(pool);

    let size = store
        .get_custom_field_definition("/team-custom-field", SIZE)
        .await?
        .ok_or("the field is not read")?;
    let count = |value: &str, count: u64| CustomFieldOptionCount {
        value: value.to_string(),
        count,
    };
    assert_eq!(
        (
            size.id.as_str(),
            size.project_id.as_str(),
            size.table_path.as_str(),
            size.values,
            size.copied_by,
        ),
        (
            SIZE,
            PROJECT,
            "/team-custom-field",
            vec![count("Large", 2), count("3", 1), count("Small", 1)],
            Vec::new(),
        )
    );
    let tier = store
        .get_custom_field_definition("/MONITOR-custom-field", &TIER.to_uppercase())
        .await?
        .ok_or("the monitor field is not read")?;
    let copier = |resource: &str, field_name: &str| CustomFieldCopier {
        resource: resource.to_string(),
        field_name: field_name.to_string(),
    };
    assert_eq!(
        (tier.values, tier.copied_by),
        (
            Vec::new(),
            vec![
                copier("Alert", "Alert tier"),
                copier("Incident", "Older"),
                copier("Incident", "Newer"),
            ]
        )
    );
    let notes = store
        .get_custom_field_definition("/monitor-custom-field", NOTES)
        .await?
        .ok_or("the text field is not read")?;
    assert!(notes.values.is_empty() && notes.copied_by.is_empty());
    for (path, field) in [
        ("/monitor-custom-field", GONE),
        ("/monitor-custom-field", NAMELESS),
        ("/monitor-custom-field", MISSING),
        ("/monitor-custom-field", "not-a-uuid"),
        ("/team-custom-field", TIER),
        ("/not-a-custom-field", TIER),
    ] {
        assert!(store
            .get_custom_field_definition(path, field)
            .await?
            .is_none());
    }
    Ok(())
}

/// A custom domain of `PROJECT`'s status page, under its domain.
async fn node_status_domain(
    pool: &PgPool,
    domain: &str,
    full_domain: &str,
    created: &str,
    deleted: bool,
) -> TestResult {
    sqlx::query(
        r#"INSERT INTO "StatusPageDomain" ("_id", "projectId", "domainId", "statusPageId",
           "subdomain", "fullDomain", "cnameVerificationToken", "isCnameVerified",
           "isSslOrdered", "isSslProvisioned", "isCustomCertificate", "version", "createdAt",
           "deletedAt")
           VALUES ($1, $2, $3, $4, 'status', $5, 'cname-token', true, true, false, false, 2, $6,
           CASE WHEN $7 THEN now() END)"#,
    )
    .bind(id(domain)?)
    .bind(id(PROJECT)?)
    .bind(id(APEX)?)
    .bind(id(STATUS_PAGE)?)
    .bind(full_domain)
    .bind(time(created)?)
    .bind(deleted)
    .execute(pool)
    .await?;
    Ok(())
}

async fn status_domain_row(pool: &PgPool) -> Result<(bool, bool, i32), Box<dyn std::error::Error>> {
    Ok(sqlx::query_as(
        r#"SELECT "isCnameVerified", "isSslProvisioned", "version" FROM "StatusPageDomain"
           WHERE "_id" = $1"#,
    )
    .bind(id(STATUS_DOMAIN)?)
    .fetch_one(pool)
    .await?)
}

/// A status page's, a dashboard's or a form's custom domain is read from
/// its own table; one is changed where its CRUD API made it, a version
/// counted for a change and none for a write of nothing new.
async fn custom_domains_are_nodes_rows(pool: &PgPool) -> TestResult {
    sqlx::query(
        r#"INSERT INTO "Domain" ("_id", "projectId", "domain", "domainVerificationText",
           "isVerified", "slug", "version") VALUES ($1, $2, 'acme.test', 'verify-acme', true,
           'acme-test-1234567890', 1)"#,
    )
    .bind(id(APEX)?)
    .bind(id(PROJECT)?)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "StatusPage" ("_id", "projectId", "name", "slug", "version")
           VALUES ($1, $2, 'Acme status', 'acme-status-1234567890', 1)"#,
    )
    .bind(id(STATUS_PAGE)?)
    .bind(id(PROJECT)?)
    .execute(pool)
    .await?;
    node_status_domain(
        pool,
        STATUS_DOMAIN,
        "status.acme.test",
        "2026-01-01T00:00:00Z",
        false,
    )
    .await?;
    node_status_domain(
        pool,
        NEWER_STATUS_DOMAIN,
        "status2.acme.test",
        "2026-01-02T00:00:00Z",
        false,
    )
    .await?;
    node_status_domain(
        pool,
        DELETED_STATUS_DOMAIN,
        "old.acme.test",
        "2026-01-03T00:00:00Z",
        true,
    )
    .await?;
    let store = store(pool);
    let kind = CustomDomainKind::StatusPage;

    let domain = store
        .get_custom_domain(kind, STATUS_DOMAIN)
        .await?
        .ok_or("the domain is not read")?;
    assert_eq!(
        (
            domain.kind,
            domain.project_id.as_str(),
            domain.parent_id.as_str(),
            domain.full_domain.as_str(),
            domain.cname_verification_token.as_str(),
            domain.is_cname_verified,
            domain.is_ssl_provisioned,
            domain.is_custom_certificate,
            domain.label_ids.is_empty(),
            domain.certificate_status.as_str(),
        ),
        (
            kind,
            PROJECT,
            STATUS_PAGE,
            "status.acme.test",
            "cname-token",
            true,
            false,
            false,
            true,
            ""
        )
    );
    let listed: Vec<String> = store
        .list_custom_domains_for_parent(kind, STATUS_PAGE)
        .await?
        .into_iter()
        .map(|d| d.id)
        .collect();
    assert_eq!(listed, [NEWER_STATUS_DOMAIN, STATUS_DOMAIN]);
    for missing in [DELETED_STATUS_DOMAIN, MISSING, "not-a-uuid"] {
        assert!(store.get_custom_domain(kind, missing).await?.is_none());
    }
    assert!(store
        .get_custom_domain(CustomDomainKind::Dashboard, STATUS_DOMAIN)
        .await?
        .is_none());
    for kind in [CustomDomainKind::Dashboard, CustomDomainKind::Form] {
        assert!(store
            .list_custom_domains_for_parent(kind, STATUS_PAGE)
            .await?
            .is_empty());
    }
    assert!(store
        .list_custom_domains_for_parent(kind, "not-a-uuid")
        .await?
        .is_empty());

    let provisioned = CustomDomainRecord {
        is_ssl_provisioned: true,
        certificate_status: "Active".to_string(),
        ..domain.clone()
    };
    store.upsert_custom_domain(provisioned.clone()).await?;
    assert_eq!(status_domain_row(pool).await?, (true, true, 3));
    store.upsert_custom_domain(provisioned.clone()).await?;
    assert_eq!(status_domain_row(pool).await?, (true, true, 3));
    for (missing, refusal) in [
        (MISSING, "Custom domain not found."),
        (DELETED_STATUS_DOMAIN, "Custom domain not found."),
    ] {
        let result = store
            .upsert_custom_domain(CustomDomainRecord {
                id: missing.to_string(),
                ..provisioned.clone()
            })
            .await;
        assert!(matches!(result, Err(DomainError::NotFound(m)) if m == refusal));
    }
    let result = store
        .upsert_custom_domain(CustomDomainRecord {
            id: "not-a-uuid".to_string(),
            ..provisioned
        })
        .await;
    assert!(matches!(result, Err(DomainError::BadData(m)) if m == NOT_A_UUID_MESSAGE));
    Ok(())
}

async fn domain_row(
    pool: &PgPool,
) -> Result<(String, bool, String, i32), Box<dyn std::error::Error>> {
    Ok(sqlx::query_as(
        r#"SELECT "domainVerificationText", "isVerified", "createdByActorType", "version"
           FROM "Domain" WHERE "_id" = $1"#,
    )
    .bind(id(APEX)?)
    .fetch_one(pool)
    .await?)
}

/// A project's domain is `DomainService`'s row, a new one with its slug,
/// made by OneUptime itself; an ACME challenge is the newest the orderer
/// left for its token.
async fn a_projects_domains_and_acme_challenges_are_nodes_rows(pool: &PgPool) -> TestResult {
    let store = store(pool);
    let mut domain = DomainRecord {
        id: APEX.to_string(),
        project_id: PROJECT.to_string(),
        domain: "acme.test".to_string(),
        verification_token: "oneuptime-verification-acme".to_string(),
        is_verified: false,
    };
    store.upsert_domain(domain.clone()).await?;
    assert_eq!(
        domain_row(pool).await?,
        (
            "oneuptime-verification-acme".to_string(),
            false,
            "System".to_string(),
            1
        )
    );
    let slug: String = sqlx::query_scalar(r#"SELECT "slug" FROM "Domain" WHERE "_id" = $1"#)
        .bind(id(APEX)?)
        .fetch_one(pool)
        .await?;
    assert!(slug.starts_with("acmetest-"), "{slug}");
    domain.is_verified = true;
    store.upsert_domain(domain.clone()).await?;
    store.upsert_domain(domain.clone()).await?;
    let (_, is_verified, _, version) = domain_row(pool).await?;
    assert!(is_verified);
    assert_eq!(version, 2);
    let read = store
        .get_domain(&APEX.to_uppercase())
        .await?
        .ok_or("the domain is not read")?;
    assert_eq!(
        (
            read.id.as_str(),
            read.project_id.as_str(),
            read.domain.as_str(),
            read.verification_token.as_str(),
            read.is_verified,
        ),
        (
            APEX,
            PROJECT,
            "acme.test",
            "oneuptime-verification-acme",
            true
        )
    );
    for missing in [MISSING, "not-a-uuid"] {
        assert!(store.get_domain(missing).await?.is_none());
    }
    let orphan = DomainRecord {
        id: MISSING.to_string(),
        project_id: "33333333-3333-4333-8333-333333333333".to_string(),
        domain: String::new(),
        verification_token: "orphan".to_string(),
        is_verified: false,
    };
    assert!(matches!(
        store.upsert_domain(orphan).await,
        Err(DomainError::BadData(m)) if m == REFERS_TO_NOTHING_MESSAGE
    ));

    for (challenge, created, deleted) in [
        ("first.thumbprint", "2026-01-01T00:00:00Z", false),
        ("second.thumbprint", "2026-01-02T00:00:00Z", false),
        ("withdrawn.thumbprint", "2026-01-03T00:00:00Z", true),
    ] {
        sqlx::query(
            r#"INSERT INTO "AcmeChallenge" ("token", "challenge", "domain", "version",
               "createdAt", "deletedAt") VALUES ('acme-token', $1, 'status.acme.test', 1, $2,
               CASE WHEN $3 THEN now() END)"#,
        )
        .bind(challenge)
        .bind(time(created)?)
        .bind(deleted)
        .execute(pool)
        .await?;
    }
    let challenge = store
        .get_acme_challenge("acme-token")
        .await?
        .ok_or("the challenge is not read")?;
    assert_eq!(
        (challenge.token.as_str(), challenge.challenge.as_str()),
        ("acme-token", "second.thumbprint")
    );
    assert!(store.get_acme_challenge("no-token").await?.is_none());
    Ok(())
}

async fn installations(pool: &PgPool) -> Result<Vec<(Option<String>, i32)>, sqlx::Error> {
    sqlx::query_as(
        r#"SELECT "gitHubAppInstallationId", "version" FROM "Project" WHERE "_id" = $1
           UNION ALL
           SELECT "gitHubAppInstallationId", "version" FROM (
             SELECT * FROM "CodeRepository" ORDER BY "name") r"#,
    )
    .bind(Uuid::parse_str(PROJECT).map_err(|e| sqlx::Error::Decode(Box::new(e)))?)
    .fetch_all(pool)
    .await
}

/// GitHub saying the app was uninstalled clears the installation from the
/// projects and the code repositories holding it, as Node's webhook
/// clears it; no other event changes a row.
async fn an_uninstalled_github_app_is_cleared_where_node_clears_it(pool: &PgPool) -> TestResult {
    sqlx::query(r#"UPDATE "Project" SET "gitHubAppInstallationId" = '4242' WHERE "_id" = $1"#)
        .bind(id(PROJECT)?)
        .execute(pool)
        .await?;
    for (name, installation, deleted) in [
        ("api", "4242", false),
        ("web", "77", false),
        ("zz-deleted", "4242", true),
    ] {
        sqlx::query(
            r#"INSERT INTO "CodeRepository" ("projectId", "name", "slug", "organizationName",
               "repositoryHostedAt", "repositoryName", "gitHubAppInstallationId", "version",
               "deletedAt") VALUES ($1, $2, $2, 'acme', 'GitHub', $2, $3, 1,
               CASE WHEN $4 THEN now() END)"#,
        )
        .bind(id(PROJECT)?)
        .bind(name)
        .bind(installation)
        .bind(deleted)
        .execute(pool)
        .await?;
    }
    let store = store(pool);
    let before = installations(pool).await?;
    for (event, payload) in [
        (
            "installation",
            json!({ "action": "created", "installation": { "id": 4242 } }),
        ),
        (
            "push",
            json!({ "action": "deleted", "installation": { "id": 4242 } }),
        ),
        (
            "installation",
            json!({ "action": "deleted", "installation": {} }),
        ),
    ] {
        store.record_github_webhook(event, payload).await?;
    }
    assert_eq!(installations(pool).await?, before);
    store
        .record_github_webhook(
            "installation",
            json!({ "action": "deleted", "installation": { "id": 4242 } }),
        )
        .await?;
    assert_eq!(
        installations(pool).await?,
        [
            (None, 4),
            (None, 2),
            (Some("77".to_string()), 1),
            (Some("4242".to_string()), 1),
        ]
    );
    Ok(())
}

/// A connection someone started is finished once; when the server holds as
/// many as it keeps, the one that runs out soonest gives way.
async fn a_started_github_connection_is_spent_once(pool: &PgPool) -> TestResult {
    let store = store(pool);
    let started = |expires_at_ms: i64| GitHubConnectStateRecord {
        project_id: PROJECT.to_string(),
        user_id: USER.to_string(),
        expires_at_ms,
    };
    store
        .save_github_connect_state("hash-0", started(1_000))
        .await?;
    assert_eq!(
        store.take_github_connect_state("hash-0").await?,
        Some(started(1_000))
    );
    assert_eq!(store.take_github_connect_state("hash-0").await?, None);
    for n in 0..10_000 {
        store
            .save_github_connect_state(&format!("hash-{n}"), started(10_000 + n))
            .await?;
    }
    // Started again: nothing gives way.
    store
        .save_github_connect_state("hash-9999", started(30_000))
        .await?;
    assert!(store.take_github_connect_state("hash-0").await?.is_some());
    store
        .save_github_connect_state("hash-0", started(10_000))
        .await?;
    store
        .save_github_connect_state("hash-new", started(40_000))
        .await?;
    assert_eq!(store.take_github_connect_state("hash-0").await?, None);
    assert!(store.take_github_connect_state("hash-1").await?.is_some());
    assert!(store.take_github_connect_state("hash-new").await?.is_some());
    Ok(())
}

/// A database that cannot be reached is said so, in ou-auth's words.
async fn a_database_that_cannot_be_reached_is_said_so(pool: &PgPool) -> TestResult {
    let store = store(pool);
    pool.close().await;
    let unavailable = |result: Result<(), DomainError>| matches!(result, Err(DomainError::ServiceUnavailable(m)) if m == STORE_UNAVAILABLE_MESSAGE);
    let kind = CustomDomainKind::Form;
    assert!(unavailable(store.get_file_by_id(IMAGE).await.map(|_| ())));
    assert!(unavailable(
        store.get_file_by_access_token("token").await.map(|_| ())
    ));
    assert!(unavailable(
        store
            .get_custom_field_record(PROJECT, "incident", INCIDENT)
            .await
            .map(|_| ())
    ));
    assert!(unavailable(
        store
            .get_custom_field_definition("/team-custom-field", SIZE)
            .await
            .map(|_| ())
    ));
    assert!(unavailable(
        store
            .get_custom_domain(kind, STATUS_DOMAIN)
            .await
            .map(|_| ())
    ));
    assert!(unavailable(
        store
            .list_custom_domains_for_parent(kind, STATUS_PAGE)
            .await
            .map(|_| ())
    ));
    assert!(unavailable(
        store
            .upsert_custom_domain(CustomDomainRecord {
                id: STATUS_DOMAIN.to_string(),
                kind,
                project_id: PROJECT.to_string(),
                parent_id: STATUS_PAGE.to_string(),
                full_domain: "forms.acme.test".to_string(),
                cname_verification_token: "cname-token".to_string(),
                is_cname_verified: true,
                is_ssl_provisioned: true,
                is_custom_certificate: false,
                label_ids: Vec::new(),
                certificate_status: String::new(),
            })
            .await
    ));
    assert!(unavailable(store.get_domain(APEX).await.map(|_| ())));
    assert!(unavailable(
        store
            .upsert_domain(DomainRecord {
                id: APEX.to_string(),
                project_id: PROJECT.to_string(),
                domain: "acme.test".to_string(),
                verification_token: "token".to_string(),
                is_verified: true,
            })
            .await
    ));
    assert!(unavailable(
        store.get_acme_challenge("acme-token").await.map(|_| ())
    ));
    assert!(unavailable(
        store
            .record_github_webhook(
                "installation",
                json!({ "action": "deleted", "installation": { "id": 1 } }),
            )
            .await
    ));
    // Counted and listed records read from more than one table fail as one.
    assert!(unavailable(
        store
            .get_custom_field_definition("/monitor-custom-field", TIER)
            .await
            .map(|_| ())
    ));
    Ok(())
}
