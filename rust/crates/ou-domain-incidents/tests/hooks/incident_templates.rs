//! An incident template's own record, as `IncidentTemplateService` writes it: the owners its
//! create form picks, its custom field settings, and the status pages it is limited to.

use crate::common::{member, row, service, TestResult, PROJECT, USER_A, USER_B};
use ou_db_pg::metadata::find_table;
use ou_db_pg::{
    CreateBy, DbError, InteractionProps, ListChange, ListChanges, PermissionScope, PgRow,
    PgService, PlanType, UserPermission, UserTenantAccessPermission,
};
use ou_domain_incidents::hooks::unreadable_status_pages_message;
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

const ELSEWHERE: &str = "d0d0d0d0-0000-4000-8000-000000000001";
const TEAM: &str = "d1d1d1d1-0001-4000-8000-000000000001";
const ELSEWHERE_TEAM: &str = "d1d1d1d1-0002-4000-8000-000000000002";
const LABEL: &str = "d2d2d2d2-0001-4000-8000-000000000001";
/// A status page with the label `LABEL`.
const PAGE: &str = "d3d3d3d3-0001-4000-8000-000000000001";
/// A status page with no label.
const OTHER_PAGE: &str = "d3d3d3d3-0002-4000-8000-000000000002";
const KEY: &str = "d4d4d4d4-0001-4000-8000-000000000001";

/// The project's people, teams, label and status pages.
async fn seed(pool: &PgPool) -> Result<(), sqlx::Error> {
    let statements = [
        format!(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ('{ELSEWHERE}', 1, 'Elsewhere', 'elsewhere')"#
        ),
        format!(
            r#"INSERT INTO "TeamMember" ("projectId", "userId", "hasAcceptedInvitation", "version") VALUES ('{PROJECT}', '{USER_A}', true, 1), ('{PROJECT}', '{USER_B}', false, 1)"#
        ),
        format!(
            r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug") VALUES ('{TEAM}', 1, '{PROJECT}', 'Ops', 'ops'), ('{ELSEWHERE_TEAM}', 1, '{ELSEWHERE}', 'Ops', 'ops-elsewhere')"#
        ),
        format!(
            r#"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color") VALUES ('{LABEL}', 1, '{PROJECT}', 'Public', 'public', '#00FF00')"#
        ),
        format!(
            r#"INSERT INTO "StatusPage" ("_id", "version", "projectId", "name", "slug") VALUES ('{PAGE}', 1, '{PROJECT}', 'Public', 'public'), ('{OTHER_PAGE}', 1, '{PROJECT}', 'Internal', 'internal')"#
        ),
        format!(
            r#"INSERT INTO "StatusPageLabel" ("statusPageId", "labelId") VALUES ('{PAGE}', '{LABEL}')"#
        ),
    ];
    for statement in statements {
        sqlx::query(sqlx::AssertSqlSafe(statement.as_str()))
            .execute(pool)
            .await?;
    }
    Ok(())
}

/// `USER_A` signed in to the project, or a key of it when `user` is `None`, holding `grants`.
fn holding(user: Option<&str>, grants: Vec<UserPermission>) -> InteractionProps {
    let mut props = match user {
        Some(user) => InteractionProps::for_user(user, Some(PROJECT)),
        None => InteractionProps::for_api_key(PROJECT, KEY, Some("Terraform")),
    };
    props.current_plan = Some(PlanType::Enterprise);
    props.user_tenant_access_permission.insert(
        PROJECT.to_string(),
        UserTenantAccessPermission {
            permissions: grants,
            is_sso_sign_in_awaited: false,
        },
    );
    props
}

/// The grants of one who writes templates, without any to read status pages.
fn template_writer() -> Vec<UserPermission> {
    [
        "CreateIncidentTemplate",
        "EditIncidentTemplate",
        "ReadIncidentTemplate",
    ]
    .into_iter()
    .map(UserPermission::allow)
    .collect()
}

/// One who writes templates and reads the status pages with `LABEL`.
fn reads_labelled_pages() -> InteractionProps {
    let mut read = UserPermission::allow("ReadProjectStatusPage");
    read.label_ids = vec![LABEL.to_string()];
    let mut grants = template_writer();
    grants.push(read);
    holding(Some(USER_A), grants)
}

