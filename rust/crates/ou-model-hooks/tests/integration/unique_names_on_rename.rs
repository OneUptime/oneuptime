//! Live PostgreSQL tests, through `PgService`, of the names a label and an incident custom field
//! hold unique in their project, refused in their own words as Node's services refused them
//! (#15149):
//! - a label (`LabelService`, `UniqueNameInProject`): names that differ only in white space or
//!   case are one; a create or a rename onto a taken name is refused with "There is already a
//!   label called ...", onto an archived label's name with where to unarchive it, and several
//!   labels renamed to one name at once are refused; a label saved with its own name - or a
//!   change of its case - is never refused;
//! - an incident custom field (`IncidentCustomFieldService.prepareRename`): a rename touches one
//!   field, onto a name no other field of the project has, whatever the case;
//! - a team, an on-call policy and an on-call schedule, which are picked by their name alone, a
//!   status page, and the domain of a status page or a dashboard (#16936).

use ou_db_pg::{
    DbError, InteractionProps, PgHookRegistry, PgRow, PgService, PgServiceConfig, SqlxPgExecutor,
    TakenBy, UpdateBy, UserPermission, UserTenantAccessPermission,
};
use ou_model_hooks::{register_model_hooks, ModelHookDeps};
use ou_schema_ir::{find_pg_table, PgTableDescriptor};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const PROJECT: &str = "b1111111-1111-4111-8111-111111111111";
const USER: &str = "b2222222-2222-4222-8222-222222222222";

fn table(name: &str) -> Result<&'static PgTableDescriptor, String> {
    find_pg_table(name).ok_or_else(|| format!("missing table descriptor: {name}"))
}

fn row(v: Value) -> PgRow {
    v.as_object().cloned().unwrap_or_default()
}

fn owner() -> InteractionProps {
    let mut props = InteractionProps::for_user(USER, Some(PROJECT));
    let mut tenants = HashMap::new();
    tenants.insert(
        PROJECT.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
    );
    props.user_tenant_access_permission = tenants;
    props
}

async fn setup_service(pool: &PgPool) -> Result<PgService, Box<dyn std::error::Error>> {
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "INSERT INTO \"Project\" (_id, version, name, slug) VALUES ('{PROJECT}', 1, 'NamesCo', 'namesco')"
    )))
    .execute(pool)
    .await?;
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "INSERT INTO \"User\" (_id, version, name, email, slug) VALUES ('{USER}', 1, 'Ada', 'ada@example.com', 'ada')"
    )))
    .execute(pool)
    .await?;
    let mut hooks = PgHookRegistry::new();
    let deps = ModelHookDeps::new().with_postgres(pool.clone());
    register_model_hooks(&mut hooks, &deps)?;
    Ok(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    ))
}

async fn create(
    service: &PgService,
    tbl: &'static PgTableDescriptor,
    data: Value,
) -> Result<Uuid, Box<dyn std::error::Error>> {
    let created = service.create(tbl, row(data), &owner(), vec![]).await?;
    let id = created
        .record
        .get("_id")
        .and_then(Value::as_str)
        .ok_or("missing _id")?;
    Ok(Uuid::parse_str(id)?)
}

async fn rename(
    service: &PgService,
    tbl: &'static PgTableDescriptor,
    id: Uuid,
    data: Value,
) -> Result<u64, DbError> {
    service
        .update_by(tbl, UpdateBy::by_id(id, row(data), owner()))
        .await
}

async fn name_of(pool: &PgPool, tbl: &str, id: Uuid) -> Result<String, sqlx::Error> {
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT \"name\" FROM \"{tbl}\" WHERE \"_id\" = $1"
    )))
    .bind(id)
    .fetch_one(pool)
    .await
}

/// Who a refusal says holds the name (#15074).
fn holder_of(result: &Result<u64, DbError>) -> Option<TakenBy> {
    match result {
        Err(DbError::NameTaken { taken_by, .. } | DbError::ValueTaken { taken_by, .. }) => {
            taken_by.as_deref().cloned()
        }
        _ => None,
    }
}

