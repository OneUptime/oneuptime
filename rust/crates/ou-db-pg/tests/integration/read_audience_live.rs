//! What every reader of a subject may read (Node's `ReadAudienceReader` and
//! `ReadAudiencePermission`, #9576, #9612, #9632), over a real PostgreSQL: the project's permission
//! rows that narrow somebody's reads, what a subject names itself, and the rows a read made for
//! the audience keeps - never a private incident, a record an owner or a label sets apart from
//! somebody, or a record read through one.

use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

use ou_db_pg::read_audience_reader::{
    for_subject, read_named, read_narrowing_permissions, read_narrowing_rows, read_readable_ids,
    read_telemetry_blocked_ids,
};
use ou_db_pg::{
    CountBy, DbError, InteractionProps, PgService, PgServiceConfig, ReadAudience,
    ReadAudienceOptions, ReadAudienceSubject, SqlxPgExecutor,
};
use ou_schema_ir::{find_pg_table, PgTableDescriptor};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

use super::deleted_resource_limits::stored;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const PROJECT: &str = "7a110000-0000-4000-8000-000000000001";
const OTHER_PROJECT: &str = "7a110000-0000-4000-8000-000000000002";
const DEVELOPER: &str = "7a110000-0000-4000-8000-0000000000a1";
const ANALYST: &str = "7a110000-0000-4000-8000-0000000000a2";
const DEV_TEAM: &str = "7a110000-0000-4000-8000-0000000000b1";
const OPS_TEAM: &str = "7a110000-0000-4000-8000-0000000000b2";
const SECURITY_TEAM: &str = "7a110000-0000-4000-8000-0000000000b3";
const LABEL: &str = "7a110000-0000-4000-8000-0000000000c1";
const KEY: &str = "7a110000-0000-4000-8000-0000000000c2";
const CASE_KEY: &str = "7a110000-0000-4000-8000-0000000000c3";
const OPEN_SERVICE: &str = "7a110000-0000-4000-8000-0000000000d1";
const LABELLED_SERVICE: &str = "7a110000-0000-4000-8000-0000000000d2";
const MONITOR: &str = "7a110000-0000-4000-8000-0000000000d3";
const OPEN_NOTE: &str = "7a110000-0000-4000-8000-0000000000d4";
const SET_APART_NOTE: &str = "7a110000-0000-4000-8000-0000000000d5";
const PUBLIC_INCIDENT: &str = "7a110000-0000-4000-8000-0000000000e1";
const PRIVATE_INCIDENT: &str = "7a110000-0000-4000-8000-0000000000e2";
const OWNED_INCIDENT: &str = "7a110000-0000-4000-8000-0000000000e3";
const LABELLED_INCIDENT: &str = "7a110000-0000-4000-8000-0000000000e4";
const CASE: &str = "7a110000-0000-4000-8000-0000000000f1";
const CASE_OF_PRIVATE: &str = "7a110000-0000-4000-8000-0000000000f2";

fn table(name: &str) -> Result<&'static PgTableDescriptor, String> {
    find_pg_table(name).ok_or_else(|| format!("no table {name}"))
}

fn id(raw: &str) -> Result<Uuid, uuid::Error> {
    Uuid::parse_str(raw)
}

async fn run(pool: &PgPool, sql: String) -> Result<(), sqlx::Error> {
    sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
        .execute(pool)
        .await?;
    Ok(())
}

