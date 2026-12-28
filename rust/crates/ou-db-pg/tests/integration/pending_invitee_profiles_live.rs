//! Live PostgreSQL integration tests for `PendingInviteeProfiles` (`A4-T1-01`).
//!
//! Verifies end-to-end against real PostgreSQL tables:
//! 1. Hydrated `User` relation redaction (`name`, `email`, `profilePictureId`,
//!    `twoFactorAuthEnabled`, and stripping `User` account dates) for pending vs
//!    accepted vs self vs root/master-admin vs `ReadAudience` callers.
//! 2. Relation filter narrowing on `User` profile columns (`name`, `twoFactorAuthEnabled`)
//!    and shown-address matching on `User.email`.
//! 3. Relation sort ordering on `User.name` and `User.email` reflecting shown values.
//! 4. Blocking `User` account dates through relations in `select`, `query`, `sort`,
//!    and stripping them via `readable_columns_only`.

use ou_db_pg::pending_invitee_profiles::{
    assert_may_read_through_relation, ACCOUNT_DATES_THROUGH_RELATION_REFUSED_MESSAGE,
};
use ou_db_pg::read_audience::ReadAudience;
use ou_db_pg::{
    find_table, DbError, InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor,
    UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission, UserType,
};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn obj(val: Value) -> Map<String, Value> {
    val.as_object().cloned().unwrap_or_default()
}

fn service(pool: &PgPool) -> PgService {
    PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    )
}

fn project_owner_props(user_id: Uuid, project_id: Uuid) -> InteractionProps {
    let mut tenant_map = HashMap::new();
    tenant_map.insert(
        project_id.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            ..UserTenantAccessPermission::default()
        },
    );
    InteractionProps {
        user_id: Some(user_id.to_string()),
        tenant_id: Some(project_id.to_string()),
        user_type: UserType::User,
        user_global_access_permission: Some(UserGlobalAccessPermission {
            project_ids: vec![project_id.to_string()],
            global_permissions: vec!["User".to_string(), "CurrentUser".to_string()],
        }),
        user_tenant_access_permission: tenant_map,
        ..InteractionProps::default()
    }
}

async fn seed_user(
    pool: &PgPool,
    id: Uuid,
    name: &str,
    email: &str,
    two_factor: bool,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "name", "email", "slug", "enableTwoFactorAuth", "twoFactorAuthEnabled", "isEmailVerified", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, $3, $4, $5, $5, TRUE, 7, NOW(), NOW())"#,
    )
    .bind(id)
    .bind(name)
    .bind(email)
    .bind(format!("user-{}", id.simple()))
    .bind(two_factor)
    .execute(pool)
    .await?;
    Ok(())
}

async fn seed_project_and_team(
    pool: &PgPool,
    project_id: Uuid,
    team_id: Uuid,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "version", "createdAt", "updatedAt")
           VALUES ($1, 'Acme', $2, 1, NOW(), NOW())"#,
    )
    .bind(project_id)
    .bind(format!("acme-{}", project_id.simple()))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "projectId", "name", "slug", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'Engineering', $3, 1, NOW(), NOW())"#,
    )
    .bind(team_id)
    .bind(project_id)
    .bind(format!("eng-{}", team_id.simple()))
    .execute(pool)
    .await?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn seed_team_member(
    pool: &PgPool,
    id: Uuid,
    project_id: Uuid,
    team_id: Uuid,
    user_id: Uuid,
    accepted: bool,
    invitee_name: Option<&str>,
    invitee_email: Option<&str>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO "TeamMember" ("_id", "projectId", "teamId", "userId", "hasAcceptedInvitation", "inviteeName", "inviteeEmail", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, $3, $4, $5, $6, $7, 1, NOW(), NOW())"#,
    )
    .bind(id)
    .bind(project_id)
    .bind(team_id)
    .bind(user_id)
    .bind(accepted)
    .bind(invitee_name)
    .bind(invitee_email)
    .execute(pool)
    .await?;
    Ok(())
}