fn refused_with(result: Result<u64, DbError>) -> String {
    match result {
        Err(DbError::NameTaken { message, .. } | DbError::BadData(message)) => message,
        other => format!("not refused: {other:?}"),
    }
}

#[tokio::test]
async fn a_labels_name_is_held_unique_in_its_project_in_its_own_words() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = setup_service(&pool).await?;
    let labels = table("Label")?;
    let production = create(
        &service,
        labels,
        json!({ "projectId": PROJECT, "name": "Production", "color": "#112233" }),
    )
    .await?;
    let staging = create(
        &service,
        labels,
        json!({ "projectId": PROJECT, "name": "Staging", "color": "#223344" }),
    )
    .await?;
    let old = create(
        &service,
        labels,
        json!({ "projectId": PROJECT, "name": "Old West", "color": "#334455" }),
    )
    .await?;
    rename(&service, labels, old, json!({ "isArchived": true })).await?;

    // A create onto a taken name, whatever its white space and case, in the label's words.
    let taken = service
        .create(
            labels,
            row(json!({ "projectId": PROJECT, "name": "  production ", "color": "#445566" })),
            &owner(),
            vec![],
        )
        .await;
    match taken {
        Err(DbError::NameTaken { message, .. }) => assert_eq!(
            message,
            "There is already a label called production in this project. Pick another name."
        ),
        other => return Err(format!("not refused: {other:?}").into()),
    }

    // An archived label's name, asked for by a person or by OneUptime itself: where to unarchive it.
    for props in [owner(), InteractionProps::root()] {
        let again = json!({ "projectId": PROJECT, "name": "old west", "color": "#445566" });
        let taken = service.create(labels, row(again), &props, vec![]).await;
        match taken {
            Err(DbError::NameTaken { message, .. }) => assert_eq!(
                message,
                "An archived label is already called \"old west\". Unarchive it in Project Settings > Labels, or choose another name."
            ),
            other => return Err(format!("not refused: {other:?}").into()),
        }
    }

    // A rename onto another label's name is refused in the label's words, naming the label
    // that has it (#15074).
    let onto_taken = rename(&service, labels, staging, json!({ "name": "PRODUCTION" })).await;
    assert_eq!(
        holder_of(&onto_taken),
        Some(TakenBy {
            is_archived: false,
            id: Some(production.to_string())
        })
    );
    assert_eq!(
        refused_with(onto_taken),
        "There is already a label called PRODUCTION in this project. Pick another name."
    );
    // Onto an archived label's name: where to unarchive it, and the code that says only an
    // archived label has it.
    let onto_archived = rename(&service, labels, staging, json!({ "name": "old  west" })).await;
    assert_eq!(
        holder_of(&onto_archived),
        Some(TakenBy {
            is_archived: true,
            id: Some(old.to_string())
        })
    );
    assert_eq!(
        refused_with(onto_archived),
        "An archived label is already called \"old west\". Unarchive it in Project Settings > Labels, or choose another name."
    );
    assert_eq!(name_of(&pool, "Label", staging).await?, "Staging");

    // Saved with its own name, or a change of its case alone: never refused.
    assert_eq!(
        rename(
            &service,
            labels,
            production,
            json!({ "name": "Production", "color": "#000000" })
        )
        .await?,
        1
    );
    assert_eq!(
        rename(
            &service,
            labels,
            production,
            json!({ "name": "PRODUCTION" })
        )
        .await?,
        1
    );
    assert_eq!(name_of(&pool, "Label", production).await?, "PRODUCTION");

    // Several labels renamed to one name at once.
    let together = service
        .update_by(
            labels,
            UpdateBy::new(
                Map::from_iter([("projectId".to_string(), json!(PROJECT))]),
                row(json!({ "name": "Together" })),
                owner(),
            ),
        )
        .await;
    assert_eq!(
        refused_with(together),
        "Several labels cannot be given one name. Rename one label at a time."
    );

    // A free name is taken.
    assert_eq!(
        rename(
            &service,
            labels,
            staging,
            json!({ "name": "Pre-production" })
        )
        .await?,
        1
    );
    Ok(())
}