/// A project with two people, three teams and a label; an open service and one carrying the
/// label, each with a note; a monitor of the open service; four resolved incidents - one public,
/// one private, one a team owns, one carrying the label - and two security cases, one declaring
/// the public incident and one the private.
async fn seed(pool: &PgPool) -> Result<(), sqlx::Error> {
    run(
        pool,
        format!(
            r#"INSERT INTO "User" ("_id", "name", "email", "slug", "version")
               VALUES ('{DEVELOPER}', 'Dev', 'dev@example.com', 'dev-audience', 1),
                      ('{ANALYST}', 'Ana', 'ana@example.com', 'ana-audience', 1);
               INSERT INTO "Project" ("_id", "name", "slug", "version")
               VALUES ('{PROJECT}', 'Shop', 'shop-audience', 1),
                      ('{OTHER_PROJECT}', 'Other', 'other-audience', 1);
               INSERT INTO "Team" ("_id", "projectId", "name", "slug", "version")
               VALUES ('{DEV_TEAM}', '{PROJECT}', 'Developers', 'developers', 1),
                      ('{OPS_TEAM}', '{PROJECT}', 'Ops', 'ops', 1),
                      ('{SECURITY_TEAM}', '{PROJECT}', 'Security', 'security', 1);
               INSERT INTO "TeamMember" ("projectId", "teamId", "userId", "hasAcceptedInvitation", "version")
               VALUES ('{PROJECT}', '{DEV_TEAM}', '{DEVELOPER}', true, 1),
                      ('{PROJECT}', '{SECURITY_TEAM}', '{ANALYST}', true, 1);
               INSERT INTO "Label" ("_id", "projectId", "name", "slug", "color", "version")
               VALUES ('{LABEL}', '{PROJECT}', 'payments', 'payments', '#0000ff', 1);
               INSERT INTO "Service" ("_id", "projectId", "name", "slug", "version")
               VALUES ('{OPEN_SERVICE}', '{PROJECT}', 'checkout', 'checkout-audience', 1),
                      ('{LABELLED_SERVICE}', '{PROJECT}', 'payroll', 'payroll-audience', 1);
               INSERT INTO "ServiceLabel" ("serviceId", "labelId") VALUES ('{LABELLED_SERVICE}', '{LABEL}');
               INSERT INTO "ServiceAINote" ("_id", "projectId", "serviceId", "note", "version")
               VALUES ('{OPEN_NOTE}', '{PROJECT}', '{OPEN_SERVICE}', 'Retries are safe', 1),
                      ('{SET_APART_NOTE}', '{PROJECT}', '{LABELLED_SERVICE}', 'Payroll runs at night', 1);
               INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "priority")
               VALUES ('7a110000-0000-4000-8000-0000000000aa', 1, '{PROJECT}', 'Operational', 'operational-audience', '#22c55e', 1);
               INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId")
               VALUES ('{MONITOR}', 1, '{PROJECT}', 'Checkout API', 'checkout-api-audience', 'Manual', '7a110000-0000-4000-8000-0000000000aa');
               INSERT INTO "MonitorService" ("monitorId", "serviceId") VALUES ('{MONITOR}', '{OPEN_SERVICE}');
               INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order", "isCreatedState", "isResolvedState")
               VALUES ('7a110000-0000-4000-8000-0000000000ab', 1, '{PROJECT}', 'Resolved', 'resolved-audience', '#22c55e', 3, false, true);
               INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
               VALUES ('7a110000-0000-4000-8000-0000000000ac', 1, '{PROJECT}', 'Sev1', 'sev1-audience', '#ef4444', 1);
               INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId", "isPrivate")
               VALUES ('{PUBLIC_INCIDENT}', 1, '{PROJECT}', 'Checkout down', 'public-audience', '7a110000-0000-4000-8000-0000000000ab', '7a110000-0000-4000-8000-0000000000ac', false),
                      ('{PRIVATE_INCIDENT}', 1, '{PROJECT}', 'Payroll leak', 'private-audience', '7a110000-0000-4000-8000-0000000000ab', '7a110000-0000-4000-8000-0000000000ac', true),
                      ('{OWNED_INCIDENT}', 1, '{PROJECT}', 'Owned outage', 'owned-audience', '7a110000-0000-4000-8000-0000000000ab', '7a110000-0000-4000-8000-0000000000ac', NULL),
                      ('{LABELLED_INCIDENT}', 1, '{PROJECT}', 'Payments slow', 'labelled-audience', '7a110000-0000-4000-8000-0000000000ab', '7a110000-0000-4000-8000-0000000000ac', false);
               INSERT INTO "IncidentOwnerTeam" ("projectId", "incidentId", "teamId", "version")
               VALUES ('{PROJECT}', '{OWNED_INCIDENT}', '{DEV_TEAM}', 1);
               INSERT INTO "IncidentLabel" ("incidentId", "labelId") VALUES ('{LABELLED_INCIDENT}', '{LABEL}');
               INSERT INTO "IncidentService" ("incidentId", "serviceId") VALUES ('{LABELLED_INCIDENT}', '{LABELLED_SERVICE}');
               INSERT INTO "IncidentMonitor" ("incidentId", "monitorId") VALUES ('{LABELLED_INCIDENT}', '{MONITOR}');
               INSERT INTO "SecurityCasePriority" ("_id", "version", "projectId", "name", "slug", "color", "order")
               VALUES ('7a110000-0000-4000-8000-0000000000ad', 1, '{PROJECT}', 'High', 'high-audience', '#ef4444', 1);
               INSERT INTO "SecurityCaseStatus" ("_id", "version", "projectId", "name", "slug", "color", "order")
               VALUES ('7a110000-0000-4000-8000-0000000000ae', 1, '{PROJECT}', 'Open', 'open-audience', '#ef4444', 1);
               INSERT INTO "SecurityCase" ("_id", "version", "projectId", "title", "securityCasePriorityId", "securityCaseStatusId", "incidentId")
               VALUES ('{CASE}', 1, '{PROJECT}', 'Phishing', '7a110000-0000-4000-8000-0000000000ad', '7a110000-0000-4000-8000-0000000000ae', '{PUBLIC_INCIDENT}'),
                      ('{CASE_OF_PRIVATE}', 1, '{PROJECT}', 'Leak', '7a110000-0000-4000-8000-0000000000ad', '7a110000-0000-4000-8000-0000000000ae', '{PRIVATE_INCIDENT}');
               INSERT INTO "ApiKey" ("_id", "projectId", "name", "slug", "apiKey", "expiresAt", "version")
               VALUES ('{KEY}', '{PROJECT}', 'CI', 'ci-audience', 'key-one', now() + interval '1 day', 1),
                      ('{CASE_KEY}', '{PROJECT}', 'SIEM', 'siem-audience', 'key-two', now() + interval '1 day', 1);"#
        ),
    )
    .await
}