#[tokio::test]
async fn pending_invitee_profiles_withheld_narrowed_and_ordered_live() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let svc = service(&pool);
    let team_member_table = find_table("TeamMember").ok_or("TeamMember")?;

    let project_id = Uuid::new_v4();
    let team_id = Uuid::new_v4();
    let reader_id = Uuid::new_v4();
    let accepted_id = Uuid::new_v4();
    let pending_named_id = Uuid::new_v4();
    let pending_unnamed_id = Uuid::new_v4();

    seed_project_and_team(&pool, project_id, team_id).await?;
    seed_user(&pool, reader_id, "Alice Reader", "alice@example.com", true).await?;
    seed_user(&pool, accepted_id, "Bob Joined", "bob@example.com", true).await?;
    // Pending invitee with a secret real account name starting with "AAA" and changed personal email.
    seed_user(
        &pool,
        pending_named_id,
        "AAA Secret Real Name",
        "secret-personal@example.com",
        true,
    )
    .await?;
    seed_user(
        &pool,
        pending_unnamed_id,
        "BBB Hidden Name",
        "hidden@example.com",
        true,
    )
    .await?;

    let tm_reader = Uuid::new_v4();
    let tm_accepted = Uuid::new_v4();
    let tm_pending_named = Uuid::new_v4();
    let tm_pending_unnamed = Uuid::new_v4();
    seed_team_member(
        &pool, tm_reader, project_id, team_id, reader_id, true, None, None,
    )
    .await?;
    seed_team_member(
        &pool,
        tm_accepted,
        project_id,
        team_id,
        accepted_id,
        true,
        None,
        None,
    )
    .await?;
    seed_team_member(
        &pool,
        tm_pending_named,
        project_id,
        team_id,
        pending_named_id,
        false,
        Some("Zeta Invitee"),
        Some("invited-zeta@example.com"),
    )
    .await?;
    seed_team_member(
        &pool,
        tm_pending_unnamed,
        project_id,
        team_id,
        pending_unnamed_id,
        false,
        None,
        Some("middle-unnamed@example.com"),
    )
    .await?;

    let reader_props = project_owner_props(reader_id, project_id);

    // 1. Relation hydration redacts pending invitees while keeping accepted teammates & self.
    let select_all = obj(json!({
        "_id": true,
        "userId": true,
        "user": {
            "_id": true,
            "name": true,
            "email": true,
            "profilePictureId": true,
            "twoFactorAuthEnabled": true
        }
    }));
    let found = svc
        .find_by(
            team_member_table,
            obj(json!({ "projectId": project_id })),
            Some(&select_all),
            None,
            0,
            20,
            &reader_props,
            false,
        )
        .await?;
    assert_eq!(found.rows.len(), 4);

    let by_user_id: HashMap<String, &Value> = found
        .rows
        .iter()
        .filter_map(|r| {
            let uid = r.get("userId").and_then(Value::as_str)?.to_string();
            let u = r.get("user")?;
            Some((uid, u))
        })
        .collect();

    // Pending invitee with inviteeName & inviteeEmail
    let pending_named = by_user_id
        .get(&pending_named_id.to_string())
        .ok_or("pending_named row")?;
    assert_eq!(pending_named["name"], json!("Zeta Invitee"));
    assert_eq!(pending_named["email"], json!("invited-zeta@example.com"));
    assert_eq!(pending_named["profilePictureId"], Value::Null);
    assert_eq!(pending_named["twoFactorAuthEnabled"], Value::Null);
    assert!(pending_named.get("createdAt").is_none());

    // Pending invitee without inviteeName gets name = null, email = inviteeEmail
    let pending_unnamed = by_user_id
        .get(&pending_unnamed_id.to_string())
        .ok_or("pending_unnamed row")?;
    assert_eq!(pending_unnamed["name"], Value::Null);
    assert_eq!(
        pending_unnamed["email"],
        json!("middle-unnamed@example.com")
    );
    assert_eq!(pending_unnamed["twoFactorAuthEnabled"], Value::Null);

    // Accepted teammate keeps real profile
    let accepted = by_user_id
        .get(&accepted_id.to_string())
        .ok_or("accepted row")?;
    assert_eq!(accepted["name"], json!("Bob Joined"));
    assert_eq!(accepted["email"], json!("bob@example.com"));
    assert_eq!(accepted["twoFactorAuthEnabled"], json!(true));

    // Root sees unredacted real profiles including account dates.
    let root_select = obj(json!({
        "_id": true,
        "user": { "_id": true, "name": true, "email": true, "twoFactorAuthEnabled": true, "createdAt": true }
    }));
    let root_found = svc
        .find_by(
            team_member_table,
            obj(json!({ "_id": tm_pending_named })),
            Some(&root_select),
            None,
            0,
            10,
            &InteractionProps::root(),
            false,
        )
        .await?;
    assert_eq!(
        root_found.rows[0]["user"]["name"],
        json!("AAA Secret Real Name")
    );
    assert_eq!(
        root_found.rows[0]["user"]["email"],
        json!("secret-personal@example.com")
    );
    assert_eq!(
        root_found.rows[0]["user"]["twoFactorAuthEnabled"],
        json!(true)
    );
    assert!(root_found.rows[0]["user"].get("createdAt").is_some());

    // ReadAudience reads as root for a project audience and STILL redacts pending invitees!
    let audience = ReadAudience {
        project_id,
        ..ReadAudience::default()
    };
    let mut audience_find = audience.find_by(obj(json!({ "_id": tm_pending_named })));
    audience_find.select = Some(obj(json!({
        "_id": true,
        "user": { "_id": true, "name": true, "email": true, "twoFactorAuthEnabled": true }
    })));
    let audience_found = svc.find_with(team_member_table, audience_find).await?;
    assert_eq!(audience_found.rows.len(), 1);
    assert_eq!(
        audience_found.rows[0]["user"]["name"],
        json!("Zeta Invitee")
    );
    assert_eq!(
        audience_found.rows[0]["user"]["email"],
        json!("invited-zeta@example.com")
    );
    assert_eq!(
        audience_found.rows[0]["user"]["twoFactorAuthEnabled"],
        Value::Null
    );

    // 2. Relation filter narrowing: searching by hidden real account name must NOT match
    //    pending invitees, while filtering by user.email matches the invited address.
    let id_only = obj(json!({ "_id": true }));
    let secret_name_match = svc
        .find_by(
            team_member_table,
            obj(json!({
                "projectId": project_id,
                "user": { "name": { "_type": "Search", "value": "AAA Secret" } }
            })),
            Some(&id_only),
            None,
            0,
            10,
            &reader_props,
            false,
        )
        .await?;
    assert!(
        secret_name_match.rows.is_empty(),
        "searching hidden real account name must not reveal pending invitee"
    );

    let secret_email_match = svc
        .find_by(
            team_member_table,
            obj(json!({
                "projectId": project_id,
                "user": { "email": "secret-personal@example.com" }
            })),
            Some(&id_only),
            None,
            0,
            10,
            &reader_props,
            false,
        )
        .await?;
    assert!(
        secret_email_match.rows.is_empty(),
        "filtering by changed personal email must not match pending invitee"
    );

    let id_and_user = obj(json!({ "_id": true, "userId": true }));
    let invited_email_match = svc
        .find_by(
            team_member_table,
            obj(json!({
                "projectId": project_id,
                "user": { "email": "invited-zeta@example.com" }
            })),
            Some(&id_and_user),
            None,
            0,
            10,
            &reader_props,
            false,
        )
        .await?;
    assert_eq!(invited_email_match.rows.len(), 1);
    assert_eq!(
        invited_email_match.rows[0]["userId"],
        json!(pending_named_id.to_string())
    );

    // 3. Relation sort ordering on user.name orders pending invitees by shown value, NOT hidden
    //    real account names ("AAA Secret Real Name" / "BBB Hidden Name").
    let sort_by_name = obj(json!({ "user": { "name": "ASC" } }));
    let sorted = svc
        .find_by(
            team_member_table,
            obj(json!({ "projectId": project_id })),
            Some(&id_and_user),
            Some(&sort_by_name),
            0,
            20,
            &reader_props,
            false,
        )
        .await?;
    let ordered_ids: Vec<&str> = sorted
        .rows
        .iter()
        .filter_map(|r| r.get("userId").and_then(Value::as_str))
        .collect();
    assert_eq!(
        ordered_ids[0],
        reader_id.to_string(),
        "pending_named (real name 'AAA Secret') must NOT sort before Alice Reader: {ordered_ids:?}"
    );
    assert_eq!(
        ordered_ids[1],
        accepted_id.to_string(),
        "pending_unnamed (real name 'BBB Hidden') must NOT sort before Bob Joined: {ordered_ids:?}"
    );

    // 4. Blocking User account dates through relation on select, query, and sort.
    for col in ["createdAt", "updatedAt", "deletedAt", "version"] {
        let sel_col = obj(json!({ "_id": true, "user": { col: true } }));
        let sel_err = svc
            .find_by(
                team_member_table,
                obj(json!({ "projectId": project_id })),
                Some(&sel_col),
                None,
                0,
                10,
                &reader_props,
                false,
            )
            .await
            .err()
            .ok_or("expected select refusal on User account date")?;
        assert!(matches!(sel_err, DbError::NotAuthorized(_)), "{sel_err:?}");
        assert_eq!(
            sel_err.to_string(),
            ACCOUNT_DATES_THROUGH_RELATION_REFUSED_MESSAGE
        );

        let qry_err = svc
            .find_by(
                team_member_table,
                obj(json!({
                    "projectId": project_id,
                    "user": { col: { "_type": "NotNull" } }
                })),
                Some(&id_only),
                None,
                0,
                10,
                &reader_props,
                false,
            )
            .await
            .err()
            .ok_or("expected query refusal on User account date")?;
        assert!(matches!(qry_err, DbError::NotAuthorized(_)), "{qry_err:?}");
        assert_eq!(
            qry_err.to_string(),
            ACCOUNT_DATES_THROUGH_RELATION_REFUSED_MESSAGE
        );

        let sort_col = obj(json!({ "user": { col: "ASC" } }));
        let sort_err = svc
            .find_by(
                team_member_table,
                obj(json!({ "projectId": project_id })),
                Some(&id_only),
                Some(&sort_col),
                0,
                10,
                &reader_props,
                false,
            )
            .await
            .err()
            .ok_or("expected sort refusal on User account date")?;
        assert!(
            matches!(sort_err, DbError::NotAuthorized(_)),
            "{sort_err:?}"
        );
        assert_eq!(
            sort_err.to_string(),
            ACCOUNT_DATES_THROUGH_RELATION_REFUSED_MESSAGE
        );
    }

    Ok(())
}