#[tokio::test]
async fn an_incident_custom_field_is_renamed_alone_onto_a_free_name() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = setup_service(&pool).await?;
    let fields = table("IncidentCustomField")?;
    let customer = create(
        &service,
        fields,
        json!({ "projectId": PROJECT, "name": "Customer", "customFieldType": "Text" }),
    )
    .await?;
    let region = create(
        &service,
        fields,
        json!({ "projectId": PROJECT, "name": "Region", "customFieldType": "Text" }),
    )
    .await?;

    // Onto another field's name, whatever the case, naming the field that has it (#15074).
    let onto_taken = rename(&service, fields, region, json!({ "name": "customer" })).await;
    assert_eq!(
        holder_of(&onto_taken),
        Some(TakenBy {
            is_archived: false,
            id: Some(customer.to_string())
        })
    );
    assert_eq!(
        refused_with(onto_taken),
        "Another incident custom field already has this name. Choose a different name."
    );
    assert_eq!(
        name_of(&pool, "IncidentCustomField", region).await?,
        "Region"
    );

    // Saved with its own name: never refused.
    assert_eq!(
        rename(
            &service,
            fields,
            customer,
            json!({ "name": "Customer", "description": "Who it is for" })
        )
        .await?,
        1
    );

    // One update renaming several fields.
    let together = service
        .update_by(
            fields,
            UpdateBy::new(
                Map::from_iter([("projectId".to_string(), json!(PROJECT))]),
                row(json!({ "name": "Shared" })),
                owner(),
            ),
        )
        .await;
    assert_eq!(
        refused_with(together),
        "Incident custom fields can only be renamed one at a time. Update a single field to change its name."
    );

    // A free name is taken.
    assert_eq!(
        rename(&service, fields, region, json!({ "name": "Area" })).await?,
        1
    );
    assert_eq!(name_of(&pool, "IncidentCustomField", region).await?, "Area");
    Ok(())
}