/// The rows of the project that narrow somebody: the Developers read incidents only as owners,
/// Ops reads services only for the label, the CI key reads alerts only for it. A block scoped to
/// Owned and a row over the whole project narrow nothing; another project's rows are not read.
async fn seed_narrowing(pool: &PgPool) -> Result<(), sqlx::Error> {
    run(
        pool,
        format!(
            r#"INSERT INTO "TeamPermission" ("_id", "projectId", "teamId", "permission", "scope", "isBlockPermission", "version")
               VALUES ('7a110000-0000-4000-8000-000000000101', '{PROJECT}', '{DEV_TEAM}', 'IncidentMember', 'Owned', false, 1),
                      ('7a110000-0000-4000-8000-000000000102', '{PROJECT}', '{DEV_TEAM}', 'ReadProjectIncident', 'Owned', true, 1),
                      ('7a110000-0000-4000-8000-000000000103', '{PROJECT}', '{OPS_TEAM}', 'ReadService', 'All', false, 1),
                      ('7a110000-0000-4000-8000-000000000104', '{PROJECT}', '{OPS_TEAM}', 'Viewer', 'All', false, 1),
                      ('7a110000-0000-4000-8000-000000000105', '{PROJECT}', '{SECURITY_TEAM}', 'ReadSecurityCase', 'All', false, 1),
                      ('7a110000-0000-4000-8000-000000000106', '{OTHER_PROJECT}', NULL, 'ProjectMember', 'Owned', false, 1);
               INSERT INTO "TeamPermissionLabel" ("teamPermissionId", "labelId")
               VALUES ('7a110000-0000-4000-8000-000000000103', '{LABEL}');
               INSERT INTO "ApiKeyPermission" ("_id", "projectId", "apiKeyId", "permission", "version")
               VALUES ('7a110000-0000-4000-8000-000000000201', '{PROJECT}', '{KEY}', 'ReadAlert', 1),
                      ('7a110000-0000-4000-8000-000000000202', '{PROJECT}', '{CASE_KEY}', 'SecurityViewer', 1),
                      ('7a110000-0000-4000-8000-000000000203', '{PROJECT}', '{CASE_KEY}', 'ReadProjectIncident', 1);
               INSERT INTO "ApiKeyPermissionLabel" ("apiKeyPermissionId", "labelId")
               VALUES ('7a110000-0000-4000-8000-000000000201', '{LABEL}'),
                      ('7a110000-0000-4000-8000-000000000203', '{LABEL}');"#
        ),
    )
    .await
}

fn service(pool: &PgPool) -> PgService {
    PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    )
}

/// The ids a read for `audience` of `table_name` keeps, of the project.
async fn kept(
    db: &PgService,
    audience: &ReadAudience,
    table_name: &str,
) -> Result<HashSet<String>, Box<dyn std::error::Error>> {
    let table = table(table_name)?;
    let mut query = Map::new();
    query.insert("projectId".to_string(), json!(PROJECT));
    let mut find = audience.find_by(query);
    find.select = Some(Map::from_iter([("_id".to_string(), Value::Bool(true))]));
    let found = db.find_with(table, find).await?;
    Ok(found
        .rows
        .iter()
        .filter_map(|row| row.get("_id"))
        .filter_map(ou_db_pg::relation_id::read)
        .collect())
}

fn ids(raw: &[&str]) -> HashSet<String> {
    raw.iter().map(|id| (*id).to_string()).collect()
}