/// OneUptime's own write, in the project.
fn root_in_project() -> InteractionProps {
    let mut props = InteractionProps::root();
    props.tenant_id = Some(PROJECT.to_string());
    props
}

/// A template named `name`, with `extra` columns.
fn template(name: &str, extra: Value) -> Value {
    let mut data = json!({"templateName": name, "templateDescription": name, "title": name});
    if let (Some(data), Value::Object(extra)) = (data.as_object_mut(), extra) {
        data.extend(extra);
    }
    data
}

/// Creates a template by `props` with `misc` beside it, answering it.
async fn create(
    service: &PgService,
    data: Value,
    misc: Value,
    props: InteractionProps,
) -> Result<PgRow, DbError> {
    let table = find_table("IncidentTemplate").ok_or_else(|| DbError::Database("no".into()))?;
    let mut create_by = CreateBy::new(row(data), props);
    create_by.misc_data_props = row(misc);
    Ok(service.create_with(table, create_by).await?.record)
}

/// Updates the template `id` by `props`, answering how many it wrote.
async fn update(
    service: &PgService,
    id: &str,
    data: Value,
    props: &InteractionProps,
) -> Result<u64, DbError> {
    let table = find_table("IncidentTemplate").ok_or_else(|| DbError::Database("no".into()))?;
    let id = Uuid::parse_str(id).map_err(|error| DbError::BadData(error.to_string()))?;
    service
        .update_one_by_id(table, id, row(data), None, props)
        .await
}

/// The id of `record`.
fn id(record: &PgRow) -> String {
    record["_id"].as_str().unwrap_or_default().to_string()
}

/// How many templates the project has.
async fn templates(pool: &PgPool) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar(r#"SELECT count(*) FROM "IncidentTemplate""#)
        .fetch_one(pool)
        .await
}

/// The template `id`'s scope flag and custom field settings, as stored.
async fn stored(pool: &PgPool, id: &str) -> Result<(bool, Option<Value>), sqlx::Error> {
    sqlx::query_as(
        r#"SELECT "isScopedToStatusPages", "customFieldSettings" FROM "IncidentTemplate" WHERE "_id" = $1::uuid"#,
    )
    .bind(id)
    .fetch_one(pool)
    .await
}

/// `IncidentTemplateService.onBeforeCreate` and `onCreateSuccess`: the owners a create picks
/// are asked about before the template is saved - refused, nothing is saved - and added once
/// it is, each once: a person who is not a member of the project, and a team of another
/// project, are skipped.
#[tokio::test]
async fn a_templates_owners_are_asked_about_before_it_is_saved_and_added_after() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(crate::common::database().await?);
    seed(&pool).await?;
    let service = service(&pool)?;
    let misc = json!({
        "ownerUsers": [USER_A, {"_type": "ObjectID", "value": USER_B}, USER_A],
        "ownerTeams": [TEAM, ELSEWHERE_TEAM],
    });
    let created = create(
        &service,
        template("Database", json!({})),
        misc,
        member(USER_A),
    )
    .await?;
    let template_id = id(&created);
    for (owner_table, owner_column, owner) in [
        ("IncidentTemplateOwnerUser", "userId", USER_A),
        ("IncidentTemplateOwnerTeam", "teamId", TEAM),
    ] {
        let sql = format!(
            r#"SELECT "{owner_column}"::text FROM "{owner_table}" WHERE "incidentTemplateId" = $1::uuid"#
        );
        let owners: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(&template_id)
            .fetch_all(&pool)
            .await?;
        assert_eq!(owners, [owner.to_string()], "{owner_table}");
    }

    let picked = json!({"ownerUsers": [USER_A]});
    let before = templates(&pool).await?;
    // One who may write templates but not add owners to them.
    let writer = holding(Some(USER_A), template_writer());
    assert_eq!(
        create(
            &service,
            template("Network", json!({})),
            picked.clone(),
            writer
        )
        .await
        .map(|_| ()),
        Err(DbError::NotAuthorized(
            "You do not have permission to create incident template user owners. Ask a Project Owner or Project Admin to give you one of these permissions: Project Owner, Project Admin, Project Member, Incident Admin, Incident Member, Create IncidentTemplate User Owner.".to_string()
        ))
    );
    // A key whose permission to add owners reaches only what it owns: it owns nothing it
    // creates.
    let mut add_owners =
        UserPermission::allow("CreateIncidentTemplateOwner").with_scope(PermissionScope::Owned);
    add_owners.team_id = Some(TEAM.to_string());
    let mut grants = template_writer();
    grants.push(add_owners);
    let key = holding(None, grants);
    assert_eq!(
        create(&service, template("Network", json!({})), picked, key)
            .await
            .map(|_| ()),
        Err(DbError::NotAuthorized(
            "Your access lets you add owners only to the Incident Templates you or your teams own."
                .to_string()
        ))
    );
    assert_eq!(templates(&pool).await?, before);
    Ok(())
}