/// Custom role names are unique in their project regardless of case or inner spacing, refused in
/// `CustomRoleService`'s own words with the role that holds the name (#15810).
#[tokio::test]
async fn a_custom_role_name_is_unique_in_its_project_with_holder() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = setup_service(&pool).await?;
    let roles = table("CustomRole")?;

    let responder = create(
        &service,
        roles,
        json!({ "projectId": PROJECT, "name": "  Incident   Responder  " }),
    )
    .await?;
    assert_eq!(
        name_of(&pool, "CustomRole", responder).await?,
        "Incident Responder"
    );

    // Create clash: different case and inner spacing normalize to the same key.
    let dup_create = service
        .create(
            roles,
            row(json!({ "projectId": PROJECT, "name": "incident  responder" })),
            &owner(),
            vec![],
        )
        .await;
    match dup_create {
        Err(DbError::NameTaken {
            message, taken_by, ..
        }) => {
            assert_eq!(
                message,
                "There is already a role called incident responder in this project. Pick another name."
            );
            assert_eq!(
                taken_by.as_deref(),
                Some(&TakenBy {
                    is_archived: false,
                    id: Some(responder.to_string()),
                })
            );
        }
        other => return Err(format!("expected NameTaken on create, got {other:?}").into()),
    }

    // A caller with project-wide Edit Team Permissions may create and read CustomRole, so they
    // also see the refusal with the holder's id; someone who cannot read CustomRole gets id: None.
    let mut team_perm_editor = InteractionProps::for_user(USER, Some(PROJECT));
    team_perm_editor.user_tenant_access_permission.insert(
        PROJECT.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("EditProjectTeamPermissions")],
            is_sso_sign_in_awaited: false,
        },
    );
    let editor_dup = service
        .create(
            roles,
            row(json!({ "projectId": PROJECT, "name": "Incident Responder" })),
            &team_perm_editor,
            vec![],
        )
        .await;
    match editor_dup {
        Err(DbError::NameTaken {
            message, taken_by, ..
        }) => {
            assert_eq!(
                message,
                "There is already a role called Incident Responder in this project. Pick another name."
            );
            assert_eq!(
                taken_by.as_deref(),
                Some(&TakenBy {
                    is_archived: false,
                    id: Some(responder.to_string()),
                })
            );
        }
        other => return Err(format!("expected NameTaken with holder id, got {other:?}").into()),
    }
    let no_read = InteractionProps::for_user(USER, Some(PROJECT));
    assert_eq!(
        service
            .taken_by(roles, Some(&responder.to_string()), false, &no_read)
            .await,
        TakenBy {
            is_archived: false,
            id: None,
        }
    );

    // Built-in role names and blank names are refused in CustomRoleService's words.
    let built_in = service
        .create(
            roles,
            row(json!({ "projectId": PROJECT, "name": "  project   admin " })),
            &owner(),
            vec![],
        )
        .await;
    assert_eq!(
        built_in.err().map(|e| e.to_string()).as_deref(),
        Some("Project Admin is a built-in role. Pick another name for your role.")
    );
    let blank = service
        .create(
            roles,
            row(json!({ "projectId": PROJECT, "name": "   " })),
            &owner(),
            vec![],
        )
        .await;
    assert_eq!(
        blank.err().map(|e| e.to_string()).as_deref(),
        Some("Give the role a name.")
    );

    // Rename onto another role's name is refused with the holder; renaming self is allowed.
    let commander = create(
        &service,
        roles,
        json!({ "projectId": PROJECT, "name": "Incident Commander" }),
    )
    .await?;
    let onto_taken = rename(
        &service,
        roles,
        commander,
        json!({ "name": "INCIDENT   RESPONDER" }),
    )
    .await;
    assert_eq!(
        holder_of(&onto_taken),
        Some(TakenBy {
            is_archived: false,
            id: Some(responder.to_string()),
        })
    );
    assert_eq!(
        refused_with(onto_taken),
        "There is already a role called INCIDENT RESPONDER in this project. Pick another name."
    );
    assert_eq!(
        name_of(&pool, "CustomRole", commander).await?,
        "Incident Commander"
    );

    // Renaming a role to its own name (with different case/spacing) is permitted and normalized.
    assert_eq!(
        rename(
            &service,
            roles,
            commander,
            json!({ "name": "  incident   commander  " })
        )
        .await?,
        1
    );
    assert_eq!(
        name_of(&pool, "CustomRole", commander).await?,
        "incident commander"
    );

    // Renaming several roles to one name in one update is refused.
    let together = service
        .update_by(
            roles,
            UpdateBy::new(
                Map::from_iter([("projectId".to_string(), json!(PROJECT))]),
                row(json!({ "name": "Shared Role" })),
                owner(),
            ),
        )
        .await;
    assert_eq!(
        refused_with(together),
        "Rename one role at a time: two roles can't have the same name."
    );

    Ok(())
}