#[tokio::test]
async fn the_rows_that_narrow_somebody_are_read_off_the_project() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed(&pool).await?;
    let project = id(PROJECT)?;
    // A project with no scoped permission narrows nobody.
    let nobody = read_narrowing_permissions(&pool, project).await?;
    assert!(nobody.owned_only_permissions.is_empty());
    assert!(nobody.labelled_permissions.is_empty());

    seed_narrowing(&pool).await?;
    let narrowing = read_narrowing_permissions(&pool, project).await?;
    assert_eq!(narrowing.owned_only_permissions, vec!["IncidentMember"]);
    assert_eq!(
        narrowing.labelled_permissions,
        vec!["ReadAlert", "ReadProjectIncident", "ReadService"]
    );
    let rows = read_narrowing_rows(&pool, project).await?;
    assert_eq!(rows.len(), 4, "{rows:?}");
    assert!(rows
        .iter()
        .any(|row| row.is_owned_only && row.team_id.as_deref() == Some(DEV_TEAM)));
    assert!(rows
        .iter()
        .any(|row| !row.is_owned_only && row.team_id.as_deref() == Some(OPS_TEAM)));
    assert!(rows
        .iter()
        .any(|row| row.api_key_id.as_deref() == Some(KEY) && row.permission == "ReadAlert"));
    Ok(())
}

#[tokio::test]
async fn a_read_for_the_audience_leaves_out_what_is_set_apart_and_what_is_read_through_it(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed(&pool).await?;
    let db = service(&pool);
    let project = id(PROJECT)?;

    // Nobody narrowed: every kind is read whole, a private incident never.
    let everyone = ReadAudience::of_project(project);
    assert_eq!(
        kept(&db, &everyone, "Incident").await?,
        ids(&[PUBLIC_INCIDENT, OWNED_INCIDENT, LABELLED_INCIDENT])
    );
    assert_eq!(
        kept(&db, &everyone, "ServiceAINote").await?,
        ids(&[OPEN_NOTE, SET_APART_NOTE])
    );

    seed_narrowing(&pool).await?;
    let narrowing = read_narrowing_permissions(&pool, project).await?;
    let audience = ReadAudience {
        project_id: project,
        owned_only_permissions: narrowing.owned_only_permissions,
        labelled_permissions: narrowing.labelled_permissions,
        ..ReadAudience::default()
    };
    // Incidents are read by some only as their owners, and by a key only for the label: none
    // somebody owns, none carrying a label, never a private one.
    assert_eq!(
        kept(&db, &audience, "Incident").await?,
        ids(&[PUBLIC_INCIDENT])
    );
    // Services are read by Ops only for the label: the payroll service is set apart, and its
    // note is read through it.
    assert_eq!(kept(&db, &audience, "Service").await?, ids(&[OPEN_SERVICE]));
    assert_eq!(
        kept(&db, &audience, "ServiceAINote").await?,
        ids(&[OPEN_NOTE])
    );
    // A count for the audience counts what its read reads.
    let count = db
        .count_with(
            table("ServiceAINote")?,
            CountBy::new(
                Map::from_iter([("projectId".to_string(), json!(PROJECT))]),
                audience.read_props(),
            ),
            None,
            false,
        )
        .await?;
    assert_eq!(count.count, 1);
    // Which of some services the audience reads.
    let readable = read_readable_ids(
        &db,
        "Service",
        &[OPEN_SERVICE.to_uppercase(), LABELLED_SERVICE.to_string()],
        &audience,
    )
    .await?;
    assert_eq!(readable, ids(&[OPEN_SERVICE]));
    // A kind read whole: every id, nothing read.
    let monitors = read_readable_ids(&db, "Monitor", &[MONITOR.to_string()], &audience).await?;
    assert_eq!(monitors, ids(&[MONITOR]));

    // What the subject names itself is read whoever owns it and whatever labels it carries.
    let naming = ReadAudience {
        named: BTreeMap::from([
            ("Service".to_string(), vec![LABELLED_SERVICE.to_string()]),
            ("Incident".to_string(), vec![LABELLED_INCIDENT.to_string()]),
        ]),
        ..audience.clone()
    };
    assert_eq!(
        kept(&db, &naming, "Service").await?,
        ids(&[OPEN_SERVICE, LABELLED_SERVICE])
    );
    assert_eq!(
        kept(&db, &naming, "ServiceAINote").await?,
        ids(&[OPEN_NOTE, SET_APART_NOTE])
    );
    assert_eq!(
        kept(&db, &naming, "Incident").await?,
        ids(&[PUBLIC_INCIDENT, LABELLED_INCIDENT])
    );

    // The telemetry-owning resources set apart: the payroll service, and the incidents somebody
    // owns, carries a label or keeps private - the subject's own excepted.
    let blocked: HashSet<String> = read_telemetry_blocked_ids(&pool, &audience)
        .await?
        .into_iter()
        .collect();
    for set_apart in [
        LABELLED_SERVICE,
        PRIVATE_INCIDENT,
        OWNED_INCIDENT,
        LABELLED_INCIDENT,
    ] {
        assert!(blocked.contains(set_apart), "{set_apart}: {blocked:?}");
    }
    assert!(!blocked.contains(OPEN_SERVICE));
    assert!(!blocked.contains(MONITOR));
    let blocked_for_naming = read_telemetry_blocked_ids(&pool, &naming).await?;
    assert!(!blocked_for_naming.contains(&LABELLED_SERVICE.to_string()));
    Ok(())
}