/// `IncidentTemplateService.assertValidCustomFieldSettings`: settings are stored exactly as
/// sent, cleared by nothing, and refused - OneUptime's own writes too - unless they are
/// settings, on a create and on an update.
#[tokio::test]
async fn a_templates_custom_field_settings_are_stored_as_sent_or_refused() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(crate::common::database().await?);
    seed(&pool).await?;
    let service = service(&pool)?;
    let ada = member(USER_A);
    let settings = json!({"impact": "Required", "customer": "Default", "region": "Hidden"});
    let data = template("Breach", json!({"customFieldSettings": settings}));
    let created = create(&service, data, json!({}), ada.clone()).await?;
    let breach = id(&created);
    assert_eq!(stored(&pool, &breach).await?.1, Some(settings));

    let refused = "The setting for \"impact\" must be Required, Optional, Hidden or Default, but was sent \"required\".";
    let data = template(
        "Outage",
        json!({"customFieldSettings": {"impact": "required"}}),
    );
    assert_eq!(
        create(&service, data, json!({}), root_in_project())
            .await
            .map(|_| ()),
        Err(DbError::BadData(refused.to_string()))
    );
    let sent = json!({"customFieldSettings": {"Impact": "Required"}});
    assert_eq!(
        update(&service, &breach, sent, &ada).await,
        Err(DbError::BadData(
            "\"Impact\" is not an incident custom field's template variable key. Keys are lowercase letters and digits joined by single underscores, such as \"affected_location\"."
                .to_string()
        ))
    );
    let sent = json!({"customFieldSettings": "Required"});
    assert_eq!(
        update(&service, &breach, sent, &InteractionProps::root()).await,
        Err(DbError::BadData(
            "Custom Field Settings must be an object that maps each incident custom field's template variable key to Required, Optional, Hidden or Default, such as {\"impact\": \"Required\"}, but was sent \"Required\"."
                .to_string()
        ))
    );
    update(
        &service,
        &breach,
        json!({"customFieldSettings": null}),
        &ada,
    )
    .await?;
    assert_eq!(stored(&pool, &breach).await?.1, None);
    Ok(())
}

/// `IncidentTemplateService`'s scope flag: a template is limited to status pages when its list
/// names some, whatever the write said of the flag; an update that writes no list leaves the
/// flag as it is.
#[tokio::test]
async fn a_template_is_limited_to_status_pages_by_its_list_alone() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(crate::common::database().await?);
    seed(&pool).await?;
    let service = service(&pool)?;
    let ada = member(USER_A);
    let scoped = template(
        "Public",
        json!({"statusPages": [{"_id": PAGE}], "isScopedToStatusPages": false}),
    );
    let scoped = id(&create(&service, scoped, json!({}), ada.clone()).await?);
    assert!(stored(&pool, &scoped).await?.0);
    let unscoped = template("Internal", json!({"isScopedToStatusPages": true}));
    let unscoped = id(&create(&service, unscoped, json!({}), ada.clone()).await?);
    assert!(!stored(&pool, &unscoped).await?.0);

    let sent = json!({"isScopedToStatusPages": true, "title": "Internal only"});
    update(&service, &unscoped, sent, &ada).await?;
    assert!(!stored(&pool, &unscoped).await?.0);
    update(&service, &unscoped, json!({"statusPages": [PAGE]}), &ada).await?;
    assert!(stored(&pool, &unscoped).await?.0);
    let sent = json!({"statusPages": [], "isScopedToStatusPages": true});
    update(&service, &scoped, sent, &ada).await?;
    assert!(!stored(&pool, &scoped).await?.0);
    Ok(())
}