/// Custom notification channel names are unique across the server regardless of case, refused in
/// `CustomNotificationChannelService`'s own words with the channel that holds the name (#15810).
#[tokio::test]
async fn a_custom_notification_channel_name_is_unique_with_holder() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = setup_service(&pool).await?;
    let channels = table("CustomNotificationChannel")?;
    let mut admin = InteractionProps::for_user(USER, None::<&str>);
    admin.is_master_admin = true;

    let created_a = service
        .create(
            channels,
            row(json!({
                "name": "  Pager Bridge  ",
                "webhookUrl": "https://hooks.example.test/a",
            })),
            &admin,
            vec![],
        )
        .await?;
    let a_id = created_a
        .record
        .get("_id")
        .and_then(Value::as_str)
        .ok_or("missing channel _id")?
        .to_string();
    let a_uuid = Uuid::parse_str(&a_id)?;
    assert_eq!(
        name_of(&pool, "CustomNotificationChannel", a_uuid).await?,
        "Pager Bridge"
    );

    // Create clash: case-insensitive, trimmed, naming the holder.
    let dup_create = service
        .create(
            channels,
            row(json!({
                "name": "  pager bridge ",
                "webhookUrl": "https://hooks.example.test/b",
            })),
            &admin,
            vec![],
        )
        .await;
    match dup_create {
        Err(DbError::NameTaken {
            message, taken_by, ..
        }) => {
            assert_eq!(
                message,
                "A custom channel named pager bridge already exists. Give this one another name, so people can tell them apart."
            );
            assert_eq!(
                taken_by.as_deref(),
                Some(&TakenBy {
                    is_archived: false,
                    id: Some(a_id.clone()),
                })
            );
        }
        other => return Err(format!("expected NameTaken on create, got {other:?}").into()),
    }

    // Blank name is refused.
    let blank = service
        .create(
            channels,
            row(json!({
                "name": "   ",
                "webhookUrl": "https://hooks.example.test/c",
            })),
            &admin,
            vec![],
        )
        .await;
    assert_eq!(
        blank.err().map(|e| e.to_string()).as_deref(),
        Some(
            "A name is required: it is what people see in their notification methods and on-call rules."
        )
    );

    // Create a second channel, then attempt to rename it onto the first channel's name.
    let created_b = service
        .create(
            channels,
            row(json!({
                "name": "Radio Dispatch",
                "webhookUrl": "https://hooks.example.test/b",
            })),
            &admin,
            vec![],
        )
        .await?;
    let b_uuid = Uuid::parse_str(
        created_b
            .record
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("missing b _id")?,
    )?;

    let onto_taken = service
        .update_by(
            channels,
            UpdateBy::by_id(
                b_uuid,
                row(json!({ "name": "PAGER BRIDGE" })),
                admin.clone(),
            ),
        )
        .await;
    assert_eq!(
        holder_of(&onto_taken),
        Some(TakenBy {
            is_archived: false,
            id: Some(a_id),
        })
    );
    assert_eq!(
        refused_with(onto_taken),
        "A custom channel named PAGER BRIDGE already exists. Give this one another name, so people can tell them apart."
    );
    assert_eq!(
        name_of(&pool, "CustomNotificationChannel", b_uuid).await?,
        "Radio Dispatch"
    );

    // Renaming a channel to its own name in another case is allowed.
    assert_eq!(
        service
            .update_by(
                channels,
                UpdateBy::by_id(
                    b_uuid,
                    row(json!({ "name": "  radio dispatch  " })),
                    admin.clone()
                ),
            )
            .await?,
        1
    );
    assert_eq!(
        name_of(&pool, "CustomNotificationChannel", b_uuid).await?,
        "radio dispatch"
    );

    // A root caller who writes a duplicate channel name sees the refusal with holder id.
    // A non-master-admin caller cannot read CustomNotificationChannel, so taken_by.id is None
    // if reached (verified via PgService::taken_by directly).
    let hidden_holder = service
        .taken_by(channels, Some(&b_uuid.to_string()), false, &owner())
        .await;
    assert_eq!(
        hidden_holder,
        TakenBy {
            is_archived: false,
            id: None,
        }
    );

    Ok(())
}

/// A kind picked by its name alone, and its sentences: a name taken, a name only an archived
/// one has, several renamed at once.
struct PickedByName {
    table: &'static str,
    taken: fn(&str) -> String,
    renamed_together: &'static str,
}