/// What belongs to a security case goes with the incident the case declared, as the case does: a
/// note of it, a block made for it, and what the block is enforced by.
#[tokio::test]
async fn what_belongs_to_a_security_case_goes_with_the_incident_it_declared() -> TestResult {
    const CASE_OF_LABELLED: &str = "7a110000-0000-4000-8000-000000000501";
    const CASE_OF_NONE: &str = "7a110000-0000-4000-8000-000000000502";
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed(&pool).await?;
    let project = id(PROJECT)?;
    for (case, incident) in [
        (CASE_OF_LABELLED, Some(LABELLED_INCIDENT)),
        (CASE_OF_NONE, None),
    ] {
        let declared = json!({ "incidentId": incident });
        stored(&pool, "SecurityCase", id(case)?, project, declared).await?;
    }
    // One of each for a case, under the case's own id.
    for case in [CASE, CASE_OF_PRIVATE, CASE_OF_LABELLED, CASE_OF_NONE] {
        for (kind, of_the_case) in [
            ("SecurityCaseNote", json!({ "securityCaseId": case })),
            (
                "SecurityBlock",
                json!({ "securityCaseId": case, "value": case }),
            ),
            (
                "SecurityBlockEnforcement",
                json!({ "securityBlockId": case }),
            ),
        ] {
            stored(&pool, kind, id(case)?, project, of_the_case).await?;
        }
    }
    let db = service(&pool);
    let reads = async |audience: &ReadAudience, of_cases: &[&str]| {
        for kind in [
            "SecurityCase",
            "SecurityCaseNote",
            "SecurityBlock",
            "SecurityBlockEnforcement",
        ] {
            assert_eq!(kept(&db, audience, kind).await?, ids(of_cases), "{kind}");
        }
        Ok::<_, Box<dyn std::error::Error>>(())
    };

    // Nobody narrowed: a private incident takes all of it with it.
    let everyone = ReadAudience::of_project(project);
    reads(&everyone, &[CASE, CASE_OF_LABELLED, CASE_OF_NONE]).await?;
    // Some read incidents only by a label, or cases, or what belongs to one.
    for permission in ["ReadProjectIncident", "ReadSecurityCase", "SecurityViewer"] {
        let by_label = ReadAudience {
            labelled_permissions: vec![permission.to_string()],
            ..everyone.clone()
        };
        reads(&by_label, &[CASE, CASE_OF_NONE]).await?;
    }
    // What the subject names itself is read, with what belongs to it.
    let naming = ReadAudience {
        labelled_permissions: vec!["ReadProjectIncident".to_string()],
        named: BTreeMap::from([(
            "SecurityCase".to_string(),
            vec![CASE_OF_LABELLED.to_string()],
        )]),
        ..everyone
    };
    reads(&naming, &[CASE, CASE_OF_LABELLED, CASE_OF_NONE]).await?;
    Ok(())
}