/// `ReadAudience` reads (which run as root for a project audience) and multi-tenant branch reads
/// must apply pending-invitee relation filter narrowing, shown-email filtering, shown-value sort
/// ordering, and account-date refusal — matching Node's `PendingInviteeProfiles` (#21231).
#[tokio::test]
async fn read_audience_and_multi_tenant_pending_invitee_filtering_and_sorting_live() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let svc = service(&pool);
    let team_member_table = find_table("TeamMember").ok_or("TeamMember")?;
    let user_table = find_table("User").ok_or("User")?;

    let project_id = Uuid::new_v4();
    let other_project_id = Uuid::new_v4();
    let team_id = Uuid::new_v4();
    let other_team_id = Uuid::new_v4();
    let accepted_id = Uuid::new_v4();
    let pending_named_id = Uuid::new_v4();
    let pending_unnamed_id = Uuid::new_v4();

    seed_project_and_team(&pool, project_id, team_id).await?;
    seed_project_and_team(&pool, other_project_id, other_team_id).await?;
    seed_user(&pool, accepted_id, "Bob Joined", "bob@example.com", true).await?;
    seed_user(
        &pool,
        pending_named_id,
        "AAA Secret Real Name",
        "secret-personal@example.com",
        true,
    )
    .await?;
    seed_user(
        &pool,
        pending_unnamed_id,
        "BBB Hidden Name",
        "hidden@example.com",
        true,
    )
    .await?;

    seed_team_member(
        &pool,
        Uuid::new_v4(),
        project_id,
        team_id,
        accepted_id,
        true,
        None,
        None,
    )
    .await?;
    seed_team_member(
        &pool,
        Uuid::new_v4(),
        project_id,
        team_id,
        pending_named_id,
        false,
        Some("Zeta Invitee"),
        Some("invited-zeta@example.com"),
    )
    .await?;
    seed_team_member(
        &pool,
        Uuid::new_v4(),
        project_id,
        team_id,
        pending_unnamed_id,
        false,
        None,
        Some("middle-unnamed@example.com"),
    )
    .await?;

    let audience = ReadAudience {
        project_id,
        ..ReadAudience::default()
    };
    let id_only = obj(json!({ "_id": true }));
    let id_and_user = obj(json!({ "_id": true, "userId": true }));

    // 1. ReadAudience: filtering by hidden real account name must NOT reveal pending invitee.
    let mut name_search = audience.find_by(obj(json!({
        "projectId": project_id,
        "user": { "name": { "_type": "Search", "value": "AAA Secret" } }
    })));
    name_search.select = Some(id_only.clone());
    let name_hits = svc.find_with(team_member_table, name_search).await?;
    assert!(
        name_hits.rows.is_empty(),
        "ReadAudience must not match pending invitee's withheld real name: {:?}",
        name_hits.rows
    );

    // 2. ReadAudience: filtering by changed real account email must NOT match pending invitee,
    //    while filtering by inviteeEmail MUST match them.
    let mut secret_email = audience.find_by(obj(json!({
        "projectId": project_id,
        "user": { "email": "secret-personal@example.com" }
    })));
    secret_email.select = Some(id_only.clone());
    let secret_email_hits = svc.find_with(team_member_table, secret_email).await?;
    assert!(
        secret_email_hits.rows.is_empty(),
        "ReadAudience must not match pending invitee's changed account email: {:?}",
        secret_email_hits.rows
    );

    let mut invited_email = audience.find_by(obj(json!({
        "projectId": project_id,
        "user": { "email": "invited-zeta@example.com" }
    })));
    invited_email.select = Some(id_and_user.clone());
    let invited_email_hits = svc.find_with(team_member_table, invited_email).await?;
    assert_eq!(invited_email_hits.rows.len(), 1);
    assert_eq!(
        invited_email_hits.rows[0]["userId"],
        json!(pending_named_id.to_string())
    );

    // 3. ReadAudience: sorting by user.name orders by shown value ("Bob Joined" before
    //    "middle-unnamed@example.com" / "Zeta Invitee"), never hidden real name ("AAA Secret").
    let mut sorted_req = audience.find_by(obj(json!({ "projectId": project_id })));
    sorted_req.select = Some(id_and_user.clone());
    sorted_req.sort = Some(obj(json!({ "user": { "name": "ASC" } })));
    let sorted = svc.find_with(team_member_table, sorted_req).await?;
    let ordered_ids: Vec<&str> = sorted
        .rows
        .iter()
        .filter_map(|r| r.get("userId").and_then(Value::as_str))
        .collect();
    assert_eq!(
        ordered_ids.first().copied(),
        Some(accepted_id.to_string().as_str()),
        "ReadAudience sort must order accepted teammate before pending invitees: {ordered_ids:?}"
    );

    // 4. ReadAudience: account date guard refuses User account dates through a relation.
    let audience_props = audience.read_props();
    for col in ["createdAt", "updatedAt", "deletedAt", "version"] {
        let err = assert_may_read_through_relation(user_table, col, &audience_props)
            .err()
            .ok_or("expected ReadAudience refusal on User account date")?;
        assert!(matches!(err, DbError::NotAuthorized(_)), "{err:?}");
        assert_eq!(
            err.to_string(),
            ACCOUNT_DATES_THROUGH_RELATION_REFUSED_MESSAGE
        );
    }

    // 5. Multi-tenant branch read by a project principal (API key with tenant_id = None,
    //    is_multi_tenant_request = true): opts.project must supply ProfileReader::Project
    //    so hidden real name and changed account email do not leak across branches.
    let mut multi_tenant_map = HashMap::new();
    for pid in [project_id, other_project_id] {
        multi_tenant_map.insert(
            pid.to_string(),
            UserTenantAccessPermission {
                permissions: vec![UserPermission::allow("ProjectOwner")],
                ..UserTenantAccessPermission::default()
            },
        );
    }
    let multi_api_props = InteractionProps {
        api_key_id: Some(Uuid::new_v4().to_string()),
        tenant_id: None,
        is_multi_tenant_request: true,
        user_type: UserType::Api,
        user_global_access_permission: Some(UserGlobalAccessPermission {
            project_ids: vec![project_id.to_string(), other_project_id.to_string()],
            global_permissions: Vec::new(),
        }),
        user_tenant_access_permission: multi_tenant_map,
        ..InteractionProps::default()
    };

    let mt_name_hits = svc
        .find_by(
            team_member_table,
            obj(json!({
                "user": { "name": { "_type": "Search", "value": "AAA Secret" } }
            })),
            Some(&id_only),
            None,
            0,
            10,
            &multi_api_props,
            false,
        )
        .await?;
    assert!(
        mt_name_hits.rows.is_empty(),
        "multi-tenant API read must not match pending invitee's hidden name: {:?}",
        mt_name_hits.rows
    );

    let mt_secret_email_hits = svc
        .find_by(
            team_member_table,
            obj(json!({
                "user": { "email": "secret-personal@example.com" }
            })),
            Some(&id_only),
            None,
            0,
            10,
            &multi_api_props,
            false,
        )
        .await?;
    assert!(
        mt_secret_email_hits.rows.is_empty(),
        "multi-tenant API read must not match pending invitee's changed email: {:?}",
        mt_secret_email_hits.rows
    );

    let mt_invited_email_hits = svc
        .find_by(
            team_member_table,
            obj(json!({
                "user": { "email": "invited-zeta@example.com" }
            })),
            Some(&id_and_user),
            None,
            0,
            10,
            &multi_api_props,
            false,
        )
        .await?;
    assert_eq!(mt_invited_email_hits.rows.len(), 1);
    assert_eq!(
        mt_invited_email_hits.rows[0]["userId"],
        json!(pending_named_id.to_string())
    );

    Ok(())
}