/// `StatusPageReadAccess.assertCallerCanPickStatusPages`, from `IncidentTemplateService`: the
/// status pages a template is created with, and the ones an update adds to it, are ones its
/// writer can read; the pages it holds already are not asked about, and OneUptime picks any. A
/// writer who reads the status pages of some labels and adds another is refused before the hooks,
/// like a page that does not exist, as every record a write names that its writer may not read is
/// (Node's `checkNamedLists`); one who reads no status page is told why by the hook.
#[tokio::test]
async fn a_templates_status_pages_are_ones_its_writer_can_read() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(crate::common::database().await?);
    seed(&pool).await?;
    let service = service(&pool)?;
    let labelled = reads_labelled_pages();
    let unreadable = DbError::NotAuthorized(unreadable_status_pages_message("incident template"));
    let not_theirs = DbError::BadData(format!(
        "This incident template references records that are not in this project: Status Pages \"{OTHER_PAGE}\". Please pick values from this project and try again."
    ));

    let readable = template("Public", json!({"statusPages": [PAGE]}));
    let public = id(&create(&service, readable, json!({}), labelled.clone()).await?);
    let before = templates(&pool).await?;
    let data = template("Both", json!({"statusPages": [PAGE, OTHER_PAGE]}));
    assert_eq!(
        create(&service, data, json!({}), labelled.clone())
            .await
            .map(|_| ()),
        Err(not_theirs.clone())
    );
    // One who may read no status page reads none of them.
    let blind = holding(Some(USER_A), template_writer());
    let data = template("Public again", json!({"statusPages": [PAGE]}));
    assert_eq!(
        create(&service, data, json!({}), blind.clone())
            .await
            .map(|_| ()),
        Err(unreadable.clone())
    );
    assert_eq!(templates(&pool).await?, before);
    let internal = template("Internal", json!({"statusPages": [OTHER_PAGE]}));
    let internal = id(&create(&service, internal, json!({}), root_in_project()).await?);

    // The page it holds already is not asked about; the one added is.
    let sent = json!({"statusPages": [OTHER_PAGE, PAGE]});
    assert_eq!(update(&service, &internal, sent, &labelled).await, Ok(1));
    let sent = json!({"statusPages": [PAGE, OTHER_PAGE]});
    assert_eq!(
        update(&service, &public, sent, &labelled).await,
        Err(not_theirs.clone())
    );
    let sent = json!({"statusPages": [OTHER_PAGE]});
    assert_eq!(
        update(&service, &public, sent, &blind).await,
        Err(unreadable.clone())
    );
    // Also where the one added is sent by itself.
    let table = find_table("IncidentTemplate").ok_or("IncidentTemplate")?;
    for (writer, refusal) in [(&labelled, not_theirs), (&blind, unreadable)] {
        let added = ListChange {
            add: vec![Uuid::parse_str(OTHER_PAGE)?],
            remove: Vec::new(),
        };
        let added = ListChanges::from([("statusPages".to_string(), added)]);
        let id = Uuid::parse_str(&public)?;
        let refused = service
            .update_one_by_id(table, id, row(json!({})), Some(added), writer)
            .await;
        assert_eq!(refused, Err(refusal));
    }
    // Taking pages away asks nothing.
    let sent = json!({"statusPages": [PAGE]});
    assert_eq!(update(&service, &internal, sent, &blind).await, Ok(1));
    let pages: Vec<String> = sqlx::query_scalar(
        r#"SELECT "statusPageId"::text FROM "IncidentTemplateStatusPage" WHERE "incidentTemplateId" = $1::uuid"#,
    )
    .bind(&public)
    .fetch_all(&pool)
    .await?;
    assert_eq!(pages, [PAGE.to_string()]);
    Ok(())
}