/// An announcement goes with each status page it is on, and so does a template of one. Once a page is
/// deleted its labels go on setting them apart.
#[tokio::test]
async fn an_announcement_goes_with_the_status_pages_it_is_on() -> TestResult {
    const LABELLED: &str = "7a110000-0000-4000-8000-000000000601";
    const OWNED: &str = "7a110000-0000-4000-8000-000000000602";
    const OPEN: &str = "7a110000-0000-4000-8000-000000000603";
    const ON_NONE: &str = "7a110000-0000-4000-8000-000000000604";
    const ON_TWO: &str = "7a110000-0000-4000-8000-000000000605";
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed(&pool).await?;
    let project = id(PROJECT)?;
    for page in [LABELLED, OWNED, OPEN] {
        let slug = json!({ "slug": page });
        stored(&pool, "StatusPage", id(page)?, project, slug).await?;
    }
    run(
        &pool,
        format!(
            r#"INSERT INTO "StatusPageLabel" ("statusPageId", "labelId") VALUES ('{LABELLED}', '{LABEL}');
               INSERT INTO "StatusPageOwnerTeam" ("projectId", "statusPageId", "teamId", "version")
               VALUES ('{PROJECT}', '{OWNED}', '{DEV_TEAM}', 1)"#
        ),
    )
    .await?;
    // One of each on a page, named after it: by an id of its own that ends as the page's does.
    let lists = [
        (
            "StatusPageAnnouncement",
            r#""AnnouncementStatusPage" ("announcementId", "statusPageId")"#,
            "0007",
        ),
        (
            "StatusPageAnnouncementTemplate",
            r#""AnnouncementTemplateStatusPage" ("announcementTemplateId", "statusPageId")"#,
            "0008",
        ),
    ];
    let named_after = |page: &str, kind_digits: &str| page.replace("0006", kind_digits);
    for (kind, list, digits) in lists {
        for page in [LABELLED, OWNED, OPEN, ON_NONE, ON_TWO] {
            let record = id(&named_after(page, digits))?;
            stored(&pool, kind, record, project, json!({})).await?;
        }
        let on_pages = [
            (LABELLED, LABELLED),
            (OWNED, OWNED),
            (OPEN, OPEN),
            (ON_TWO, OPEN),
            (ON_TWO, LABELLED),
        ];
        let on = on_pages.map(|(on, page)| format!("('{}', '{page}')", named_after(on, digits)));
        run(
            &pool,
            format!("INSERT INTO {list} VALUES {}", on.join(", ")),
        )
        .await?;
    }
    let db = service(&pool);
    let reads = async |audience: &ReadAudience, on_pages: &[&str]| {
        for (kind, _, digits) in lists {
            let expected: HashSet<String> = on_pages
                .iter()
                .map(|page| named_after(page, digits))
                .collect();
            assert_eq!(kept(&db, audience, kind).await?, expected, "{kind}");
        }
        Ok::<_, Box<dyn std::error::Error>>(())
    };
    let everyone = ReadAudience::of_project(project);
    let all = [LABELLED, OWNED, OPEN, ON_NONE, ON_TWO];
    // Some read status pages only by a label, or what is on them.
    let by_label = |permission: &str| ReadAudience {
        labelled_permissions: vec![permission.to_string()],
        ..everyone.clone()
    };
    let by_labels = ["ReadProjectStatusPage", "Viewer"].map(by_label);
    let by_owner = ReadAudience {
        owned_only_permissions: vec!["ReadProjectStatusPage".to_string()],
        ..everyone.clone()
    };
    reads(&everyone, &all).await?;
    for audience in &by_labels {
        reads(audience, &[OWNED, OPEN, ON_NONE]).await?;
    }
    reads(&by_owner, &[LABELLED, OPEN, ON_NONE, ON_TWO]).await?;

    let pages = table("StatusPage")?;
    db.delete_one_by_id(pages, id(LABELLED)?, false, &InteractionProps::root())
        .await?;
    reads(&everyone, &all).await?;
    for audience in &by_labels {
        reads(audience, &[OWNED, OPEN, ON_NONE]).await?;
    }
    Ok(())
}