const PICKED_BY_NAME: [PickedByName; 3] = [
    PickedByName {
        table: "Team",
        taken: |name| {
            format!("There is already a team called {name} in this project. Pick another name.")
        },
        renamed_together: "Several teams cannot be given one name. Rename one team at a time.",
    },
    PickedByName {
        table: "OnCallDutyPolicy",
        taken: |name| {
            format!("There is already an on-call policy called {name} in this project. Pick another name.")
        },
        renamed_together:
            "Several on-call policies cannot be given one name. Rename one policy at a time.",
    },
    PickedByName {
        table: "OnCallDutyPolicySchedule",
        taken: |name| {
            format!("There is already an on-call schedule called {name} in this project. Pick another name.")
        },
        renamed_together:
            "Several on-call schedules cannot be given one name. Rename one schedule at a time.",
    },
];

#[tokio::test]
async fn a_team_a_policy_and_a_schedule_are_one_of_their_name_in_their_project() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = setup_service(&pool).await?;
    for kind in PICKED_BY_NAME {
        let tbl = table(kind.table)?;
        let named = |name: &str| json!({ "projectId": PROJECT, "name": name });
        let create_as = |name: &str, props: InteractionProps| {
            let data = row(named(name));
            let service = &service;
            async move {
                let created = service.create(tbl, data, &props, vec![]).await?;
                Ok::<_, DbError>(u64::from(!created.record.is_empty()))
            }
        };
        let night = create(&service, tbl, named("Night  Shift")).await?;
        let day = create(&service, tbl, named("Day shift")).await?;
        let holder = Some(TakenBy {
            is_archived: false,
            id: Some(night.to_string()),
        });

        // A second one, and a rename onto the name, whatever its case and white space.
        let second = create_as(" night\u{a0}SHIFT ", owner()).await;
        assert_eq!(holder_of(&second), holder, "{}", kind.table);
        assert_eq!(refused_with(second), (kind.taken)("night SHIFT"));
        let renamed = rename(&service, tbl, day, json!({ "name": "NIGHT shift" })).await;
        assert_eq!(holder_of(&renamed), holder, "{}", kind.table);
        assert_eq!(refused_with(renamed), (kind.taken)("NIGHT shift"));
        assert_eq!(name_of(&pool, kind.table, day).await?, "Day shift");

        // Several renamed at once would be alike the moment it was done.
        let together = service
            .update_by(
                tbl,
                UpdateBy::new(
                    Map::from_iter([("projectId".to_string(), json!(PROJECT))]),
                    row(json!({ "name": "Together" })),
                    owner(),
                ),
            )
            .await;
        assert_eq!(refused_with(together), kind.renamed_together);

        // OneUptime's own writes are trusted. The two that share a name now, as those made while
        // nothing checked it do, are each saved with it, and renamed apart.
        assert_eq!(create_as("Night Shift", InteractionProps::root()).await?, 1);
        let edited = json!({ "name": "Night shift", "description": "At night" });
        assert_eq!(rename(&service, tbl, night, edited).await?, 1);
        assert_eq!(
            refused_with(rename(&service, tbl, day, json!({ "name": "Night Shift" })).await),
            (kind.taken)("Night Shift")
        );
        assert_eq!(
            rename(&service, tbl, night, json!({ "name": "Nights" })).await?,
            1
        );
    }
    Ok(())
}

#[tokio::test]
async fn an_archived_policy_or_status_page_keeps_its_name() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = setup_service(&pool).await?;
    let archived_policy = "There is already an archived on-call policy called old in this project. Unarchive it from On-Call > Advanced > Archived Policies, or pick another name.";
    let archived_page = "Status Page with the same name already exists, and it is archived. Unarchive it, or choose another name.";
    for (name, words) in [
        ("OnCallDutyPolicy", archived_policy),
        ("StatusPage", archived_page),
    ] {
        let tbl = table(name)?;
        let named = |name: &str| json!({ "projectId": PROJECT, "name": name });
        let old = create(&service, tbl, named("Old")).await?;
        rename(&service, tbl, old, json!({ "isArchived": true })).await?;
        let other = create(&service, tbl, named("Other")).await?;
        let holder = Some(TakenBy {
            is_archived: true,
            id: Some(old.to_string()),
        });
        let onto = rename(&service, tbl, other, json!({ "name": "old" })).await;
        assert_eq!(holder_of(&onto), holder, "{name}");
        assert_eq!(refused_with(onto), words);
        let second = service
            .create(tbl, row(named("old")), &owner(), vec![])
            .await
            .map(|_| 1);
        assert_eq!(holder_of(&second), holder, "{name}");
        assert_eq!(refused_with(second), words);
    }
    Ok(())
}