/// The telemetry of a service is kept longer than the service, and what set it apart sets it apart
/// as long (#18735).
#[tokio::test]
async fn what_a_label_sets_apart_stays_so_once_its_service_is_deleted() -> TestResult {
    const OPEN_EXCEPTION: &str = "7a110000-0000-4000-8000-000000000301";
    const SET_APART_EXCEPTION: &str = "7a110000-0000-4000-8000-000000000302";
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed(&pool).await?;
    seed_narrowing(&pool).await?;
    run(
        &pool,
        format!(
            r#"INSERT INTO "TelemetryException" ("_id", "version", "projectId", "primaryEntityId", "message", "fingerprint")
               VALUES ('{OPEN_EXCEPTION}', 1, '{PROJECT}', '{OPEN_SERVICE}', 'Card declined', 'card-declined'),
                      ('{SET_APART_EXCEPTION}', 1, '{PROJECT}', '{LABELLED_SERVICE}', 'Salary missing', 'salary-missing');"#
        ),
    )
    .await?;
    let db = service(&pool);
    let project = id(PROJECT)?;
    let narrowing = read_narrowing_permissions(&pool, project).await?;
    let audience = ReadAudience {
        project_id: project,
        owned_only_permissions: narrowing.owned_only_permissions,
        labelled_permissions: narrowing.labelled_permissions,
        ..ReadAudience::default()
    };
    let naming = ReadAudience {
        named: BTreeMap::from([("Service".to_string(), vec![LABELLED_SERVICE.to_string()])]),
        ..audience.clone()
    };
    let both = ids(&[OPEN_EXCEPTION, SET_APART_EXCEPTION]);
    let of_services = async |audience: &ReadAudience| {
        let mut blocked = read_telemetry_blocked_ids(&pool, audience).await?;
        blocked.retain(|id| [OPEN_SERVICE, LABELLED_SERVICE].contains(&id.as_str()));
        Ok::<_, DbError>(blocked)
    };
    for is_deleted in [false, true] {
        if is_deleted {
            for gone in [OPEN_SERVICE, LABELLED_SERVICE] {
                let as_oneuptime = InteractionProps::root();
                db.delete_one_by_id(table("Service")?, id(gone)?, false, &as_oneuptime)
                    .await?;
            }
        }
        assert_eq!(of_services(&audience).await?, [LABELLED_SERVICE]);
        assert_eq!(
            kept(&db, &audience, "TelemetryException").await?,
            ids(&[OPEN_EXCEPTION])
        );
        // What the subject names itself is read, deleted or not.
        assert!(of_services(&naming).await?.is_empty());
        assert_eq!(kept(&db, &naming, "TelemetryException").await?, both);
    }

    // A label that is deleted sets nothing apart any more, as on a service that is still there.
    run(
        &pool,
        format!(r#"DELETE FROM "Label" WHERE "_id" = '{LABEL}'"#),
    )
    .await?;
    assert!(of_services(&audience).await?.is_empty());
    assert_eq!(kept(&db, &audience, "TelemetryException").await?, both);
    Ok(())
}

/// A cloud account that a label sets apart is told on its own: a change made in it names the
/// account and no resource (#18873). It stays so once the account is deleted.
#[tokio::test]
async fn a_cloud_account_set_apart_by_a_label_is_told_on_its_own() -> TestResult {
    const OPEN_ACCOUNT: &str = "7a110000-0000-4000-8000-000000000401";
    const LABELLED_ACCOUNT: &str = "7a110000-0000-4000-8000-000000000402";
    const LABELLED_PERMISSION: &str = "7a110000-0000-4000-8000-000000000403";
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed(&pool).await?;
    run(
        &pool,
        format!(
            r#"INSERT INTO "CloudAccount" ("_id", "version", "projectId", "name", "provider", "accountId")
               VALUES ('{OPEN_ACCOUNT}', 1, '{PROJECT}', 'Shop', 'AWS', '111122223333'),
                      ('{LABELLED_ACCOUNT}', 1, '{PROJECT}', 'Payroll', 'AWS', '444455556666');
               INSERT INTO "CloudAccountLabel" ("cloudAccountId", "labelId") VALUES ('{LABELLED_ACCOUNT}', '{LABEL}');"#
        ),
    )
    .await?;
    let project = id(PROJECT)?;

    // Nobody's reads are limited: nothing is set apart.
    let of_project = ReadAudienceSubject {
        project_id: project,
        ..ReadAudienceSubject::default()
    };
    let whole = for_subject(&pool, &of_project, ReadAudienceOptions::default()).await?;
    assert!(whole.narrows_nobody());
    assert!(whole.cloud_account_blocked_ids.is_empty());

    run(
        &pool,
        format!(
            r#"INSERT INTO "TeamPermission" ("_id", "projectId", "teamId", "permission", "scope", "isBlockPermission", "version")
               VALUES ('{LABELLED_PERMISSION}', '{PROJECT}', '{OPS_TEAM}', 'ReadCloudResource', 'All', false, 1);
               INSERT INTO "TeamPermissionLabel" ("teamPermissionId", "labelId") VALUES ('{LABELLED_PERMISSION}', '{LABEL}');"#
        ),
    )
    .await?;
    let db = service(&pool);
    for is_deleted in [false, true] {
        if is_deleted {
            for gone in [OPEN_ACCOUNT, LABELLED_ACCOUNT] {
                let as_oneuptime = InteractionProps::root();
                db.delete_one_by_id(table("CloudAccount")?, id(gone)?, false, &as_oneuptime)
                    .await?;
            }
        }
        let audience = for_subject(&pool, &of_project, ReadAudienceOptions::default()).await?;
        assert_eq!(audience.cloud_account_blocked_ids, [LABELLED_ACCOUNT]);
        // The private incident is left out for everybody, and no account is among these.
        assert_eq!(audience.telemetry_blocked_ids, [PRIVATE_INCIDENT]);
    }
    Ok(())
}

#[tokio::test]
async fn a_subject_names_itself_and_what_its_affected_resources_list() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed(&pool).await?;
    seed_narrowing(&pool).await?;
    let project = id(PROJECT)?;
    let incident = ReadAudienceSubject {
        project_id: project,
        incident_id: Some(id(LABELLED_INCIDENT)?),
        targets: BTreeMap::from([(
            "Runbook".to_string(),
            vec!["7A110000-0000-4000-8000-0000000000F9".to_string()],
        )]),
        ..ReadAudienceSubject::default()
    };
    let named = read_named(&pool, &incident).await?;
    assert_eq!(
        named.get("Incident"),
        Some(&vec![LABELLED_INCIDENT.to_string()])
    );
    assert_eq!(
        named.get("Service"),
        Some(&vec![LABELLED_SERVICE.to_string()])
    );
    assert_eq!(named.get("Monitor"), Some(&vec![MONITOR.to_string()]));
    assert_eq!(
        named.get("Runbook"),
        Some(&vec!["7a110000-0000-4000-8000-0000000000f9".to_string()])
    );

    // The audience of the incident's readers: its own service's telemetry stays in.
    let audience = for_subject(&pool, &incident, ReadAudienceOptions::default()).await?;
    assert!(!audience.narrows_nobody());
    assert!(!audience
        .telemetry_blocked_ids
        .contains(&LABELLED_SERVICE.to_string()));
    assert!(audience
        .telemetry_blocked_ids
        .contains(&PRIVATE_INCIDENT.to_string()));
    // A decision that reads no telemetry looks none of it up.
    let without = for_subject(
        &pool,
        &incident,
        ReadAudienceOptions {
            with_telemetry: false,
            ..ReadAudienceOptions::default()
        },
    )
    .await?;
    assert!(without.telemetry_blocked_ids.is_empty());

    // A security case names the incident it declared - never a private one.
    let case = ReadAudienceSubject {
        project_id: project,
        security_case_id: Some(id(CASE)?),
        ..ReadAudienceSubject::default()
    };
    let named = read_named(&pool, &case).await?;
    assert_eq!(named.get("SecurityCase"), Some(&vec![CASE.to_string()]));
    assert_eq!(
        named.get("Incident"),
        Some(&vec![PUBLIC_INCIDENT.to_string()])
    );
    let of_private = ReadAudienceSubject {
        project_id: project,
        security_case_id: Some(id(CASE_OF_PRIVATE)?),
        ..ReadAudienceSubject::default()
    };
    let named = read_named(&pool, &of_private).await?;
    assert_eq!(named.get("Incident"), None);
    assert_eq!(
        named.get("SecurityCase"),
        Some(&vec![CASE_OF_PRIVATE.to_string()])
    );
    Ok(())
}

#[tokio::test]
async fn a_case_s_triage_counts_only_the_narrowing_that_reaches_its_readers() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed(&pool).await?;
    seed_narrowing(&pool).await?;
    let project = id(PROJECT)?;
    let case = ReadAudienceSubject {
        project_id: project,
        security_case_id: Some(id(CASE)?),
        ..ReadAudienceSubject::default()
    };
    let only_on_the_case = ReadAudienceOptions {
        with_telemetry: false,
        posts_only_where_the_subject_is_read: true,
    };
    // Nobody on Developers or Ops may read security cases, and the CI key may not: their
    // narrowing reaches nobody who reads the triage. The SIEM key reads cases: its labels count.
    let audience = for_subject(&pool, &case, only_on_the_case).await?;
    assert!(audience.owned_only_permissions.is_empty(), "{audience:?}");
    assert_eq!(audience.labelled_permissions, vec!["ReadProjectIncident"]);
    // A run that does not say it posts only on the case counts every row.
    let everywhere = for_subject(&pool, &case, ReadAudienceOptions::default()).await?;
    assert_eq!(everywhere.owned_only_permissions, vec!["IncidentMember"]);

    // A developer who joins the Security team reads cases: the Developers' narrowing counts.
    run(
        &pool,
        format!(
            r#"INSERT INTO "TeamMember" ("projectId", "teamId", "userId", "hasAcceptedInvitation", "version")
               VALUES ('{PROJECT}', '{SECURITY_TEAM}', '{DEVELOPER}', false, 1)"#
        ),
    )
    .await?;
    let joined = for_subject(&pool, &case, only_on_the_case).await?;
    assert_eq!(joined.owned_only_permissions, vec!["IncidentMember"]);
    // The incident the case declared is named: read whoever owns it and whatever labels it has.
    assert_eq!(
        joined.named.get("Incident"),
        Some(&vec![PUBLIC_INCIDENT.to_string()])
    );
    Ok(())
}