#[tokio::test]
async fn a_status_page_and_the_domain_of_a_page_are_one_of_their_kind() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = setup_service(&pool).await?;
    let pages = table("StatusPage")?;
    let public = create(
        &service,
        pages,
        json!({ "projectId": PROJECT, "name": "Public" }),
    )
    .await?;
    let internal = create(
        &service,
        pages,
        json!({ "projectId": PROJECT, "name": "Internal" }),
    )
    .await?;
    let holder = Some(TakenBy {
        is_archived: false,
        id: Some(public.to_string()),
    });
    let onto = rename(&service, pages, internal, json!({ "name": "public" })).await;
    assert_eq!(holder_of(&onto), holder);
    assert_eq!(
        refused_with(onto),
        "Status Page with the same name already exists."
    );
    let second = service
        .create(
            pages,
            row(json!({ "projectId": PROJECT, "name": " PUBLIC " })),
            &owner(),
            vec![],
        )
        .await
        .map(|_| 1);
    assert_eq!(holder_of(&second), holder);

    let domain = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Domain" (_id, version, "projectId", domain, slug, "isVerified", "domainVerificationText") VALUES ($1, 1, $2::uuid, 'example.org', 'example-org', true, 'token')"#,
    )
    .bind(domain)
    .bind(PROJECT)
    .execute(&pool)
    .await?;
    let dashboards = table("Dashboard")?;
    let wall = json!({ "projectId": PROJECT, "name": "Wall" });
    let wall = create(&service, dashboards, wall).await?;
    let floor = json!({ "projectId": PROJECT, "name": "Floor" });
    let floor = create(&service, dashboards, floor).await?;
    let taken = |on: &'static str, parent: &'static str, id: Uuid, subdomain: &'static str| {
        let service = &service;
        async move {
            let data = json!({ "projectId": PROJECT, parent: id, "domainId": domain, "subdomain": subdomain });
            let made = service
                .create(table(on)?, row(data), &owner(), vec![])
                .await;
            Ok::<_, String>(match made {
                Ok(_) => None,
                Err(DbError::ValueTaken { message, field, .. }) => Some((message, field)),
                Err(other) => return Err(format!("{other:?}")),
            })
        }
    };
    let field = Some("fullDomain".to_string());

    // One domain is on one status page of the project, and on one dashboard.
    let (page_domain, wall_domain) = ("StatusPageDomain", "DashboardDomain");
    assert_eq!(
        taken(page_domain, "statusPageId", public, "status").await?,
        None
    );
    assert_eq!(
        taken(page_domain, "statusPageId", internal, "Status").await?,
        Some((
            "Status Page Domain with the same fullDomain already exists.".to_string(),
            field.clone()
        ))
    );
    assert_eq!(taken(wall_domain, "dashboardId", wall, "wall").await?, None);
    assert_eq!(
        taken(wall_domain, "dashboardId", floor, "wall").await?,
        Some((
            "Dashboard Domain with the same fullDomain already exists.".to_string(),
            field.clone()
        ))
    );
    // Nor on a dashboard when a status page has it, with the code of a taken value.
    assert_eq!(
        taken(wall_domain, "dashboardId", floor, "status").await?,
        Some((
            "status.example.org is already in use: a domain can show only one status page, dashboard or form. Choose another subdomain, or remove status.example.org where it is used first.".to_string(),
            field
        ))
    );
    Ok(())
}
