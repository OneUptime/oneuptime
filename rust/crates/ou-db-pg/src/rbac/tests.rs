//! Unit tests for PostgreSQL RBAC permission and withholding rules.

use super::*;
use crate::metadata::OWNER_ONLY_COLUMNS;
use crate::props::{
    PermissionScope, PlanType, UserGlobalAccessPermission, UserTenantAccessPermission,
};
use crate::query::{OwnerTables, ParamBinder};
use crate::table_permission::{check_model_permissions, ModelPermissions};
use serde_json::json;

const P1: &str = "11111111-1111-4111-8111-111111111111";
const P2: &str = "22222222-2222-4222-8222-222222222222";
const U1: &str = "33333333-3333-4333-8333-333333333333";
const U2: &str = "44444444-4444-4444-8444-444444444444";
const T1: &str = "55555555-5555-4555-8555-555555555555";
const T2: &str = "66666666-6666-4666-8666-666666666666";
const L1: &str = "77777777-7777-4777-8777-777777777777";
const L2: &str = "88888888-8888-4888-8888-888888888888";

#[test]
fn an_install_bills_its_projects_only_when_the_app_says_so() {
    assert!(!RbacEngine::new().is_billing_enabled);
    let hosted = RbacEngine::new().with_billing_enabled(true);
    assert!(hosted.is_billing_enabled);
    assert!(!hosted.with_billing_enabled(false).is_billing_enabled);
}

fn user_with_perms(tenant: &str, perms: Vec<UserPermission>) -> InteractionProps {
    let mut props = InteractionProps::for_user(U1, Some(tenant));
    props.user_team_ids = vec![T1.to_string(), T2.to_string()];
    props.current_plan = Some(PlanType::Enterprise);
    props.user_tenant_access_permission.insert(
        tenant.to_string(),
        UserTenantAccessPermission {
            permissions: perms,
            is_sso_sign_in_awaited: false,
        },
    );
    props
}

fn key_with_perms(tenant: &str, perms: Vec<UserPermission>) -> InteractionProps {
    let mut props = InteractionProps::for_api_key(tenant, T1, Some("Deploy key"));
    props.current_plan = Some(PlanType::Enterprise);
    let access = UserTenantAccessPermission {
        permissions: perms,
        is_sso_sign_in_awaited: false,
    };
    props
        .user_tenant_access_permission
        .insert(tenant.to_string(), access);
    props
}

fn object(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

/// TenantPermission: a caller let through only by CurrentUser keeps to the rows the model's
/// @CurrentUserCanAccessRecordBy column gives them (TableView's is "createdByUserId"), and an
/// update or a delete keeps to the rows its caller reads only as themselves.
#[test]
fn a_caller_here_only_as_themselves_keeps_to_their_own_rows(
) -> Result<(), Box<dyn std::error::Error>> {
    let rbac = RbacEngine::new();
    let view = find_table("TableView").ok_or("TableView")?;
    let rule = find_table("UserNotificationRule").ok_or("UserNotificationRule")?;
    let file = find_table("File").ok_or("File")?;
    let (read, update, delete) = (
        DatabaseRequestType::Read,
        DatabaseRequestType::Update,
        DatabaseRequestType::Delete,
    );
    let scoped = |table: &PgTableDescriptor, props: &InteractionProps, op, query: Value| {
        let result =
            rbac.check_query_permissions(table, &object(query), None, None, props, op, None)?;
        Ok::<_, DbError>(
            result
                .branches
                .into_iter()
                .map(|b| b.query)
                .collect::<Vec<_>>(),
        )
    };
    let own = |column: &str| json!([{"projectId": P1, column: U1}]);

    // A project member may change and delete only the table views they made.
    let member = user_with_perms(P1, vec![UserPermission::allow("ProjectMember")]);
    assert_eq!(
        json!(scoped(view, &member, update, json!({}))?),
        own("createdByUserId")
    );
    assert_eq!(
        json!(scoped(view, &member, delete, json!({}))?),
        own("createdByUserId")
    );
    assert_eq!(
        json!(scoped(
            view,
            &member,
            update,
            json!({"createdByUserId": U1})
        )?),
        own("createdByUserId")
    );
    let another = DbError::NotAuthorized(
        "You do not have permission to access another user's Table View.".to_string(),
    );
    assert_eq!(
        scoped(view, &member, update, json!({"createdByUserId": U2})),
        Err(another.clone())
    );
    let named_loosely = json!({"createdByUserId": {"_type": "Includes", "value": [U1, U2]}});
    assert_eq!(scoped(view, &member, update, named_loosely), Err(another));
    // One who may edit every table view is not kept to their own.
    let editor = user_with_perms(
        P1,
        vec![
            UserPermission::allow("ProjectMember"),
            UserPermission::allow("EditTableView"),
        ],
    );
    assert_eq!(
        json!(scoped(view, &editor, update, json!({}))?),
        json!([{"projectId": P1}])
    );

    // Edits every member's notification rules, reads only their own: writes only their own.
    let fixer = user_with_perms(
        P1,
        vec![UserPermission::allow("EditProjectUserNotificationRule")],
    );
    assert_eq!(
        json!(scoped(rule, &fixer, update, json!({}))?),
        own("userId")
    );
    assert_eq!(
        json!(scoped(rule, &fixer, delete, json!({}))?),
        own("userId")
    );
    assert_eq!(json!(scoped(rule, &fixer, read, json!({}))?), own("userId"));
    let reader = user_with_perms(
        P1,
        vec![
            UserPermission::allow("EditProjectUserNotificationRule"),
            UserPermission::allow("ReadProjectUserNotificationRule"),
        ],
    );
    assert_eq!(
        json!(scoped(rule, &reader, update, json!({}))?),
        json!([{"projectId": P1}])
    );

    // A key holding CurrentUser is no user, and a model with no user column cannot be scoped.
    let key = key_with_perms(
        P1,
        vec![
            UserPermission::allow("CurrentUser"),
            UserPermission::allow("ProjectMember"),
        ],
    );
    // Nor does it help the key to read the records: that is not what it is told to ask for.
    let without_a_read = key_with_perms(P1, vec![UserPermission::allow("CurrentUser")]);
    for key in [&key, &without_a_read] {
        let no_user = scoped(view, key, update, json!({}))
            .err()
            .ok_or("refused")?;
        assert_eq!(
            (no_user.http_status(), no_user.to_string()),
            (
                422,
                "A user session is required to update Table View.".to_string()
            )
        );
    }
    let unscoped = RbacEngine::current_user_scope(file, &member, update)
        .err()
        .ok_or("refused")?;
    assert_eq!(
        unscoped,
        DbError::NotAuthorized("Current user scope is not configured for File.".to_string())
    );
    Ok(())
}

/// CreatePermission.checkCreateOwnership: a caller let through only by CurrentUser creates
/// rows for themselves, by the column or the relation over it; one holding a role in the
/// model's create list creates them for anyone.
#[test]
fn a_caller_here_only_as_themselves_creates_rows_only_for_themselves(
) -> Result<(), Box<dyn std::error::Error>> {
    let rbac = RbacEngine::new();
    let email = find_table("UserEmail").ok_or("UserEmail")?;
    let profile = find_table("ProjectUserProfile").ok_or("ProjectUserProfile")?;
    let file = find_table("File").ok_or("File")?;
    let create = |table: &PgTableDescriptor, props: &InteractionProps, data: Value| {
        let created = rbac.check_create_permission(table, &object(data), props, Vec::new())?;
        Ok::<_, DbError>(Value::Object(created.data))
    };
    let member = user_with_perms(P1, vec![UserPermission::allow("ProjectMember")]);
    let mine = json!({"userId": U1, "projectId": P1});

    assert_eq!(create(email, &member, json!({}))?, mine);
    assert_eq!(create(email, &member, json!({"userId": null}))?, mine);
    assert_eq!(create(email, &member, json!({"userId": U1}))?, mine);
    assert_eq!(create(email, &member, json!({"user": {"_id": U1}}))?, mine);
    assert_eq!(
        create(email, &member, json!({"user": {"_id": null}, "userId": U1}))?,
        mine
    );
    let another = DbError::NotAuthorized(
        "You do not have permission to create another user's Email for Notifications.".to_string(),
    );
    assert_eq!(
        create(email, &member, json!({"userId": U2})),
        Err(another.clone())
    );
    assert_eq!(
        create(email, &member, json!({"user": {"_id": U2}, "userId": U1})),
        Err(another)
    );

    // An admin may add another member's profile; a regular member or viewer is here only as themselves.
    let admin = user_with_perms(P1, vec![UserPermission::allow("ProjectAdmin")]);
    let theirs = json!({"userId": U2, "projectId": P1});
    assert_eq!(create(profile, &admin, json!({"userId": U2}))?, theirs);
    let member_refused = create(profile, &member, json!({"userId": U2}))
        .err()
        .ok_or("member refused")?;
    assert!(matches!(member_refused, DbError::NotAuthorized(_)));
    let viewer = user_with_perms(P1, vec![UserPermission::allow("Viewer")]);
    let refused = create(profile, &viewer, json!({"userId": U2}))
        .err()
        .ok_or("refused")?;
    assert_eq!(
        refused.to_string(),
        "You do not have permission to create another user's Project User Profile."
    );
    let mut admin = InteractionProps::master_admin(Some(U1));
    admin.tenant_id = Some(P1.to_string());
    assert_eq!(
        create(email, &admin, json!({"userId": U2}))?,
        json!({"userId": U2, "projectId": P1})
    );

    // A model whose rows belong to no user is left as it is; a key is no user.
    assert_eq!(create(file, &member, json!({}))?, json!({}));
    let key = key_with_perms(P1, vec![UserPermission::allow("CurrentUser")]);
    let no_user = create(email, &key, json!({})).err().ok_or("refused")?;
    assert_eq!(
        no_user,
        DbError::NotAuthorized(
            "A user session is required to create Email for Notifications.".to_string()
        )
    );
    Ok(())
}

/// PermissionUtil.addTenantScopeToQueryAsRoot: OneUptime itself and a master admin read in
/// the project the request names, whatever project the query names; with none named, the
/// query is left as it is.
#[test]
fn root_and_master_admin_read_in_the_project_the_request_names(
) -> Result<(), Box<dyn std::error::Error>> {
    let rbac = RbacEngine::new();
    let incident = find_table("Incident").ok_or("Incident")?;
    let read = DatabaseRequestType::Read;
    let query = |props: &InteractionProps, q: Value| {
        let result =
            rbac.check_query_permissions(incident, &object(q), None, None, props, read, None)?;
        Ok::<_, DbError>(json!(result
            .branches
            .into_iter()
            .map(|b| b.query)
            .collect::<Vec<_>>()))
    };
    let mut root = InteractionProps::root();
    root.tenant_id = Some(P1.to_string());
    let mut admin = InteractionProps::master_admin(Some(U1));
    admin.tenant_id = Some(P1.to_string());
    for props in [&root, &admin] {
        assert_eq!(
            query(props, json!({"projectId": P2}))?,
            json!([{"projectId": P1}])
        );
        assert_eq!(query(props, json!({}))?, json!([{"projectId": P1}]));
    }
    assert_eq!(
        query(&InteractionProps::root(), json!({"projectId": P2}))?,
        json!([{"projectId": P2}])
    );
    // A multi-tenant root read names no single project, whereas a multi-tenant master-admin
    // read is scoped strictly to the master admin's member projects (#14496).
    let mut root_mt = InteractionProps::root();
    root_mt.is_multi_tenant_request = true;
    assert_eq!(
        query(&root_mt, json!({"projectId": P2}))?,
        json!([{"projectId": P2}])
    );

    // Master admin without `is_multi_tenant_request` and without `tenant_id` (Admin Dashboard)
    // stays instance-wide.
    let admin_unscoped = InteractionProps::master_admin(Some(U1));
    assert_eq!(
        query(&admin_unscoped, json!({"projectId": P2}))?,
        json!([{"projectId": P2}])
    );

    // Master admin with `is_multi_tenant_request` belonging only to P1:
    // - empty query scopes strictly to P1;
    // - querying P2 (not a member) yields `ScopePredicate::False` (0 rows).
    admin.is_multi_tenant_request = true;
    admin.user_global_access_permission = Some(UserGlobalAccessPermission {
        project_ids: vec![P1.to_string()],
        global_permissions: Vec::new(),
    });
    assert_eq!(query(&admin, json!({}))?, json!([{"projectId": P1}]));
    let blocked = rbac.check_query_permissions(
        incident,
        &object(json!({"projectId": P2})),
        None,
        None,
        &admin,
        read,
        None,
    )?;
    assert_eq!(blocked.branches.len(), 1);
    assert_eq!(
        blocked.branches[0].scope_predicates,
        vec![ScopePredicate::False]
    );
    Ok(())
}

/// Multi-tenant reads by a master admin scope strictly to member projects (#14496):
/// - member of P1 only -> P1 only (never P2);
/// - member of no projects -> `ScopePredicate::False` (0 rows, never instance-wide);
/// - member project awaiting SSO -> omitted on `Incident`, kept on `Project`;
/// - `TeamMember` (`@AllowUserQueryWithoutTenant`) -> pinned to caller's `userId` so
///   pending invitations in non-member projects remain visible.
#[test]
fn master_admin_multi_tenant_reads_scope_to_member_projects_and_own_invitations(
) -> Result<(), Box<dyn std::error::Error>> {
    let rbac = RbacEngine::new();
    let incident = find_table("Incident").ok_or("Incident")?;
    let project = find_table("Project").ok_or("Project")?;
    let team_member = find_table("TeamMember").ok_or("TeamMember")?;
    let read = DatabaseRequestType::Read;

    // 1. Master admin belonging to no projects -> ScopePredicate::False (0 rows).
    let mut no_projects = InteractionProps::master_admin(Some(U1));
    no_projects.is_multi_tenant_request = true;
    no_projects.user_global_access_permission = Some(UserGlobalAccessPermission {
        project_ids: Vec::new(),
        global_permissions: Vec::new(),
    });
    let empty_res = rbac.check_query_permissions(
        incident,
        &object(json!({})),
        None,
        None,
        &no_projects,
        read,
        None,
    )?;
    assert_eq!(empty_res.branches.len(), 1);
    assert_eq!(
        empty_res.branches[0].scope_predicates,
        vec![ScopePredicate::False]
    );

    // 2. Master admin belonging to P1 & P2, with P2 awaiting SSO.
    let mut sso_admin = InteractionProps::master_admin(Some(U1));
    sso_admin.is_multi_tenant_request = true;
    sso_admin.user_global_access_permission = Some(UserGlobalAccessPermission {
        project_ids: vec![P1.to_string(), P2.to_string()],
        global_permissions: Vec::new(),
    });
    sso_admin.user_tenant_access_permission.insert(
        P2.to_string(),
        UserTenantAccessPermission {
            permissions: Vec::new(),
            is_sso_sign_in_awaited: true,
        },
    );
    let inc_res = rbac.check_query_permissions(
        incident,
        &object(json!({})),
        None,
        None,
        &sso_admin,
        read,
        None,
    )?;
    let inc_queries: Vec<_> = inc_res.branches.iter().map(|b| json!(b.query)).collect();
    assert_eq!(inc_queries, vec![json!({"projectId": P1})]);

    // Project list still includes P2 so the UI can show the SSO sign-in prompt.
    let proj_res = rbac.check_query_permissions(
        project,
        &object(json!({})),
        None,
        None,
        &sso_admin,
        read,
        None,
    )?;
    let proj_queries: Vec<_> = proj_res.branches.iter().map(|b| json!(b.query)).collect();
    assert_eq!(proj_queries, vec![json!({"_id": P1}), json!({"_id": P2})]);

    // 3. Filter intersection keeps only member projects that also match the filter.
    let mut single_member = InteractionProps::master_admin(Some(U1));
    single_member.is_multi_tenant_request = true;
    single_member.user_global_access_permission = Some(UserGlobalAccessPermission {
        project_ids: vec![P1.to_string()],
        global_permissions: Vec::new(),
    });
    let filtered = rbac.check_query_permissions(
        incident,
        &object(json!({"projectId": {"_type": "Includes", "value": [P1, P2]}})),
        None,
        None,
        &single_member,
        read,
        None,
    )?;
    let filtered_queries: Vec<_> = filtered.branches.iter().map(|b| json!(b.query)).collect();
    assert_eq!(filtered_queries, vec![json!({"projectId": P1})]);

    // 4. TeamMember (`allow_user_query_without_tenant`) pins `userId` so pending invitations
    //    in non-member projects remain visible even when the master admin belongs to no project.
    let inv_res = rbac.check_query_permissions(
        team_member,
        &object(json!({"hasAcceptedInvitation": false})),
        None,
        None,
        &no_projects,
        read,
        None,
    )?;
    assert_eq!(inv_res.branches.len(), 1);
    assert!(inv_res.branches[0].scope_predicates.is_empty());
    assert_eq!(
        json!(inv_res.branches[0].query),
        json!({"hasAcceptedInvitation": false, "userId": U1})
    );
    Ok(())
}

fn uuid(id: &str) -> Result<Uuid, uuid::Error> {
    Uuid::parse_str(id)
}

/// A block limited to labels takes those labels away from the permissions it names, and
/// from the wildcard standing for them.
#[test]
fn labelled_blocks_are_matched_by_permission_or_wildcard() -> Result<(), Box<dyn std::error::Error>>
{
    let rows = [
        UserPermission::block("ReadAllProjectResources").with_labels([L1]),
        UserPermission::block("ReadMonitor").with_labels([L2]),
        UserPermission::block("ReadProjectIncident"),
    ];
    let held = HeldPermissions::from_rows(&rows, &[]);
    let wildcard = Some("ReadAllProjectResources");
    assert_eq!(
        held.matching_labelled_block_ids(&["ReadProjectIncident"], wildcard),
        vec![uuid(L1)?]
    );
    assert_eq!(
        held.matching_labelled_block_ids(&["ReadMonitor"], None),
        vec![uuid(L2)?]
    );
    Ok(())
}

/// The columns holding how a person is reached (their phone number, address or device), with the
/// table of each: without the codes that verify them, which nobody reads.
fn contact_details() -> Vec<(&'static PgTableDescriptor, &'static str)> {
    OWNER_ONLY_COLUMNS
        .iter()
        .filter_map(|(table, columns)| Some((find_table(table)?, *columns)))
        .flat_map(|(table, columns)| columns.iter().map(move |column| (table, *column)))
        .filter(|(table, column)| {
            find_column(table, column).is_some_and(|column| {
                !effective_column_permissions(table, column, DatabaseRequestType::Read).is_empty()
            })
        })
        .collect()
}

/// A person reads their own phone number, address or device, whether the read names whose rows it
/// is of or not, and whatever else it selects: also when that is not whose the row is. Nobody
/// reads another person's.
#[test]
fn a_person_reads_their_own_contact_details_whatever_else_the_read_selects(
) -> Result<(), Box<dyn std::error::Error>> {
    let rbac = RbacEngine::new();
    let contact_details = contact_details();
    let tables: BTreeSet<&str> = contact_details
        .iter()
        .map(|(table, _)| table.table_name)
        .collect();
    assert_eq!(tables.len(), OWNER_ONLY_COLUMNS.len(), "{tables:?}");
    for role in ["ProjectMember", "ProjectOwner"] {
        let caller = user_with_perms(P1, vec![UserPermission::allow(role)]);
        for (table, column) in &contact_details {
            let select = object(json!({ *column: true }));
            let read = |query: Value| {
                rbac.check_query_permissions(
                    table,
                    &object(query),
                    Some(&select),
                    None,
                    &caller,
                    DatabaseRequestType::Read,
                    None,
                )
            };
            for mine in [
                json!({}),
                json!({ "userId": U1 }),
                json!({ "userId": { "_type": "ObjectID", "value": U1 } }),
            ] {
                let allowed = read(mine)?;
                assert!(allowed.branches[0].query.contains_key("userId"));
                let selected = object(json!({ "_id": T1, *column: "+15550001111" }));
                let mut answered = selected.clone();
                allowed
                    .withholding
                    .apply_to_row(&mut answered, &[], &[], &[]);
                assert_eq!(answered, selected, "{role} {}", table.table_name);
            }
            assert_eq!(
                read(json!({ "userId": U2 })).err(),
                Some(DbError::NotAuthorized(format!(
                    "You do not have permission to access another user's {}.",
                    table.singular_name
                )))
            );
        }
    }
    Ok(())
}

/// The address a monitor takes email at: read only by who may change monitors.
const EMAIL_ADDRESS: &str = "incomingEmailCustomLocalPart";

/// Monitors as if they could be read across projects: of the kinds that can be, none has a column
/// that fewer people read than its records.
pub(super) fn monitors_across_projects() -> Result<PgTableDescriptor, &'static str> {
    let mut monitors = *find_table("Monitor").ok_or("Monitor")?;
    monitors.is_multi_tenant_query_allowed = true;
    Ok(monitors)
}

/// Somebody who reads every monitor of a project, and [`EMAIL_ADDRESS`] of those carrying `label`.
fn reads_the_address_on(label: &str) -> Vec<UserPermission> {
    vec![
        UserPermission::allow("Viewer"),
        UserPermission::allow("EditProjectMonitor").with_labels([label]),
    ]
}

/// A read across projects asks each project on its own: one that refuses is left out, and
/// a column read only on some labels in another is withheld by those labels.
#[test]
fn a_read_across_projects_keeps_the_projects_that_let_it_through(
) -> Result<(), Box<dyn std::error::Error>> {
    let rbac = RbacEngine::new();
    let monitors = monitors_across_projects()?;
    let mut props = InteractionProps::for_user(U1, None::<&str>);
    props.is_multi_tenant_request = true;
    props.current_plan = Some(PlanType::Enterprise);
    let access = |permissions| UserTenantAccessPermission {
        permissions,
        is_sso_sign_in_awaited: false,
    };
    props
        .user_tenant_access_permission
        .insert(P1.to_string(), access(reads_the_address_on(L1)));
    props
        .user_tenant_access_permission
        .insert(P2.to_string(), access(Vec::new()));
    let select = object(json!({"name": true, EMAIL_ADDRESS: true}));
    let read = DatabaseRequestType::Read;
    let result = rbac.check_query_permissions(
        &monitors,
        &Map::new(),
        Some(&select),
        None,
        &props,
        read,
        None,
    )?;
    let queries: Vec<_> = result.branches.iter().map(|b| json!(b.query)).collect();
    assert_eq!(queries, vec![json!({"projectId": P1})]);
    let kept = HashMap::from([(EMAIL_ADDRESS.to_string(), vec![uuid(L1)?])]);
    assert_eq!(result.withholding.columns_kept_to_labels, kept);
    Ok(())
}

/// A read across projects copies its filter for each of them, and goes through the fields it
/// selects. What is too long for that is refused before, whoever reads, and a filter by a few
/// thousand records is not.
#[cfg(target_os = "linux")]
#[test]
fn what_is_too_long_for_many_projects_is_refused_before_it_is_copied(
) -> Result<(), Box<dyn std::error::Error>> {
    let rbac = RbacEngine::new();
    let incident = find_table("Incident").ok_or("Incident")?;
    let id = |number: usize| format!("00000000-0000-4000-8000-{number:012}");
    let mut member = InteractionProps::for_user(U1, None::<&str>);
    member.is_multi_tenant_request = true;
    member.current_plan = Some(PlanType::Enterprise);
    let access = UserTenantAccessPermission {
        permissions: vec![UserPermission::allow("ReadProjectIncident")],
        is_sso_sign_in_awaited: false,
    };
    member.user_tenant_access_permission = (0..42)
        .map(|project| (id(project), access.clone()))
        .collect();
    let mut server_admin = member.clone();
    server_admin.is_master_admin = true;
    let includes = |column: &str, values: Vec<Value>| {
        object(json!({ column: { "_type": "Includes", "value": values } }))
    };
    let typed_id = |number| json!({ "_type": "ObjectID", "value": id(number) });
    let of_records = includes("_id", (0..4_000).map(typed_id).collect());
    let too_long = includes("title", vec![json!({ "a": 0 }); 30_000]);
    let everything = Map::new();
    let too_many: Map<String, Value> = (0..50_000)
        .map(|field| (field.to_string(), json!(true)))
        .collect();
    for reader in [&member, &server_admin] {
        let read = |query, select| {
            let op = DatabaseRequestType::Read;
            rbac.check_query_permissions(incident, query, select, None, reader, op, None)
                .map(|read| read.branches.len())
        };
        assert_eq!(read(&of_records, None), Ok(42));
        let before = ou_testkit::most_memory_kb()?;

        let refused = [read(&too_long, None), read(&everything, Some(&too_many))];

        let taken = ou_testkit::most_memory_kb()? - before;
        assert!(taken < 50_000, "{taken} kB");
        let words = "This request is too long to ask of so many projects at once. Filter by fewer values, or ask for one project at a time.";
        let refusal = || Err(DbError::BadData(words.to_string()));
        assert_eq!(refused, [refusal(), refusal()]);
    }
    // Nor does each project's check go through a filter that none of them can be asked.
    let fields = vec!["title"; 33];
    for (filter, words) in [
        (
            json!({ "s": { "_type": "MultiSearch", "value": "a", "fields": fields } }),
            "MultiSearch cannot specify more than 32 fields.",
        ),
        (
            json!({ "madeUp": 0 }),
            "Invalid column on Incident - madeUp. Column does not exist.",
        ),
    ] {
        let (filter, op) = (object(filter), DatabaseRequestType::Read);
        let refused =
            rbac.check_query_permissions(incident, &filter, None, None, &member, op, None);
        assert_eq!(refused.err(), Some(DbError::BadData(words.to_string())));
    }
    Ok(())
}

/// Someone in two projects, holding `p1` in the one and `p2` in the other.
fn reader_in_both(p1: Vec<UserPermission>, p2: Vec<UserPermission>) -> InteractionProps {
    let mut props = InteractionProps::for_user(U1, None::<&str>);
    props.is_multi_tenant_request = true;
    props.current_plan = Some(PlanType::Enterprise);
    for (project, permissions) in [(P1, p1), (P2, p2)] {
        props.user_tenant_access_permission.insert(
            project.to_string(),
            UserTenantAccessPermission {
                permissions,
                is_sso_sign_in_awaited: false,
            },
        );
    }
    props
}

/// Node's `TenantPermission.getProjectsTheFilterKeeps`: a read across projects asks only the
/// projects its filter on the tenant column keeps, each pinned to its own; a filter that
/// cannot be worked out on an id is refused, and one that keeps none of the caller's
/// projects reads none.
#[test]
fn a_read_across_projects_asks_only_the_projects_its_filter_names(
) -> Result<(), Box<dyn std::error::Error>> {
    let rbac = RbacEngine::new();
    let incident = find_table("Incident").ok_or("Incident")?;
    let reads = || vec![UserPermission::allow("ReadProjectIncident")];
    let props = reader_in_both(reads(), reads());
    let asked = |query: Value| {
        rbac.check_query_permissions(
            incident,
            &object(query),
            None,
            None,
            &props,
            DatabaseRequestType::Read,
            None,
        )
        .map(|result| {
            result
                .branches
                .iter()
                .map(|branch| json!(branch.query))
                .collect::<Vec<_>>()
        })
    };
    let both = vec![json!({"projectId": P1}), json!({"projectId": P2})];
    let p1 = vec![json!({"projectId": P1})];
    let p2 = vec![json!({"projectId": P2})];
    assert_eq!(asked(json!({}))?, both);
    assert_eq!(asked(json!({"projectId": {"_type": "NotNull"}}))?, both);
    assert_eq!(
        asked(json!({"projectId": {"_type": "Includes", "value": [P1]}}))?,
        p1
    );
    assert_eq!(
        asked(json!({"projectId": {"_type": "IncludesAll", "value": [P2.to_uppercase()]}}))?,
        p2
    );
    assert_eq!(
        asked(json!({"projectId": {"_type": "IncludesNone", "value": [P1]}}))?,
        p2
    );
    assert_eq!(
        asked(json!({"projectId": {"_type": "NotEqualOrNull", "value": P2}}))?,
        p1
    );
    assert_eq!(
        asked(
            json!({"projectId": {"_type": "EqualTo", "value": {"_type": "ObjectID", "value": P2}}})
        )?,
        p2
    );
    assert_eq!(
        asked(json!({"projectId": P1, "title": "Down"}))?,
        vec![json!({"projectId": P1, "title": "Down"})]
    );
    let refused = "A read of incidents across projects can filter the project only by its ID or a list of IDs. Please pass the project ID in the 'tenantid' header to read one project.";
    for query in [
        json!({"projectId": {"_type": "Search", "value": "11"}}),
        json!({"projectId": {"_type": "Includes", "value": [7]}}),
        json!({"projectId": {"_type": "Includes", "value": P1}}),
        json!({"projectId": 7}),
    ] {
        assert_eq!(asked(query), Err(DbError::BadData(refused.to_string())));
    }
    let none_read = DbError::NotAuthorized("Does not have permission to read Incident".to_string());
    assert_eq!(asked(json!({"projectId": U1})), Err(none_read.clone()));
    assert_eq!(asked(json!({"projectId": null})), Err(none_read.clone()));
    assert_eq!(
        asked(json!({"projectId": {"_type": "IsNull"}})),
        Err(none_read)
    );
    Ok(())
}

/// A read across projects that no project lets through is refused with the last project's
/// reason, never answered with nothing (Node's `TenantPermission.addTenantScopeToQuery`).
#[test]
fn a_read_across_projects_none_lets_through_is_refused_with_why(
) -> Result<(), Box<dyn std::error::Error>> {
    let rbac = RbacEngine::new();
    let incident = find_table("Incident").ok_or("Incident")?;
    let reads_labels = || vec![UserPermission::allow("ReadProjectLabel")];
    let props = reader_in_both(reads_labels(), reads_labels());
    let read = DatabaseRequestType::Read;
    let refused = rbac
        .check_query_permissions(incident, &Map::new(), None, None, &props, read, None)
        .err()
        .ok_or("a read no project lets through was answered")?;
    let in_p2 = user_with_perms(P2, reads_labels());
    let why = rbac
        .check_query_permissions(incident, &Map::new(), None, None, &in_p2, read, None)
        .err()
        .ok_or("a read in P2 was let through")?;
    assert_eq!(refused, DbError::NotAuthorized(why.to_string()));
    Ok(())
}

/// A read across projects keeps a column back on the labels of every project: a record carries
/// labels of its own project only, so it is weighed by that project's grants.
#[test]
fn a_read_across_projects_withholds_a_column_by_the_labels_of_each(
) -> Result<(), Box<dyn std::error::Error>> {
    let rbac = RbacEngine::new();
    let monitors = monitors_across_projects()?;
    let everywhere = vec![UserPermission::allow("ProjectAdmin")];
    for (p1, p2, labels) in [
        (
            reads_the_address_on(L1),
            reads_the_address_on(L2),
            vec![uuid(L1)?, uuid(L2)?],
        ),
        (reads_the_address_on(L1), everywhere, vec![uuid(L1)?]),
    ] {
        let result = rbac.check_query_permissions(
            &monitors,
            &Map::new(),
            Some(&object(json!({EMAIL_ADDRESS: true}))),
            None,
            &reader_in_both(p1, p2),
            DatabaseRequestType::Read,
            None,
        )?;
        let kept = HashMap::from([(EMAIL_ADDRESS.to_string(), labels)]);
        assert_eq!(result.withholding.columns_kept_to_labels, kept);
    }
    Ok(())
}

/// Of the records that can be read across projects, whoever reads one reads each of its columns
/// that anybody reads, so no read across projects keeps a column back, and the rule above takes
/// nothing from a project whose grants would show it. Before such a kind gets a column for fewer
/// readers, each project's records have to be weighed by that project's grants alone.
#[test]
fn a_kind_read_across_projects_has_no_column_for_fewer_readers() {
    let read = DatabaseRequestType::Read;
    let mut kinds = Vec::new();
    for table in ou_schema_ir::pg_tables() {
        let has_owners = OwnerTableRegistry::get(table.table_name).is_some();
        if !table.is_multi_tenant_query_allowed
            || (table.access_control_column.is_none() && !has_owners)
        {
            continue;
        }
        kinds.push(table.table_name);
        for column in table.columns() {
            let readers = effective_column_permissions(table, column, read);
            let is_read_by = |reader: &&str| readers.contains(reader);
            assert!(
                readers.is_empty()
                    || RbacEngine::table_permissions(table, read)
                        .iter()
                        .all(is_read_by),
                "{}.{}",
                table.table_name,
                column.name
            );
        }
    }
    assert!(kinds.contains(&"Incident"), "{kinds:?}");
}

/// Node's `AccessControlPermission.getColumnsKeptToLabels`, which keeps no column of a model that
/// carries no labels: with a role limited to a label, a person and an API key read each such model,
/// a project's settings among them, as with the role over the whole project.
#[test]
fn a_role_limited_to_a_label_reads_every_column_of_what_carries_no_labels(
) -> Result<(), Box<dyn std::error::Error>> {
    let rbac = RbacEngine::new();
    // What every member of a project, and every key, holds beside its roles.
    let member = |role: UserPermission| {
        let held = ["CurrentUser", "UnAuthorizedSsoUser", "ProjectUser"].map(UserPermission::allow);
        user_with_perms(P1, [vec![role], held.to_vec()].concat())
    };
    let key = |role: UserPermission| {
        let held = ["CurrentUser", "UnAuthorizedSsoUser", "ProjectApiKey"];
        let held = held.map(UserPermission::allow);
        key_with_perms(P1, [held.to_vec(), vec![role]].concat())
    };
    let callers: [&dyn Fn(UserPermission) -> InteractionProps; 2] = [&member, &key];
    let mut read = 0;
    for (role, caller) in ["ProjectMember", "Viewer"]
        .into_iter()
        .flat_map(|role| callers.map(|caller| (role, caller)))
    {
        let whole = caller(UserPermission::allow(role));
        let labelled = caller(UserPermission::allow(role).with_labels([L1]));
        for table in ou_schema_ir::pg_tables()
            .iter()
            .filter(|table| table.access_control_column.is_none())
        {
            let every: Map<String, Value> = table
                .columns()
                .iter()
                .map(|column| (column.name.to_string(), json!(true)))
                .collect();
            let select = rbac.without_unreadable_columns(table, &every, &whole);
            assert_eq!(
                rbac.without_unreadable_columns(table, &every, &labelled),
                select,
                "{role}: {}",
                table.table_name
            );
            let withheld = |props: &InteractionProps| {
                let read = DatabaseRequestType::Read;
                rbac.check_query_permissions(
                    table,
                    &Map::new(),
                    Some(&select),
                    None,
                    props,
                    read,
                    None,
                )
                .map(|result| result.withholding)
            };
            let of_labelled = withheld(&labelled);
            assert_eq!(
                of_labelled,
                withheld(&whole),
                "{role}: {}",
                table.table_name
            );
            if let Ok(withheld) = of_labelled {
                assert!(withheld.is_empty(), "{role}: {}", table.table_name);
                read += 1;
            }
        }
    }
    assert!(read > 1_900, "only {read} models were read");
    Ok(())
}

/// Node's `QueryPermission.checkOwnedByPermission`: a filter by owners reads the people's
/// owner table when it names people, the teams' when it names teams, and both when it asks
/// whether a record has owners at all.
#[test]
fn a_filter_by_owners_reads_the_owner_tables_it_names() -> Result<(), Box<dyn std::error::Error>> {
    let rbac = RbacEngine::new();
    let incident = find_table("Incident").ok_or("Incident")?;
    let props = user_with_perms(
        P1,
        vec![
            UserPermission::allow("ReadProjectIncident"),
            UserPermission::allow("ReadIncidentOwnerUser"),
        ],
    );
    let filtered = |owners: Value| {
        rbac.check_query_permissions(
            incident,
            &object(json!({"owners": owners})),
            None,
            None,
            &props,
            DatabaseRequestType::Read,
            None,
        )
        .map(|_| ())
    };
    filtered(json!({"_type": "OwnedBy", "match": "AnyOf", "me": true}))?;
    filtered(json!({"_type": "OwnedBy", "match": "NoneOf", "userIds": [U2]}))?;
    // What a list of the teams' owner rows is refused with.
    let team_owners = find_table("IncidentOwnerTeam").ok_or("IncidentOwnerTeam")?;
    let not_read = rbac
        .check_query_permissions(
            team_owners,
            &Map::new(),
            None,
            None,
            &props,
            DatabaseRequestType::Read,
            None,
        )
        .err()
        .ok_or("the teams' owner rows were read")?;
    for owners in [
        json!({"_type": "OwnedBy", "match": "AnyOf", "myTeams": true}),
        json!({"_type": "OwnedBy", "match": "AnyOf", "me": true, "teamIds": [T1]}),
        json!({"_type": "OwnedBy", "match": "AnyOwner"}),
        json!({"_type": "OwnedBy", "match": "NoOwner"}),
    ] {
        assert_eq!(filtered(owners.clone()), Err(not_read.clone()), "{owners}");
    }
    Ok(())
}

/// The tenant column is pinned to the request's project, whatever the query says of it.
#[test]
fn a_project_named_loosely_is_pinned_to_the_requests() -> Result<(), Box<dyn std::error::Error>> {
    let rbac = RbacEngine::new();
    let incident = find_table("Incident").ok_or("Incident")?;
    let owner = user_with_perms(P1, vec![UserPermission::allow("ProjectOwner")]);
    let loose = object(json!({"projectId": {"_type": "Includes", "value": [P1, P2]}}));
    let read = DatabaseRequestType::Read;
    let result = rbac.check_query_permissions(incident, &loose, None, None, &owner, read, None)?;
    assert_eq!(json!(result.branches[0].query), json!({"projectId": P1}));
    assert!(result.branches[0].scope_predicates.is_empty());
    Ok(())
}

/// Grants narrower than the project: labels that are no ids reach nothing, Owned rows
/// reach what the caller and the rows' own teams own (a team that is no id reaches nothing),
/// and on a model the Owned scope has nothing of (no owners, Node's `narrowsRecords`) an
/// Owned row reaches every record, as a row over the whole project does.
#[test]
fn narrow_grants_reach_only_what_they_name() -> Result<(), Box<dyn std::error::Error>> {
    let rbac = RbacEngine::new();
    let incident = find_table("Incident").ok_or("Incident")?;
    let cloud = find_table("CloudAccount").ok_or("CloudAccount")?;
    let props = user_with_perms(P1, Vec::new());
    let read = DatabaseRequestType::Read;
    let scope = |table, rows: &[UserPermission]| {
        let held = HeldPermissions::from_rows(rows, &[]);
        rbac.build_record_scope_predicates(table, &props, read, &held)
    };
    let no_ids = UserPermission::allow("ReadProjectIncident").with_labels(["not-a-label"]);
    assert_eq!(scope(incident, &[no_ids])?, vec![ScopePredicate::False]);
    let owned = |team: Option<&str>| {
        let row = UserPermission::allow("ReadProjectIncident").with_scope(PermissionScope::Owned);
        match team {
            Some(team) => row.with_team(team, None::<String>),
            None => row,
        }
    };
    let rows = [owned(Some("not-a-team")), owned(None), owned(Some(T1))];
    let expected = ScopePredicate::OwnedByGrant {
        owner_user_table: "IncidentOwnerUser".to_string(),
        owner_team_table: "IncidentOwnerTeam".to_string(),
        fk_column: "incidentId".to_string(),
        user_id: Some(uuid(U1)?),
        grant_team_ids: vec![uuid(T1)?],
    };
    assert_eq!(scope(incident, &rows)?, vec![expected]);
    let owned_cloud = UserPermission::allow("ReadCloudResource").with_scope(PermissionScope::Owned);
    assert_eq!(scope(cloud, &[owned_cloud])?, Vec::new());
    Ok(())
}

/// A write needs a read (Node's `ReadPermission.getNarrowingOperations`): an update's and a
/// delete's records are the ones the write's grants and the read's both reach, a condition
/// the two share asked once. An Owned grant on a model that takes its owners from another
/// reaches the rows naming the records the caller or the grant's teams own - an owner table
/// on a change or a delete, its reads being left to its resource's.
#[test]
fn a_write_reaches_only_the_records_its_read_reaches_too() -> Result<(), Box<dyn std::error::Error>>
{
    let rbac = RbacEngine::new();
    let incident = find_table("Incident").ok_or("Incident")?;
    let owners = find_table("IncidentOwnerTeam").ok_or("IncidentOwnerTeam")?;
    let (read, update, delete) = (
        DatabaseRequestType::Read,
        DatabaseRequestType::Update,
        DatabaseRequestType::Delete,
    );
    let scope = |table, op, rows: Vec<UserPermission>| -> Result<_, DbError> {
        let props = user_with_perms(P1, rows);
        let checked =
            rbac.check_query_permissions(table, &Map::new(), None, None, &props, op, None)?;
        Ok(checked
            .branches
            .into_iter()
            .flat_map(|branch| branch.scope_predicates)
            .collect::<Vec<_>>())
    };
    let owned = |permission: &str, team: &str| {
        UserPermission::allow(permission)
            .with_scope(PermissionScope::Owned)
            .with_team(team, None::<String>)
    };
    let owned_by = |team: &str| -> Result<ScopePredicate, uuid::Error> {
        Ok(ScopePredicate::OwnedByGrant {
            owner_user_table: "IncidentOwnerUser".to_string(),
            owner_team_table: "IncidentOwnerTeam".to_string(),
            fk_column: "incidentId".to_string(),
            user_id: Some(uuid(U1)?),
            grant_team_ids: vec![uuid(team)?],
        })
    };

    // A change any incident may have, by a caller who reads only those with a label.
    let labelled_read = UserPermission::allow("ReadProjectIncident").with_labels([L1]);
    let rows = vec![UserPermission::allow("EditProjectIncident"), labelled_read];
    let expected = ScopePredicate::HasAnyLabel {
        join_table: "IncidentLabel".to_string(),
        source_fk: "incidentId".to_string(),
        target_fk: "labelId".to_string(),
        label_ids: vec![uuid(L1)?],
    };
    assert_eq!(scope(incident, update, rows)?, vec![expected]);

    // A delete of any, by a caller who reads only what a team of theirs owns.
    let rows = vec![
        UserPermission::allow("DeleteProjectIncident"),
        owned("ReadProjectIncident", T1),
    ];
    assert_eq!(scope(incident, delete, rows)?, vec![owned_by(T1)?]);

    // Both limited to what one team owns: asked once. To what two teams own: each asked.
    let one_team = vec![
        owned("EditProjectIncident", T1),
        owned("ReadProjectIncident", T1),
    ];
    assert_eq!(scope(incident, update, one_team)?, vec![owned_by(T1)?]);
    let two_teams = vec![
        owned("EditProjectIncident", T1),
        owned("ReadProjectIncident", T2),
    ];
    let expected = vec![owned_by(T1)?, owned_by(T2)?];
    assert_eq!(scope(incident, update, two_teams)?, expected);

    // An owner row is changed only on the incidents the caller or the team owns; owner rows
    // are read through the incident, whose read here is the project's.
    let rows = || {
        vec![
            owned("EditIncidentOwnerTeam", T1),
            owned("ReadIncidentOwnerTeam", T1),
            UserPermission::allow("ReadProjectIncident"),
        ]
    };
    let expected = ScopePredicate::InOwnedRecords {
        column: "incidentId".to_string(),
        kinds: vec![OwnerTables {
            user_table: "IncidentOwnerUser".to_string(),
            team_table: "IncidentOwnerTeam".to_string(),
            fk_column: "incidentId".to_string(),
        }],
        user_id: Some(uuid(U1)?),
        grant_team_ids: vec![uuid(T1)?],
        project_id: Some(uuid(P1)?),
        also_ids: Vec::new(),
        or_null: false,
    };
    assert!(scope(owners, update, rows())?.contains(&expected));
    assert!(!scope(owners, read, rows())?.contains(&expected));
    Ok(())
}

/// An update reaches the records on which its caller may write each column it sends. A column with
/// fewer permissions than its table goes by their grants and blocks, which may reach fewer of the
/// records: whoever edits every runner, and is a Runbook Admin of some, sets the key of those.
#[test]
fn a_column_is_written_only_where_its_own_grants_reach() -> Result<(), Box<dyn std::error::Error>> {
    let rbac = RbacEngine::new();
    let checked = |model: &'static str, data: Value, props: &InteractionProps| {
        let table = find_table(model).ok_or_else(|| DbError::BadData(model.to_string()))?;
        let checked = rbac.check_update_permission(table, &Map::new(), &object(data), props)?;
        let branches = checked.branches.into_iter();
        Ok::<Vec<_>, DbError>(
            branches
                .flat_map(|branch| branch.scope_predicates)
                .collect(),
        )
    };
    let editor = |also: &[UserPermission]| {
        let everywhere = ["Viewer", "ProjectMember", "EditRunner"].map(UserPermission::allow);
        user_with_perms(P1, everywhere.iter().chain(also).cloned().collect())
    };
    let admin = || UserPermission::allow("RunbookAdmin");
    let (key, name) = (json!({ "key": "my-key" }), json!({ "name": "Nightly" }));

    let of_payments = || admin().with_labels([L1]);
    let of_a_team = || {
        admin()
            .with_scope(PermissionScope::Owned)
            .with_team(T1, None::<String>)
    };
    let labelled = ScopePredicate::HasAnyLabel {
        join_table: "RunnerLabel".to_string(),
        source_fk: "runnerId".to_string(),
        target_fk: "labelId".to_string(),
        label_ids: vec![uuid(L1)?],
    };
    let owned = ScopePredicate::OwnedByGrant {
        owner_user_table: "RunnerOwnerUser".to_string(),
        owner_team_table: "RunnerOwnerTeam".to_string(),
        fk_column: "runnerId".to_string(),
        user_id: Some(uuid(U1)?),
        grant_team_ids: vec![uuid(T1)?],
    };
    let blocked_from = |join_table: &str, source_fk: &str| -> Result<_, uuid::Error> {
        Ok(ScopePredicate::NotHasAnyLabel {
            join_table: join_table.to_string(),
            source_fk: source_fk.to_string(),
            target_fk: "labelId".to_string(),
            label_ids: vec![uuid(L1)?],
        })
    };
    let either = ScopePredicate::Or(vec![labelled.clone(), owned.clone()]);
    let not_payments = UserPermission::block("RunbookAdmin").with_labels([L1]);
    for (grants, reached) in [
        (vec![admin()], Vec::new()),
        (vec![of_payments(), admin()], Vec::new()),
        (vec![of_payments()], vec![labelled.clone()]),
        (vec![of_a_team()], vec![owned]),
        (vec![of_payments(), of_a_team()], vec![either]),
    ] {
        let props = editor(&grants);
        assert_eq!(checked("Runner", key.clone(), &props)?, reached);
        let both = json!({ "key": "my-key", "name": "Nightly" });
        assert_eq!(checked("Runner", both, &props)?, reached);
        assert_eq!(checked("Runner", name.clone(), &props)?, Vec::new());
    }
    // What holds the table's records already is asked once.
    let blocked = editor(&[admin(), not_payments]);
    let but_payments = vec![blocked_from("RunnerLabel", "runnerId")?];
    for data in [key.clone(), name.clone()] {
        assert_eq!(checked("Runner", data, &blocked)?, but_payments);
    }
    let of_payments_alone = vec![UserPermission::allow("Viewer"), of_payments()];
    let of_payments_alone = user_with_perms(P1, of_payments_alone);
    for data in [key.clone(), name.clone()] {
        assert_eq!(
            checked("Runner", data, &of_payments_alone)?,
            vec![labelled.clone()]
        );
    }

    // A block of a permission that only the column names keeps the column from those records.
    let no_runbooks = UserPermission::block("EditRunbook").with_labels([L1]);
    let props = editor(&[admin(), no_runbooks]);
    let command = json!({ "buildCommand": "make" });
    let but_payments = blocked_from("CodeRepositoryLabel", "codeRepositoryId")?;
    assert_eq!(
        checked("CodeRepository", command, &props)?,
        vec![but_payments]
    );
    assert_eq!(checked("CodeRepository", name.clone(), &props)?, Vec::new());

    // A kind without labels goes by those of the records it names.
    let props = editor(&[UserPermission::allow("NetworkAdmin").with_labels([L1])]);
    let vendor = json!({ "vendor": "Acme" });
    assert_eq!(checked("NetworkEndpoint", vendor, &props)?.len(), 1);
    let kind = json!({ "classification": "Printer" });
    assert_eq!(checked("NetworkEndpoint", kind, &props)?, Vec::new());

    // Nothing holds a server admin, and whoever holds no permission of the column is told so.
    let mut server_admin = editor(&[of_payments()]);
    server_admin.is_master_admin = true;
    assert_eq!(checked("Runner", key.clone(), &server_admin)?, Vec::new());
    let refused = checked("Runner", key, &editor(&[]));
    assert!(
        matches!(&refused, Err(DbError::BadData(words)) if words.starts_with("User is not allowed to update on key column of Runner.")),
        "{refused:?}"
    );
    Ok(())
}

/// A key that only those who may change its record read lets whoever has it do something: run a
/// workflow, report a monitor's checks, answer as a probe. A credential that may only read is not
/// given one, whoever it acts for. A secret that a permission to read answers, it is answered too.
#[test]
fn a_credential_that_may_only_read_gets_no_key_that_only_editors_read(
) -> Result<(), Box<dyn std::error::Error>> {
    let rbac = RbacEngine::new();
    let mut kept_from_it = std::collections::BTreeSet::new();
    for table in ou_schema_ir::pg_tables() {
        for column in table.columns().iter().filter(|each| each.is_kept_secret()) {
            let readers = effective_column_permissions(table, column, DatabaseRequestType::Read);
            let grants = readers.iter().copied().map(UserPermission::allow);
            let mut props = user_with_perms(P1, grants.collect());
            let select = object(json!({ column.name: true }));
            // Of the caller's own records too, where a person's own secrets are read.
            let read = |props: &InteractionProps| {
                let held = RbacEngine::held_permissions_for(props, Some(P1));
                rbac.check_select_permission_inner(table, &select, props, &held, true)
            };
            if readers.is_empty() || read(&props).is_err() {
                continue;
            }
            props.is_read_only_credential = true;
            let what = format!("{}.{}", table.table_name, column.name);
            let left = rbac.without_unreadable_columns(table, &select, &props);
            let Err(refused) = read(&props) else {
                assert_eq!(left, select, "{what}");
                continue;
            };
            assert_eq!(left, Map::new(), "{what}");
            let why = format!(
                "A credential that may only read does not get \"{}\" of {}, because whoever has it can do more than read. Connect the AI client again and allow read and write access, or use an API key that may make changes.",
                column.name, table.plural_name
            );
            assert_eq!(refused, DbError::NotAuthorized(why));
            kept_from_it.insert(what);
        }
    }
    let keys = [
        "AIAgent.key",
        "LlmProvider.apiKey",
        "Monitor.incomingEmailSecretKey",
        "Monitor.incomingRequestSecretKey",
        "Monitor.serverMonitorSecretKey",
        "Probe.key",
        "Runner.key",
        "UserPush.deviceToken",
        "UserTotpAuth.twoFactorOtpUrl",
        "UserWebhook.secret",
        "UserWebhook.webhookUrl",
        "Workflow.incomingEmailSecretKey",
        "Workflow.webhookSecretKey",
    ];
    assert_eq!(kept_from_it, keys.map(str::to_string).into());

    // Nor through a relation, as the device that a person's notification rule names.
    let rule = ou_schema_ir::find_pg_table("UserNotificationRule").ok_or("UserNotificationRule")?;
    let device = object(json!({ "userPush": { "deviceName": true, "deviceToken": true } }));
    for (is_read_only_credential, is_given) in [(false, true), (true, false)] {
        let mut props = user_with_perms(P1, Vec::new());
        props.is_read_only_credential = is_read_only_credential;
        let held = RbacEngine::held_permissions_for(&props, Some(P1));
        let read = rbac.check_select_permission_inner(rule, &device, &props, &held, true);
        assert_eq!(read.is_ok(), is_given, "{read:?}");
        let left = rbac.without_unreadable_columns(rule, &device, &props);
        let token = &left["userPush"].get("deviceToken");
        assert_eq!(token.is_some(), is_given, "{left:?}");
        assert!(left["userPush"].get("deviceName").is_some(), "{left:?}");
    }
    Ok(())
}

/// Comparing a column that is masked when it is read tells what the mask hides, one guess at a
/// time. So nobody searches or sorts by one but OneUptime itself. Whether it holds anything,
/// every reader may ask.
#[test]
fn a_column_masked_when_it_is_read_is_compared_by_nobody() -> Result<(), Box<dyn std::error::Error>>
{
    let rbac = RbacEngine::new();
    let viewer = user_with_perms(P1, vec![UserPermission::allow("Viewer")]);
    let server_admin = InteractionProps::master_admin(Some(U1));
    let root = InteractionProps::root();
    for (name, column) in [
        ("MonitorProbe", "lastMonitoringLog"),
        ("WorkspaceProjectAuthToken", "miscData"),
    ] {
        let table = find_table(name).ok_or(name)?;
        let read = |query: &Value, sort: &Value, props: &InteractionProps| {
            let (query, sort) = (object(query.clone()), object(sort.clone()));
            let op = DatabaseRequestType::Read;
            rbac.check_query_permissions(table, &query, None, Some(&sort), props, op, None)
                .map(|_| ())
        };
        let (everything, unsorted) = (json!({}), json!({}));
        let search = json!({ "_type": "Search", "value": "sid=a" });
        let by_key = json!({ column: { "step": search } });
        let compared = [
            by_key.clone(),
            json!({ column: search }),
            json!({ column: { "step": { "_type": "NotNull" } } }),
            json!({ "_any": { "_type": "MultiSearch", "value": "sid=a", "fields": [column] } }),
            json!({ "_any": { "_type": "FilterGroups", "groups": [by_key] } }),
        ];
        let sorted = json!({ column: "ASC" });
        for props in [&viewer, &server_admin] {
            let singular = table.singular_name;
            for query in &compared {
                let refusal = format!("Cannot query protected column '{column}' on {singular}.");
                let refusal = Err(DbError::NotAuthorized(refusal));
                assert_eq!(read(query, &unsorted, props), refusal, "{query}");
            }
            let refusal = format!("Cannot sort by protected column '{column}' on {singular}.");
            let refusal = Err(DbError::NotAuthorized(refusal));
            assert_eq!(read(&everything, &sorted, props), refusal);
            for asks in ["IsNull", "NotNull"] {
                let query = json!({ column: { "_type": asks } });
                assert_eq!(read(&query, &unsorted, props), Ok(()), "{query}");
            }
        }
        for query in &compared {
            assert_eq!(read(query, &sorted, &root), Ok(()), "{query}");
        }
    }
    Ok(())
}

/// A model without labels read through a parent that carries them: a grant on it limited
/// to labels reaches the rows whose parent carries one of them (Node's `ReadPermission
/// .getGrantedLabelsCondition`, by the key naming the parent), within the caller's read of
/// the parent. Through a parent that carries none, it reaches the rows whose parent names a
/// labelled record carrying one, or names none.
#[test]
fn a_narrow_grant_on_rows_read_through_a_parent_keeps_to_the_parents_read(
) -> Result<(), Box<dyn std::error::Error>> {
    let rbac = RbacEngine::new();
    let note = find_table("IncidentInternalNote").ok_or("IncidentInternalNote")?;
    let props = user_with_perms(P1, Vec::new());
    let read = DatabaseRequestType::Read;
    let incidents_labelled = |label: &str| -> Result<ScopePredicate, uuid::Error> {
        Ok(ScopePredicate::ParentReadable {
            child_fk_column: "incidentId".to_string(),
            parent_table: "Incident".to_string(),
            parent_predicates: vec![ScopePredicate::HasAnyLabel {
                join_table: "IncidentLabel".to_string(),
                source_fk: "incidentId".to_string(),
                target_fk: "labelId".to_string(),
                label_ids: vec![uuid(label)?],
            }],
        })
    };
    // The notes' own grant: the ones of an incident carrying the label, and of none at all.
    let notes_of_labelled = ScopePredicate::Or(vec![
        ScopePredicate::AllColumnsNull(vec!["incidentId".to_string()]),
        ScopePredicate::KeyLinkedToAnyLabel {
            column: "incidentId".to_string(),
            kinds: vec![LabelJoin {
                join_table: "IncidentLabel".to_string(),
                source_fk: "incidentId".to_string(),
                target_fk: "labelId".to_string(),
            }],
            label_ids: vec![uuid(L1)?],
        },
    ]);
    let notes = UserPermission::allow("ReadIncidentInternalNote").with_labels([L1]);
    let every_incident = HeldPermissions::from_rows(
        &[notes.clone(), UserPermission::allow("ReadProjectIncident")],
        &[],
    );
    assert_eq!(
        rbac.build_record_scope_predicates(note, &props, read, &every_incident)?,
        vec![notes_of_labelled.clone()]
    );
    let labelled = UserPermission::allow("ReadProjectIncident").with_labels([L2]);
    let some_incidents = HeldPermissions::from_rows(&[notes, labelled], &[]);
    let scope = rbac.build_record_scope_predicates(note, &props, read, &some_incidents)?;
    assert_eq!(scope, vec![notes_of_labelled, incidents_labelled(L2)?]);

    // The owning teams of a data asset: the asset carries no labels, and goes with the data store
    // it is in.
    let owners = find_table("DataAssetOwnerTeam").ok_or("DataAssetOwnerTeam")?;
    let assets = HeldPermissions::from_rows(
        &[
            UserPermission::allow("ReadDataAssetOwnerTeam").with_labels([L1]),
            UserPermission::allow("ReadDataAsset"),
        ],
        &[],
    );
    let of_labelled_stores = ScopePredicate::Or(vec![
        ScopePredicate::AllColumnsNull(vec!["dataStoreId".to_string()]),
        ScopePredicate::KeyLinkedToAnyLabel {
            column: "dataStoreId".to_string(),
            kinds: vec![LabelJoin {
                join_table: "DataStoreLabel".to_string(),
                source_fk: "dataStoreId".to_string(),
                target_fk: "labelId".to_string(),
            }],
            label_ids: vec![uuid(L1)?],
        },
    ]);
    assert_eq!(
        rbac.build_record_scope_predicates(owners, &props, read, &assets)?,
        vec![ScopePredicate::ParentReadable {
            child_fk_column: "dataAssetId".to_string(),
            parent_table: "DataAsset".to_string(),
            parent_predicates: vec![of_labelled_stores],
        }]
    );
    // Lookup, state, severity and template tables are about no labelled record, and a grant limited
    // to labels reaches all of their rows (#14487 Finding 2).
    for lookup_name in [
        "IncidentState",
        "IncidentSeverity",
        "AlertState",
        "AlertSeverity",
        "MonitorStatus",
        "IncidentNoteTemplate",
    ] {
        let lookup = find_table(lookup_name).ok_or(lookup_name)?;
        let member = HeldPermissions::from_rows(
            &[UserPermission::allow("ProjectMember").with_labels([L1])],
            &[],
        );
        assert_eq!(
            rbac.build_record_scope_predicates(lookup, &props, read, &member)?,
            vec![],
            "label-limited ProjectMember should see all rows of {lookup_name}"
        );
    }
    Ok(())
}

/// An action with permissions of its own reaches the records that the caller's grants of them
/// reach: all of them by one on the whole project, by the others those their labels or their
/// owners name, and none without a grant.
#[test]
fn the_grants_of_an_action_reach_records_as_far_as_they_go(
) -> Result<(), Box<dyn std::error::Error>> {
    let rbac = RbacEngine::new();
    let assets = find_table("DataAsset").ok_or("DataAsset")?;
    let action = ["DataObservabilityAdmin", "EditDataAsset"];
    let reach = |rows: Vec<UserPermission>| {
        rbac.reach_of_grants(assets, &user_with_perms(P1, rows), &action)
    };
    let reads = UserPermission::allow("ReadDataAsset");
    assert_eq!(reach(vec![reads.clone()]), vec![ScopePredicate::False]);
    let labelled = UserPermission::allow("DataObservabilityAdmin").with_labels([L1]);
    let owned = UserPermission::allow("EditDataAsset").with_scope(PermissionScope::Owned);
    let every = UserPermission::allow("EditDataAsset");
    assert!(reach(vec![labelled.clone(), owned.clone(), every]).is_empty());
    assert!(rbac
        .reach_of_grants(assets, &InteractionProps::root(), &action)
        .is_empty());

    let of_owner = ScopePredicate::OwnedByGrant {
        owner_user_table: "DataAssetOwnerUser".to_string(),
        owner_team_table: "DataAssetOwnerTeam".to_string(),
        fk_column: "dataAssetId".to_string(),
        user_id: Some(uuid(U1)?),
        grant_team_ids: Vec::new(),
    };
    assert_eq!(reach(vec![reads.clone(), owned]), vec![of_owner]);
    // A table carries its database's labels.
    let by_label = reach(vec![reads, labelled]);
    let of_database = format!("{:?}", by_label);
    assert_eq!(by_label.len(), 1, "{of_database}");
    assert!(
        of_database.contains("DataStoreLabel") && of_database.contains(L1),
        "{of_database}"
    );
    Ok(())
}

/// An action that only picks a record, as a vCenter is saved with the probe that collects it,
/// picks from those a read by its grants finds: a grant scoped to Owned finds every probe, as the
/// list of probes shows it every one, and labels narrow it.
#[test]
fn a_choice_is_made_from_what_a_read_by_the_grants_finds() -> Result<(), Box<dyn std::error::Error>>
{
    let rbac = RbacEngine::new();
    let probes = find_table("Probe").ok_or("Probe")?;
    let picks = ["VMwareMember", "EditVMwareVCenter", "ReadProjectProbe"];
    let choice = |rows: Vec<UserPermission>| {
        rbac.choice_of_grants(probes, &user_with_perms(P1, rows), &picks)
    };
    let every = UserPermission::allow("VMwareMember");
    let owned = every.clone().with_scope(PermissionScope::Owned);
    let labelled = every.clone().with_labels([L1]);
    assert_eq!(choice(Vec::new()), vec![ScopePredicate::False]);
    let other = UserPermission::allow("VMwareViewer");
    assert_eq!(choice(vec![other]), vec![ScopePredicate::False]);
    assert_eq!(choice(vec![every.clone()]), vec![]);
    assert_eq!(choice(vec![owned.clone()]), vec![]);
    assert_eq!(choice(vec![labelled.clone(), every.clone()]), vec![]);
    // Changing the probe itself is another matter.
    let changes = rbac.reach_of_grants(probes, &user_with_perms(P1, vec![owned]), &picks);
    assert_ne!(changes, vec![]);

    let by_label = choice(vec![labelled]);
    let shown = format!("{by_label:?}");
    assert_eq!(by_label.len(), 1, "{shown}");
    assert!(
        shown.contains("ProbeLabel") && shown.contains(L1),
        "{shown}"
    );
    // A block that names labels takes those probes out of the choice, whichever of the
    // permissions it is on.
    let block = UserPermission::block("ReadProjectProbe").with_labels([L2]);
    let without = format!("{:?}", choice(vec![every, block]));
    assert!(
        without.contains("ProbeLabel") && without.contains(L2),
        "{without}"
    );
    let root = InteractionProps::root();
    assert_eq!(rbac.choice_of_grants(probes, &root, &picks), vec![]);
    Ok(())
}

/// A team that blocks the role of a product takes that product away and nothing else: who may set
/// up monitors still reads the project's statuses and its probes (#22213).
#[test]
fn a_block_on_a_product_leaves_the_statuses_and_the_probes(
) -> Result<(), Box<dyn std::error::Error>> {
    let read = DatabaseRequestType::Read;
    for (role, of_the_product) in [
        ("NetworkViewer", "NetworkDevice"),
        ("NetworkMember", "NetworkDevice"),
        ("NetworkAdmin", "NetworkDevice"),
        ("VMwareViewer", "VMwareVCenter"),
        ("VMwareMember", "VMwareVCenter"),
        ("VMwareAdmin", "VMwareVCenter"),
    ] {
        let rows = vec![
            UserPermission::allow("ProjectMember"),
            UserPermission::block(role),
        ];
        let props = user_with_perms(P1, rows);
        let reads = |name: &'static str| {
            let table = find_table(name).ok_or(name)?;
            let model = ModelPermissions::for_table(table);
            Ok::<_, &'static str>(check_model_permissions(&model, &props, read))
        };
        assert!(reads(of_the_product)?.is_err(), "{role}");
        for name in ["Monitor", "MonitorStatus", "Probe"] {
            assert_eq!(reads(name)?, Ok(()), "{role}, {name}");
        }
    }
    Ok(())
}

/// Every column a filter names is one the caller may read, inside the composite filters too;
/// what is not a column of the table is left to the compiler, which refuses it.
#[test]
fn filters_name_only_columns_the_caller_may_read() -> Result<(), Box<dyn std::error::Error>> {
    let rbac = RbacEngine::new();
    let incident = find_table("Incident").ok_or("Incident")?;
    let cloud = find_table("CloudAccount").ok_or("CloudAccount")?;
    let props = user_with_perms(P1, Vec::new());
    let reader = HeldPermissions::from_rows(&[UserPermission::allow("ReadProjectIncident")], &[]);
    let check = |table, held: &HeldPermissions, query: Value| {
        rbac.check_query_columns_permission(table, &object(query), &props, held)
    };
    let typed = |tag: &str, rest: Value| {
        let mut map = object(rest);
        map.insert("_type".to_string(), json!(tag));
        Value::Object(map)
    };
    let fine = [
        json!({"title": typed("MultiSearch", json!({"value": "db"}))}),
        json!({"title": typed("MultiSearch", json!({"fields": [7, "nope", "title"]}))}),
        json!({"filterGroups": typed("FilterGroups", json!({"match": "AllOf"}))}),
        json!({"filterGroups": typed("FilterGroups", json!({"groups": [1, {"title": "db"}]}))}),
        json!({"linkedTo": typed("LinkedTo", json!({}))}),
        json!({"linkedTo": typed("LinkedTo", json!({"relations": {"nowhere": [U1], "title": ["db"]}}))}),
    ];
    for query in fine {
        assert_eq!(check(incident, &reader, query.clone()), Ok(()), "{query}");
    }
    let owners = json!({"owners": typed("OwnedBy", json!({"me": true}))});
    assert_eq!(check(cloud, &HeldPermissions::default(), owners), Ok(()));
    let unread = check(
        incident,
        &HeldPermissions::default(),
        json!({"title": "db"}),
    )
    .err()
    .ok_or("refused")?;
    assert_eq!(
        unread,
        DbError::NotAuthorized(
            "You do not have permissions to query on - title. You need one of these permissions: Project Owner, Project Admin, Project Member, Viewer, Incident Admin, Incident Member, Incident Viewer, Read Incident.".to_string()
        )
    );
    let searched = json!({"title": typed("MultiSearch", json!({"fields": ["title"]}))});
    assert!(check(incident, &HeldPermissions::default(), searched).is_err());
    Ok(())
}

/// A group of filters holds no groups, and a filter follows three relations. The check says so
/// itself where it comes to more, before it follows them: a body can nest them as deep as it likes,
/// and a server admin's is no other. What a filter asks of a column no record has any more, it asks
/// of nobody, however deep.
#[test]
fn filters_nested_too_deep_are_refused_where_they_are_met() -> Result<(), Box<dyn std::error::Error>>
{
    let rbac = RbacEngine::new();
    let incident = find_table("Incident").ok_or("Incident")?;
    let member = user_with_perms(P1, vec![UserPermission::allow("ProjectMember")]);
    let mut server_admin = user_with_perms(P1, Vec::new());
    server_admin.is_master_admin = true;
    let in_a_group =
        |filter: Value| json!({ "filterGroups": { "_type": "FilterGroups", "groups": [filter] } });
    let of_the_monitor = |filter: Value| json!({ "monitors": filter });
    let refused = |words: &str| Err(DbError::BadData(words.to_string()));
    let no_groups_in_groups =
        || refused("FilterGroups cannot be nested inside another FilterGroups or relation filter.");
    for reader in [&member, &server_admin] {
        let check = |query: Value| {
            let read = DatabaseRequestType::Read;
            rbac.check_query_permissions(incident, &object(query), None, None, reader, read, None)
                .map(|_| ())
        };
        let by_title = json!({ "title": "db" });
        assert_eq!(check(in_a_group(by_title.clone())), Ok(()));
        assert_eq!(
            check(in_a_group(in_a_group(by_title.clone()))),
            no_groups_in_groups()
        );
        // Nothing in the deeper groups is looked at.
        let secret = json!({ "monitors": { "serverMonitorSecretKey": "key" } });
        assert_eq!(check(in_a_group(in_a_group(secret))), no_groups_in_groups());

        let creator_of = |relations: &[&str]| {
            let by_name = json!({ "createdByUser": { "name": "Ada" } });
            relations
                .iter()
                .fold(by_name, |filter, relation| json!({ *relation: filter }))
        };
        assert_eq!(check(creator_of(&["project", "monitors"])), Ok(()));
        assert_eq!(
            check(creator_of(&["project", "labels", "monitors"])),
            refused("Filter relation nesting cannot exceed 3 levels (at 'createdByUser').")
        );

        for of_nobody in [
            json!({ "deletedByUserId": U1 }),
            in_a_group(json!({ "deletedByUserId": U1 })),
            of_the_monitor(json!({ "deletedByUser": { "email": "ada@example.com" } })),
            of_the_monitor(json!({ "createdByUser": { "deletedByUserId": U1 } })),
            of_the_monitor(json!({})),
        ] {
            assert_eq!(check(of_nobody.clone()), Ok(()), "{of_nobody}");
        }
    }
    // Nor does it ask for the relation that leads there.
    let reader = HeldPermissions::from_rows(&[UserPermission::allow("ReadProjectIncident")], &[]);
    let check = |query: Value| {
        rbac.check_query_columns_permission(incident, &object(query), &member, &reader)
    };
    let monitor = find_table("Monitor").ok_or("Monitor")?;
    assert!(find_relation(monitor, "createdByUser").is_some());
    let by_creator = |filter: Value| of_the_monitor(json!({ "createdByUser": filter }));
    assert!(check(by_creator(json!({ "name": "Ada" }))).is_err());
    assert_eq!(check(by_creator(json!({ "deletedByUserId": U1 }))), Ok(()));
    Ok(())
}

/// `readableColumnsOnly`: a relation stays when its table may be read, and a column the
/// caller may not read is left out. A name the table has no column by stays, for the read to
/// refuse.
#[test]
fn unreadable_columns_are_left_out_of_a_select() -> Result<(), Box<dyn std::error::Error>> {
    let rbac = RbacEngine::new();
    let incident = find_table("Incident").ok_or("Incident")?;
    let owner = user_with_perms(P1, vec![UserPermission::allow("ProjectOwner")]);
    let select =
        json!({"title": true, "project": true, "aiInvestigationDecision": true, "nowhere": true});
    let select = object(select);
    let kept = rbac.without_unreadable_columns(incident, &select, &owner);
    assert_eq!(
        Value::Object(kept),
        json!({"title": true, "project": true, "nowhere": true})
    );
    Ok(())
}

/// BasePermission.isHeldToParentRead: an internal note is read through its incident. A
/// permission on the notes alone reaches none of them, and a block on reading incidents
/// refuses them as it refuses the incidents.
#[test]
fn rows_read_through_a_parent_need_a_read_of_the_parent() -> Result<(), Box<dyn std::error::Error>>
{
    let rbac = RbacEngine::new();
    let note = find_table("IncidentInternalNote").ok_or("IncidentInternalNote")?;
    let check = |perms: Vec<UserPermission>, op| {
        let props = user_with_perms(P1, perms);
        rbac.check_query_permissions(note, &Map::new(), None, None, &props, op, None)
    };
    let (read, update) = (DatabaseRequestType::Read, DatabaseRequestType::Update);
    let notes = UserPermission::allow("ReadIncidentInternalNote");
    let incidents = UserPermission::allow("ReadProjectIncident");
    let need = "It is read through its Incident, and you need one of these permissions to read Incidents: Project Owner, Project Admin, Project Member, Viewer, Incident Admin, Incident Member, Incident Viewer, Read Incident";
    let refused = check(vec![notes.clone()], read).err().ok_or("refused")?;
    assert_eq!(
        refused,
        DbError::NotAuthorized(format!(
            "You do not have permissions to read Incident Internal Note. {need}"
        ))
    );
    let edit = UserPermission::allow("EditIncidentInternalNote");
    let refused = check(vec![notes.clone(), edit], update)
        .err()
        .ok_or("refused")?;
    assert_eq!(
        refused,
        DbError::NotAuthorized(format!(
            "You do not have permissions to update Incident Internal Note. {need}"
        ))
    );
    let block = UserPermission::block("ReadProjectIncident").with_team(T1, Some("Ops"));
    let blocked = check(vec![notes.clone(), incidents.clone(), block], read)
        .err()
        .ok_or("refused")?;
    assert_eq!(blocked.to_string(), "You are not authorized to read Incident Internal Note. It is read through its Incident, and Read Incident is in the \"Ops\" team's permission block list.");
    // A read of every incident reaches every note; one kept to labels reaches theirs.
    let both = check(vec![notes.clone(), incidents], read)?;
    assert!(both.branches[0].scope_predicates.is_empty());
    let labelled = UserPermission::allow("ReadProjectIncident").with_labels([L1]);
    let through = check(vec![notes, labelled], read)?;
    let scope = &through.branches[0].scope_predicates;
    assert!(
        matches!(scope.as_slice(), [ScopePredicate::ParentReadable { parent_table, .. }] if parent_table == "Incident"),
        "{scope:?}"
    );
    Ok(())
}

/// A filter on a protected column is refused, and hiding it in a plain object under
/// "filterGroups" (a composite filter only by its type, under that key) builds no SQL:
/// the column checks do not see into it, so the compiler must not compile it either.
#[test]
fn a_protected_column_hidden_under_a_composite_key_reaches_no_sql(
) -> Result<(), Box<dyn std::error::Error>> {
    let rbac = RbacEngine::new();
    let api_key = find_table("ApiKey").ok_or("ApiKey")?;
    let owner = user_with_perms(P1, vec![UserPermission::allow("ProjectOwner")]);
    let read = DatabaseRequestType::Read;
    let check = |query: Value| {
        let query = query.as_object().cloned().unwrap_or_default();
        rbac.check_query_permissions(api_key, &query, None, None, &owner, read, None)
    };
    let prefix = json!({"_type": "StartsWith", "value": "a"});
    let direct = check(json!({"apiKey": prefix})).err().ok_or("refused")?;
    assert_eq!(
        direct.to_string(),
        "You do not have permissions to query on - apiKey. No permission allows it: the column cannot be filtered on through the API."
    );
    let hidden = json!({"filterGroups": {"match": "AnyOf", "groups": [{"apiKey": prefix}]}});
    let scoped = check(hidden)?;
    let mut b = ParamBinder::new();
    let compiled = crate::query::compile_branches_where(
        api_key,
        "t0",
        &scoped.branches,
        &owner,
        false,
        &mut b,
    );
    let refused = "Invalid column on API Key - filterGroups. Column does not exist.";
    assert_eq!(compiled, Err(DbError::BadData(refused.to_string())));
    Ok(())
}

/// Whoever reads a column that holds a secret may ask whether it is filled in, on the record and
/// through a relation. Nobody compares it, and nobody else asks anything of it.
#[test]
fn a_reader_of_a_secret_may_ask_whether_it_is_filled_in() -> Result<(), Box<dyn std::error::Error>>
{
    let rbac = RbacEngine::new();
    let ask = |table: &str, permission: &str, query: Value| -> Result<(), String> {
        let table = find_table(table).ok_or("no such table")?;
        let props = user_with_perms(P1, vec![UserPermission::allow(permission)]);
        let held = RbacEngine::held_permissions_for(&props, Some(P1));
        rbac.check_query_columns_permission(table, &object(query), &props, &held)
            .map_err(|refusal| refusal.to_string())
    };
    let webhook = |filter: Value| json!({ "subscriberWebhook": filter });
    let in_a_group = |filter: Value| {
        json!({ "filterGroups": {
            "_type": "FilterGroups",
            "match": "AnyOf",
            "groups": [webhook(filter)],
        } })
    };
    let key_of_monitor =
        |filter: Value| json!({ "monitor": { "incomingRequestSecretKey": filter } });
    let of_subscribers =
        "Cannot query protected column 'subscriberWebhook' on Status Page Subscriber.";
    let of_monitors = "Cannot query protected column 'incomingRequestSecretKey' on Monitor.";

    for kind in ["IsNull", "NotNull"] {
        let filled_in = json!({ "_type": kind, "value": null });
        for query in [webhook(filled_in.clone()), in_a_group(filled_in.clone())] {
            ask("StatusPageSubscriber", "ProjectMember", query.clone())?;
            ask(
                "StatusPageSubscriber",
                "ReadStatusPageSubscriber",
                query.clone(),
            )?;
            assert!(ask("StatusPageSubscriber", "ReadIncident", query).is_err());
        }
        ask("Alert", "ProjectOwner", key_of_monitor(filled_in.clone()))?;
        assert!(ask("Alert", "ReadAlert", key_of_monitor(filled_in)).is_err());
    }
    for compared in [
        json!("https://hooks.example.com/x"),
        json!({ "_type": "Search", "value": "hooks" }),
        json!({ "_type": "EqualToOrNull", "value": "hooks" }),
        json!({ "_type": "Includes", "value": ["hooks"] }),
    ] {
        for query in [webhook(compared.clone()), in_a_group(compared.clone())] {
            let refused = ask("StatusPageSubscriber", "ProjectOwner", query);
            assert_eq!(refused, Err(of_subscribers.to_string()), "{compared}");
        }
        let refused = ask("Alert", "ProjectOwner", key_of_monitor(compared.clone()));
        assert_eq!(refused, Err(of_monitors.to_string()), "{compared}");
    }
    let searched = json!({ "_multiFieldSearch": {
        "_type": "MultiSearch",
        "fields": ["subscriberEmail", "subscriberWebhook"],
        "value": "hooks",
    } });
    let refused = ask("StatusPageSubscriber", "ProjectOwner", searched);
    assert_eq!(refused, Err(of_subscribers.to_string()));
    Ok(())
}

#[test]
fn anonymous_401_readonly_422_and_edition_master_admin_rules(
) -> Result<(), Box<dyn std::error::Error>> {
    let rbac = RbacEngine::new();
    let incident = find_table("Incident").ok_or("Incident")?;
    let scim = find_table("ProjectSCIM").ok_or("ProjectSCIM")?;

    // 1. Anonymous request -> 401 (never 422!)
    let anon = InteractionProps::public();
    let err = rbac
        .check_query_permissions(
            incident,
            &Map::new(),
            None,
            None,
            &anon,
            DatabaseRequestType::Read,
            None,
        )
        .err()
        .ok_or("expected 401")?;
    assert_eq!(err.http_status(), 401);

    // 2. Read-only credential -> Read allowed, Create/Update/Delete refused 422
    let mut ro = user_with_perms(P1, vec![UserPermission::allow("ProjectOwner")]);
    ro.is_read_only_credential = true;
    assert!(rbac
        .check_query_permissions(
            incident,
            &Map::new(),
            None,
            None,
            &ro,
            DatabaseRequestType::Read,
            None
        )
        .is_ok());
    // It is told what to do about it, in the words every route has for it.
    let told = DbError::NotAuthorized("This MCP client was connected with read-only access, so it cannot make changes. Connect it again and allow read and write access.".to_string());
    assert_eq!(told.http_status(), 422);
    for write_op in [DatabaseRequestType::Update, DatabaseRequestType::Delete] {
        let refused =
            rbac.check_query_permissions(incident, &Map::new(), None, None, &ro, write_op, None);
        assert_eq!(refused.err().as_ref(), Some(&told));
    }
    let refused = rbac.check_create_permission(incident, &Map::new(), &ro, vec![]);
    assert_eq!(refused.err(), Some(told));

    // 3. MasterAdmin bypasses RBAC, STILL enforces EditionPermissions on Create/Update
    let mut ma = InteractionProps::master_admin(Some(U1));
    ma.is_enterprise_edition = false;
    assert_eq!(
        rbac.check_create_permission(scim, &Map::new(), &ma, vec![])
            .err()
            .ok_or("expected 402")?
            .http_status(),
        402
    );
    // SCIM tighten-only bearerToken rotation (>= 32 chars) passes even without Enterprise license!
    let rotate_ok = json!({"bearerToken": "a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4"});
    assert!(rbac
        .check_update_permission(scim, &Map::new(), rotate_ok.as_object().ok_or("obj")?, &ma)
        .is_ok());
    // Short token or extra field is still refused 402
    let rotate_bad = json!({"bearerToken": "short"});
    assert_eq!(
        rbac.check_update_permission(scim, &Map::new(), rotate_bad.as_object().ok_or("obj")?, &ma)
            .err()
            .ok_or("expected 402")?
            .http_status(),
        402
    );
    // Root bypasses EditionPermissions completely
    let mut root = InteractionProps::root();
    root.is_enterprise_edition = false;
    assert!(rbac
        .check_create_permission(scim, &Map::new(), &root, vec![])
        .is_ok());

    Ok(())
}

/// A record is deleted by deleting it, which a hook may refuse or ask a confirmation for, and
/// OneUptime counts its versions: an edit sets neither, whoever makes it and whatever it changes
/// beside them.
#[test]
fn nobody_but_oneuptime_deletes_a_record_by_editing_it() -> Result<(), Box<dyn std::error::Error>> {
    let rbac = RbacEngine::new();
    let owner = user_with_perms(P1, vec![UserPermission::allow("ProjectOwner")]);
    let admin = InteractionProps::master_admin(Some(U1));
    let master_key = InteractionProps::master_admin(None::<String>);
    for (table, name) in [("User", "name"), ("Project", "name"), ("Incident", "title")] {
        let table = find_table(table).ok_or(table)?;
        let of = |error: DbError| (error.http_status(), error.to_string());
        for (column, value) in [
            ("deletedAt", json!("2026-12-01T00:00:00.000Z")),
            ("deletedAt", Value::Null),
            ("version", json!(7)),
        ] {
            let edit = object(json!({ name: "Renamed", column: value }));
            let refusal = (
                400,
                format!(
                    "User is not allowed to update on {column} column of {}. No permission allows it: the column is changed by the server, not by a request.",
                    table.singular_name
                ),
            );
            for caller in [&admin, &master_key, &owner] {
                let before_hooks = rbac.check_update_system_columns(table, &edit, caller);
                assert_eq!(before_hooks.map_err(of), Err(refusal.clone()), "{column}");
            }
            for caller in [&admin, &master_key] {
                let after_hooks = rbac.check_update_permission(table, &Map::new(), &edit, caller);
                let refused = after_hooks.map(|_| ()).map_err(of);
                assert_eq!(refused, Err(refusal.clone()), "{column}");
            }
            let own = InteractionProps::root();
            rbac.check_update_system_columns(table, &edit, &own)?;
            rbac.check_update_permission(table, &Map::new(), &edit, &own)?;
        }
        let renamed = object(json!({ name: "Renamed" }));
        rbac.check_update_system_columns(table, &renamed, &admin)?;
        rbac.check_update_permission(table, &Map::new(), &renamed, &admin)?;
    }
    Ok(())
}

#[test]
fn table_wide_block_overrides_allow_and_wildcards_work() -> Result<(), Box<dyn std::error::Error>> {
    let rbac = RbacEngine::new();
    let incident = find_table("Incident").ok_or("Incident")?;

    // Table-wide block on ReadProjectIncident overrides ProjectOwner allow, naming permission & team!
    let blocked_props = user_with_perms(
        P1,
        vec![
            UserPermission::allow("ProjectOwner"),
            UserPermission::block("ReadProjectIncident").with_team(T1, Some("Contractors")),
        ],
    );
    let err = rbac
        .check_query_permissions(
            incident,
            &Map::new(),
            None,
            None,
            &blocked_props,
            DatabaseRequestType::Read,
            None,
        )
        .err()
        .ok_or("expected block")?;
    assert_eq!(err.http_status(), 422);
    // The block is named before the columns of the query are looked at, whose `projectId` it takes
    // away too: by the permission's title and the team (#13941, #18974).
    let named = "You are not authorized to read Incident because Read Incident is in the \"Contractors\" team's permission block list.";
    assert_eq!(err.to_string(), named);
    // The table's own check says the same.
    let held_blocked = RbacEngine::held_permissions_for(&blocked_props, Some(P1));
    let tbl_err = rbac
        .check_table_permission(
            incident,
            &blocked_props,
            DatabaseRequestType::Read,
            &held_blocked,
        )
        .err()
        .ok_or("expected table block")?;
    assert_eq!(tbl_err.to_string(), named);

    // Operational wildcard ReadAllOperationalResources grants read on Incident
    let wc_props = user_with_perms(
        P1,
        vec![UserPermission::allow("ReadAllOperationalResources")],
    );
    assert!(rbac
        .check_query_permissions(
            incident,
            &Map::new(),
            None,
            None,
            &wc_props,
            DatabaseRequestType::Read,
            None
        )
        .is_ok());

    // Block on wildcard disables only wildcard, NOT explicit ReadProjectIncident!
    let wc_blocked_with_explicit = user_with_perms(
        P1,
        vec![
            UserPermission::allow("ReadAllOperationalResources"),
            UserPermission::block("ReadAllOperationalResources"),
            UserPermission::allow("ReadProjectIncident"),
        ],
    );
    assert!(rbac
        .check_query_permissions(
            incident,
            &Map::new(),
            None,
            None,
            &wc_blocked_with_explicit,
            DatabaseRequestType::Read,
            None
        )
        .is_ok());

    // Read-for-Write: EditProjectIncident without ReadProjectIncident fails 422!
    let edit_only = user_with_perms(P1, vec![UserPermission::allow("EditProjectIncident")]);
    let rfw = rbac
        .check_update_permission(
            incident,
            &Map::new(),
            json!({"title": "x"}).as_object().ok_or("obj")?,
            &edit_only,
        )
        .err()
        .ok_or("expected read-for-write refusal")?;
    assert_eq!(rfw.http_status(), 422);

    Ok(())
}

#[test]
fn label_blocks_label_grants_owned_scope_and_parent_inheritance(
) -> Result<(), Box<dyn std::error::Error>> {
    let rbac = RbacEngine::new();
    let incident = find_table("Incident").ok_or("Incident")?;
    let inc_feed = find_table("IncidentFeed").ok_or("IncidentFeed")?;
    let probe = find_table("Probe").ok_or("Probe")?;

    // Caller is in Team T1 & Team T2, BUT Owned grant is ONLY on Team T1!
    // Plus label grant on L1 AND labelled block on L2.
    let props = user_with_perms(
        P1,
        vec![
            UserPermission::allow("ReadProjectIncident").with_labels([L1]),
            UserPermission::allow("ReadProjectIncident")
                .with_scope(PermissionScope::Owned)
                .with_team(T1, Some("SRE")),
            UserPermission::block("ReadProjectIncident").with_labels([L2]),
        ],
    );

    let res = rbac.check_query_permissions(
        incident,
        &Map::new(),
        None,
        None,
        &props,
        DatabaseRequestType::Read,
        None,
    )?;
    assert_eq!(res.branches.len(), 1);
    let mut binder = ParamBinder::new();
    let mut sqls = Vec::new();
    for p in &res.branches[0].scope_predicates {
        sqls.push(p.compile("t0", &mut binder)?);
    }
    let joined = sqls.join(" AND ");
    assert!(joined.contains("NOT EXISTS (SELECT 1 FROM \"IncidentLabel\""));
    assert!(joined.contains(" OR "));
    assert!(joined.contains("IncidentOwnerTeam"));
    let params = binder.into_params();
    let t1_uuid = validate_uuid(T1)?;
    let t2_uuid = validate_uuid(T2)?;
    // Strictly uses grant-row team T1, NEVER non-granting team T2!
    assert!(params
        .iter()
        .any(|p| matches!(p, crate::query::SqlParam::UuidArray(v) if v.contains(&t1_uuid) && !v.contains(&t2_uuid))));

    // @CanAccessIfCanReadOn: IncidentFeed inherits Incident's label & owned scope!
    let feed_props = user_with_perms(
        P1,
        vec![
            UserPermission::allow("ReadIncidentFeed"),
            UserPermission::allow("ReadProjectIncident").with_labels([L1]),
            UserPermission::block("ReadProjectIncident").with_labels([L2]),
        ],
    );
    let feed_res = rbac.check_query_permissions(
        inc_feed,
        &Map::new(),
        None,
        None,
        &feed_props,
        DatabaseRequestType::Read,
        None,
    )?;
    let mut fb = ParamBinder::new();
    let fsql = feed_res.branches[0].scope_predicates[0].compile("t0", &mut fb)?;
    assert!(fsql.contains("EXISTS (SELECT 1 FROM \"Incident\""));
    assert!(fsql.contains("IncidentLabel"));

    // owned_scope_leaves_reads: Probe leaves reads open on Owned scope, narrows Update!
    let probe_props = user_with_perms(
        P1,
        vec![
            UserPermission::allow("ReadProjectProbe")
                .with_scope(PermissionScope::Owned)
                .with_team(T1, Some("Infra")),
            UserPermission::allow("EditProjectProbe")
                .with_scope(PermissionScope::Owned)
                .with_team(T1, Some("Infra")),
        ],
    );
    let p_read = rbac.check_query_permissions(
        probe,
        &Map::new(),
        None,
        None,
        &probe_props,
        DatabaseRequestType::Read,
        None,
    )?;
    assert!(p_read.branches[0].scope_predicates.is_empty());
    let name_only = json!({"name": "p"});
    let name_only = name_only.as_object().ok_or("obj")?;
    let p_upd = rbac.check_query_permissions(
        probe,
        &Map::new(),
        None,
        None,
        &probe_props,
        DatabaseRequestType::Update,
        Some(name_only),
    )?;
    assert!(!p_upd.branches[0].scope_predicates.is_empty());

    Ok(())
}

#[test]
fn billing_gates_multi_tenant_withholding_create_update_and_sort(
) -> Result<(), Box<dyn std::error::Error>> {
    let rbac = RbacEngine::new();
    let incident = find_table("Incident").ok_or("Incident")?;
    let ai_agent = find_table("AIAgent").ok_or("AIAgent")?;
    let user_sms = find_table("UserSMS").ok_or("UserSMS")?;

    // 1. Billing unpaid 402
    let mut unpaid = user_with_perms(P1, vec![UserPermission::allow("ProjectOwner")]);
    unpaid.is_subscription_unpaid = true;
    assert_eq!(
        rbac.check_query_permissions(
            incident,
            &Map::new(),
            None,
            None,
            &unpaid,
            DatabaseRequestType::Read,
            None
        )
        .err()
        .ok_or("402")?
        .http_status(),
        402
    );

    // 2. Plan gate 402 + downgrade leftovers disable-only update allowed
    let project_sso = find_table("ProjectSSO").ok_or("ProjectSSO")?;
    let mut free_props = user_with_perms(P1, vec![UserPermission::allow("ProjectOwner")]);
    free_props.current_plan = Some(PlanType::Free);
    assert_eq!(
        rbac.check_create_permission(ai_agent, &Map::new(), &free_props, vec![])
            .err()
            .ok_or("402")?
            .http_status(),
        402
    );
    assert!(rbac
        .check_update_permission(
            project_sso,
            &Map::new(),
            json!({"isEnabled": false}).as_object().ok_or("obj")?,
            &free_props,
        )
        .is_ok());

    // 3. Multi-tenant read fan-out + reject multi-tenant writes (400) + skip SSO-awaited projects
    let mut mt = InteractionProps::for_user(U1, None::<String>);
    mt.is_multi_tenant_request = true;
    mt.user_global_access_permission = Some(UserGlobalAccessPermission {
        project_ids: vec![P1.into(), P2.into()],
        global_permissions: vec!["CurrentUser".into()],
    });
    mt.user_tenant_access_permission.insert(
        P1.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ReadProjectIncident")],
            is_sso_sign_in_awaited: false,
        },
    );
    mt.user_tenant_access_permission.insert(
        P2.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ReadProjectIncident")],
            is_sso_sign_in_awaited: true,
        },
    );
    let mt_res = rbac.check_query_permissions(
        incident,
        &Map::new(),
        None,
        None,
        &mt,
        DatabaseRequestType::Read,
        None,
    )?;
    assert_eq!(mt_res.branches.len(), 1);
    assert_eq!(mt_res.branches[0].query["projectId"], json!(P1));
    assert_eq!(
        rbac.check_query_permissions(
            incident,
            &Map::new(),
            None,
            None,
            &mt,
            DatabaseRequestType::Delete,
            None
        )
        .err()
        .ok_or("400")?
        .http_status(),
        400
    );

    // 4. A read that names P2 reads P1, the project of the request
    let p1_owner = user_with_perms(P1, vec![UserPermission::allow("ProjectOwner")]);
    let p2_query = json!({"projectId": P2});
    let p2_query = p2_query.as_object().ok_or("obj")?;
    let xtenant = rbac.check_query_permissions(
        incident,
        p2_query,
        None,
        None,
        &p1_owner,
        DatabaseRequestType::Read,
        None,
    )?;
    assert_eq!(xtenant.branches[0].query["projectId"], json!(P1));
    assert!(xtenant.branches[0].scope_predicates.is_empty());

    // 5. Create strips server-owned & retired columns into fields_left_out; Update refuses them 400!
    let incident_data =
        json!({"title": "DB down", "createdAt": "2026-01-01", "deletedByUserId": U1});
    let incident_data = incident_data.as_object().ok_or("obj")?;
    let create_res = rbac.check_create_permission(incident, incident_data, &p1_owner, vec![])?;
    assert!(!create_res.data.contains_key("createdAt"));
    assert!(!create_res.data.contains_key("deletedByUserId"));
    assert_eq!(create_res.data["projectId"], json!(P1));
    assert!(create_res
        .fields_left_out
        .contains(&"createdAt".to_string()));
    assert!(create_res
        .fields_left_out
        .contains(&"deletedByUserId".to_string()));

    assert_eq!(
        rbac.check_update_permission(
            incident,
            &Map::new(),
            json!({"createdAt": "2026-01-01"})
                .as_object()
                .ok_or("obj")?,
            &p1_owner
        )
        .err()
        .ok_or("400")?
        .http_status(),
        400
    );

    // 6. Per-record column withholding
    let mut plan = ColumnWithholdingPlan::default();
    plan.columns_kept_to_labels
        .insert("postmortemNote".to_string(), vec![validate_uuid(L1)?]);
    plan.columns_kept_to_owners.insert(
        "remediationNotes".to_string(),
        (Some(validate_uuid(U1)?), vec![validate_uuid(T1)?]),
    );

    let mut row = json!({
        "_id": P1,
        "postmortemNote": "secret note",
        "rootCause": "read by everybody",
        "remediationNotes": "owner only"
    })
    .as_object()
    .cloned()
    .ok_or("obj")?;
    plan.apply_to_row(&mut row, &[validate_uuid(L2)?], &[], &[validate_uuid(T2)?]);
    assert!(!row.contains_key("postmortemNote"));
    assert!(row.contains_key("rootCause"));
    assert!(!row.contains_key("remediationNotes"));

    // OwnerOnly write targeting another user refused 422
    let sms_owner = user_with_perms(P1, vec![UserPermission::allow("ProjectOwner")]);
    assert_eq!(
        rbac.check_create_permission(
            user_sms,
            json!({"userId": U2, "phone": "+1555"})
                .as_object()
                .ok_or("obj")?,
            &sms_owner,
            vec![]
        )
        .err()
        .ok_or("422")?
        .http_status(),
        422
    );

    // 7. SortValidator refuses sorting on secret/encrypted column & without_unreadable_columns strips unreadable
    let code_repo = find_table("CodeRepository").ok_or("CodeRepository")?;
    let held = RbacEngine::held_permissions_for(&p1_owner, Some(P1));
    assert!(rbac
        .check_sort_permission(
            code_repo,
            json!({"secretToken": 1}).as_object().ok_or("obj")?,
            &p1_owner,
            &held
        )
        .is_err());

    let viewer = user_with_perms(P1, vec![UserPermission::allow("Viewer")]);
    let filtered_sel = rbac.without_unreadable_columns(
        code_repo,
        json!({"_id": true, "name": true, "secretToken": true})
            .as_object()
            .ok_or("obj")?,
        &viewer,
    );
    assert!(filtered_sel.contains_key("_id"));
    assert!(filtered_sel.contains_key("name"));
    assert!(!filtered_sel.contains_key("secretToken"));

    Ok(())
}

#[test]
fn exhaustive_rbac_security_matrix() -> Result<(), Box<dyn std::error::Error>> {
    let rbac = RbacEngine::new();
    let incident = find_table("Incident").ok_or("Incident")?;
    let team = find_table("Team").ok_or("Team")?;
    let user_tbl = find_table("User").ok_or("User")?;
    let code_repo = find_table("CodeRepository").ok_or("CodeRepository")?;
    let user_sms = find_table("UserSMS").ok_or("UserSMS")?;

    // 2. Root & MasterAdmin auto-pin explicit tenant_id when single-tenant
    let mut root_p1 = InteractionProps::root();
    root_p1.tenant_id = Some(P1.into());
    let r_res = rbac.check_query_permissions(
        incident,
        &Map::new(),
        None,
        None,
        &root_p1,
        DatabaseRequestType::Read,
        None,
    )?;
    assert_eq!(r_res.branches[0].query["projectId"], json!(P1));
    let rc_res = rbac.check_create_permission(incident, &Map::new(), &root_p1, vec![])?;
    assert_eq!(rc_res.data["projectId"], json!(P1));
    assert_eq!(
        rbac.without_unreadable_columns(
            code_repo,
            json!({"secretToken": true}).as_object().ok_or("obj")?,
            &root_p1
        ),
        json!({"secretToken": true})
            .as_object()
            .cloned()
            .ok_or("obj")?
    );

    // 3. CurrentUser self-pin on User table & cross-user refusal (422)
    let u1_props = InteractionProps::for_user(U1, None::<String>);
    let self_res = rbac.check_query_permissions(
        user_tbl,
        &Map::new(),
        None,
        None,
        &u1_props,
        DatabaseRequestType::Read,
        None,
    )?;
    assert_eq!(self_res.branches[0].query["_id"], json!(U1));
    assert_eq!(
        rbac.check_query_permissions(
            user_tbl,
            json!({"_id": U2}).as_object().ok_or("obj")?,
            None,
            None,
            &u1_props,
            DatabaseRequestType::Read,
            None,
        )
        .err()
        .ok_or("422")?
        .http_status(),
        422
    );

    // Multi-tenant fallback to CurrentUser on user-scoped table without tenants (TeamMember!)
    let team_member_tbl = find_table("TeamMember").ok_or("TeamMember")?;
    let mut mt_user = InteractionProps::for_user(U1, None::<String>);
    mt_user.is_multi_tenant_request = true;
    let mt_self = rbac.check_query_permissions(
        team_member_tbl,
        &Map::new(),
        None,
        None,
        &mt_user,
        DatabaseRequestType::Read,
        None,
    )?;
    assert_eq!(mt_self.branches[0].query["userId"], json!(U1));
    // Multi-tenant refused on table with is_multi_tenant_query_allowed == false (e.g. CodeRepository)
    assert!(!code_repo.is_multi_tenant_query_allowed);
    assert_eq!(
        rbac.check_query_permissions(
            code_repo,
            &Map::new(),
            None,
            None,
            &mt_user,
            DatabaseRequestType::Read,
            None
        )
        .err()
        .ok_or("400")?
        .http_status(),
        400
    );

    // Tenantless user cannot query tenant-required table Incident -> 422
    assert_eq!(
        rbac.check_query_permissions(
            incident,
            &Map::new(),
            None,
            None,
            &u1_props,
            DatabaseRequestType::Read,
            None
        )
        .err()
        .ok_or("422")?
        .http_status(),
        422
    );

    // 4. QueryPermission checks across MultiSearch, FilterGroups, OwnedBy, LinkedTo, nested M2O,
    // secret column query refusal, blocked column query refusal, and unreadable column refusal
    let owner = user_with_perms(P1, vec![UserPermission::allow("ProjectOwner")]);
    assert!(rbac
        .check_query_permissions(
            incident,
            json!({
                "_ms": {"_type": "MultiSearch", "value": "x", "fields": ["title"]},
                "filterGroups": {"_type": "FilterGroups", "match": "AnyOf", "groups": [{"title": "a"}]},
                "owners": {"_type": "OwnedBy", "match": "AnyOwner"},
                "linkedTo": {"_type": "LinkedTo", "match": "AnyOf", "relations": {"labels": [L1], "projectId": [P1]}},
                "project": {"name": "Prod"}
            })
            .as_object()
            .ok_or("obj")?,
            None,
            None,
            &owner,
            DatabaseRequestType::Read,
            None,
        )
        .is_ok());

    // LinkedTo on Team.members checks TeamMember read permission!
    assert!(rbac
        .check_query_permissions(
            team,
            json!({"linkedTo": {"_type": "LinkedTo", "match": "AnyOf", "relations": {"members": [U1]}}})
                .as_object()
                .ok_or("obj")?,
            None,
            None,
            &owner,
            DatabaseRequestType::Read,
            None,
        )
        .is_ok());

    // Secret/encrypted column query refused even for ProjectOwner!
    assert_eq!(
        rbac.check_query_permissions(
            code_repo,
            json!({"secretToken": "x"}).as_object().ok_or("obj")?,
            None,
            None,
            &owner,
            DatabaseRequestType::Read,
            None,
        )
        .err()
        .ok_or("422")?
        .http_status(),
        422
    );

    // Viewer cannot query or select secretToken on CodeRepository
    let viewer = user_with_perms(P1, vec![UserPermission::allow("Viewer")]);
    assert_eq!(
        rbac.check_query_permissions(
            code_repo,
            &Map::new(),
            json!({"secretToken": true}).as_object(),
            None,
            &viewer,
            DatabaseRequestType::Read,
            None,
        )
        .err()
        .ok_or("422")?
        .http_status(),
        422
    );

    // Table-wide block on column permission blocks Query, Select, and Sort!
    let col_blocked = user_with_perms(
        P1,
        vec![
            UserPermission::allow("ProjectOwner"),
            UserPermission::block("ReadProjectIncident").with_team(T1, Some("SecOps")),
        ],
    );
    let held_blk = RbacEngine::held_permissions_for(&col_blocked, Some(P1));
    assert!(rbac
        .check_query_columns_permission(
            incident,
            json!({"title": "x"}).as_object().ok_or("obj")?,
            &col_blocked,
            &held_blk
        )
        .is_err());
    assert!(rbac
        .check_select_permission(
            incident,
            json!({"title": true}).as_object().ok_or("obj")?,
            &col_blocked,
            &held_blk
        )
        .is_err());
    assert!(rbac
        .check_sort_permission(
            incident,
            json!({"title": 1}).as_object().ok_or("obj")?,
            &col_blocked,
            &held_blk
        )
        .is_err());

    // Read-for-Write with blocked Read permission
    let rfw_blocked = user_with_perms(
        P1,
        vec![
            UserPermission::allow("EditProjectIncident"),
            UserPermission::block("ReadProjectIncident").with_team(T1, Some("Audit")),
        ],
    );
    assert_eq!(
        rbac.check_update_permission(
            incident,
            &Map::new(),
            json!({"title": "x"}).as_object().ok_or("obj")?,
            &rfw_blocked
        )
        .err()
        .ok_or("422")?
        .http_status(),
        422
    );

    // 5. SelectPermission with nested relation: every record these grants read shows its title
    let scoped_col_reader = user_with_perms(
        P1,
        vec![
            UserPermission::allow("ReadProjectIncident")
                .with_scope(PermissionScope::Labels)
                .with_labels([L1]),
            UserPermission::allow("ReadProjectIncident")
                .with_scope(PermissionScope::Owned)
                .with_team(T1, Some("SRE")),
            UserPermission::block("ReadProjectIncident").with_labels([L2]),
            UserPermission::allow("ReadProject"),
        ],
    );
    let held_sc = RbacEngine::held_permissions_for(&scoped_col_reader, Some(P1));
    let title_select = json!({"title": true, "project": {"name": true}});
    let title_select = title_select.as_object().ok_or("obj")?;
    let wh = rbac.check_select_permission(incident, title_select, &scoped_col_reader, &held_sc)?;
    assert!(wh.is_empty());

    // A column read on fewer of the records stays on those carrying the label OR owned.
    let monitor = find_table("Monitor").ok_or("Monitor")?;
    let mut rows = reads_the_address_on(L1);
    rows.push(
        UserPermission::allow("EditProjectMonitor")
            .with_scope(PermissionScope::Owned)
            .with_team(T1, Some("SRE")),
    );
    let address_reader = user_with_perms(P1, rows);
    let held_address = RbacEngine::held_permissions_for(&address_reader, Some(P1));
    let address = object(json!({"name": true, EMAIL_ADDRESS: true}));
    let wh = rbac.check_select_permission(monitor, &address, &address_reader, &held_address)?;
    for (labels, owners, shown) in [
        (vec![validate_uuid(L1)?], vec![], true),
        (vec![], vec![validate_uuid(U1)?], true),
        (vec![validate_uuid(L2)?], vec![validate_uuid(U2)?], false),
    ] {
        let mut row = object(json!({"_id": P1, "name": "Checkout", EMAIL_ADDRESS: "checkout"}));
        wh.apply_to_row(&mut row, &labels, &owners, &[]);
        assert_eq!(row.contains_key(EMAIL_ADDRESS), shown);
        assert_eq!(row["name"], json!("Checkout"));
    }

    // without_unreadable_columns keeps relations the caller may read (including `labels`,
    // whose read list accepts ReadProjectIncident) and strips unreadable columns/relations.
    let cleaned_rel = rbac.without_unreadable_columns(
        incident,
        json!({"_id": true, "project": {"name": true}, "labels": true, "aiInvestigationDecision": true})
            .as_object()
            .ok_or("obj")?,
        &scoped_col_reader,
    );
    assert!(cleaned_rel.contains_key("project"));
    assert!(cleaned_rel.contains_key("labels"));
    assert!(!cleaned_rel.contains_key("aiInvestigationDecision"));

    // 6. CreatePermission & UpdatePermission edge rejections
    // Multi-tenant create -> 400
    assert_eq!(
        rbac.check_create_permission(incident, &Map::new(), &mt_user, vec![])
            .err()
            .ok_or("400")?
            .http_status(),
        400
    );
    // Another project's id on a create -> saved in the request's project
    for named in [
        json!(P2),
        json!({ "_type": "ObjectID", "value": P2 }),
        json!("my-project"),
    ] {
        let sent = object(json!({ "projectId": named, "title": "cross" }));
        let created = rbac.check_create_permission(incident, &sent, &owner, vec![])?;
        assert_eq!(created.data["projectId"], json!(P1), "{named}");
        assert!(created.fields_left_out.is_empty());
    }
    // An unknown column is left out of a create, and refused in an update -> 400
    let created = rbac.check_create_permission(
        incident,
        json!({"title": "t", "bogusColumn": 1})
            .as_object()
            .ok_or("obj")?,
        &owner,
        vec![],
    )?;
    assert_eq!(created.data.get("title"), Some(&json!("t")));
    assert!(!created.data.contains_key("bogusColumn"));
    assert!(created.fields_left_out.is_empty());
    assert_eq!(
        rbac.check_update_permission(
            incident,
            &Map::new(),
            json!({"bogusColumn": 1}).as_object().ok_or("obj")?,
            &owner
        )
        .err()
        .ok_or("400")?
        .http_status(),
        400
    );
    // Cannot modify _id or projectId on update -> 400
    assert_eq!(
        rbac.check_update_permission(
            incident,
            &Map::new(),
            json!({"_id": P2}).as_object().ok_or("obj")?,
            &owner
        )
        .err()
        .ok_or("400")?
        .http_status(),
        400
    );
    assert_eq!(
        rbac.check_update_permission(
            incident,
            &Map::new(),
            json!({"projectId": P2}).as_object().ok_or("obj")?,
            &owner
        )
        .err()
        .ok_or("400")?
        .http_status(),
        400
    );
    // Create column blocked & update column blocked -> 422
    let create_blk = user_with_perms(
        P1,
        vec![
            UserPermission::allow("ProjectOwner"),
            UserPermission::block("CreateProjectIncident").with_team(T1, Some("Freeze")),
        ],
    );
    assert_eq!(
        rbac.check_create_permission(
            incident,
            json!({"title": "x"}).as_object().ok_or("obj")?,
            &create_blk,
            vec![]
        )
        .err()
        .ok_or("422")?
        .http_status(),
        422
    );
    // API key (no user_id) cannot write @OwnerOnlyColumn
    let mut api_owner = InteractionProps::for_api_key(P1, U1, Some("Key"));
    api_owner.user_tenant_access_permission.insert(
        P1.into(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
    );
    assert_eq!(
        rbac.check_create_permission(
            user_sms,
            json!({"phone": "+1555000"}).as_object().ok_or("obj")?,
            &api_owner,
            vec![]
        )
        .err()
        .ok_or("422")?
        .http_status(),
        422
    );

    // is_disable_only_update edge cases
    assert!(!is_disable_only_update(None));
    assert!(!is_disable_only_update(Some(&Map::new())));
    assert!(!is_disable_only_update(
        json!({"isEnabled": true}).as_object()
    ));
    assert!(is_disable_only_update(
        json!({"disableActiveMonitoring": true, "isEnabled": false}).as_object()
    ));

    Ok(())
}

/// A model whose parent read is optional (Node's `isParentReadOptional`) is read by its own
/// rule by a caller who reads no parent, while a block on the parent's read still refuses;
/// any other model read through a parent refuses such a caller. `is_held_to_parent_read`
/// says which, as Node's `isHeldToParentRead` does.
#[test]
fn a_parent_read_is_optional_only_where_nodes_model_says_so(
) -> Result<(), Box<dyn std::error::Error>> {
    let rbac = RbacEngine::new();
    let read = DatabaseRequestType::Read;
    let rules = find_table("MetricPipelineRule").ok_or("MetricPipelineRule")?;
    let services = find_table("Service").ok_or("Service")?;
    let reads_rules = UserPermission::allow("ReadProjectMetricPipelineRule");

    // No service read: the rules by their own rule.
    let rule_reader = user_with_perms(P1, vec![reads_rules.clone()]);
    assert!(!rbac.is_held_to_parent_read(rules, services, &rule_reader, read)?);
    let checked =
        rbac.check_query_permissions(rules, &Map::new(), None, None, &rule_reader, read, None)?;
    assert!(checked
        .branches
        .iter()
        .all(|branch| branch.scope_predicates.is_empty()));

    // A service read: held to it. A block on it: refused.
    let both = vec![reads_rules.clone(), UserPermission::allow("ReadService")];
    let service_reader = user_with_perms(P1, both);
    assert!(rbac.is_held_to_parent_read(rules, services, &service_reader, read)?);
    let mut block = UserPermission::allow("ReadService");
    block.is_block_permission = true;
    let blocked = user_with_perms(P1, vec![reads_rules, block]);
    assert!(matches!(
        rbac.is_held_to_parent_read(rules, services, &blocked, read),
        Err(DbError::NotAuthorized(_))
    ));

    // A model whose parent read is not optional: refused without it.
    let scim = find_table("StatusPageSCIM").ok_or("StatusPageSCIM")?;
    let pages = find_table("StatusPage").ok_or("StatusPage")?;
    let scim_reader = user_with_perms(P1, vec![UserPermission::allow("ReadStatusPageSSO")]);
    let refusal = rbac.is_held_to_parent_read(scim, pages, &scim_reader, read);
    assert!(
        matches!(&refusal, Err(DbError::NotAuthorized(message))
            if message.starts_with("You do not have permissions to read ")),
        "{refusal:?}"
    );
    assert!(matches!(
        rbac.check_query_permissions(scim, &Map::new(), None, None, &scim_reader, read, None),
        Err(DbError::NotAuthorized(_))
    ));
    Ok(())
}

/// An AI insight is read by what it is about (#18911). A grant limited to labels reaches it through
/// the record that carries one, and where that is of a kind no label sets apart; a block with
/// labels leaves it out through the record, and where it does not say what it is about.
#[test]
fn an_insight_is_read_by_the_labels_of_what_it_is_about() -> Result<(), Box<dyn std::error::Error>>
{
    let rbac = RbacEngine::new();
    let insights = find_table("AIInsight").ok_or("AIInsight")?;
    let props = user_with_perms(P1, Vec::new());
    let scope = |rows: Vec<UserPermission>| {
        let held = HeldPermissions::from_rows(&rows, &[]);
        rbac.build_record_scope_predicates(insights, &props, DatabaseRequestType::Read, &held)
    };
    let label_tables = |kinds: &[LabelJoin]| -> Vec<String> {
        kinds.iter().map(|kind| kind.join_table.clone()).collect()
    };
    let member = || UserPermission::allow("ProjectMember");
    assert_eq!(scope(vec![member()])?, Vec::new());

    let granted = scope(vec![member().with_labels([L1])])?;
    let [ScopePredicate::Or(ways)] = &granted[..] else {
        return Err(format!("{granted:?}").into());
    };
    let (of_no_label, through) = ways.split_first().ok_or("no way")?;
    assert_eq!(
        *of_no_label,
        ScopePredicate::ColumnIn {
            column: "resourceType".to_string(),
            values: vec!["DataPipeline".to_string(), "Project".to_string()],
        }
    );
    let mut by_column = HashMap::new();
    for way in through {
        let ScopePredicate::KeyLinkedToAnyLabel {
            column,
            kinds,
            label_ids,
        } = way
        else {
            return Err(format!("{way:?}").into());
        };
        assert_eq!(*label_ids, [uuid(L1)?]);
        by_column.insert(column.as_str(), label_tables(kinds));
    }
    let columns: BTreeSet<&str> = by_column.keys().copied().collect();
    let named = BTreeSet::from(["dataStoreId", "resourceId", "telemetryServiceId"]);
    assert_eq!(columns, named);
    assert_eq!(by_column["dataStoreId"], ["DataStoreLabel"]);
    for labels in [
        "ServiceLabel",
        "HostLabel",
        "RumApplicationLabel",
        "DatabaseServerLabel",
        "CloudAccountLabel",
    ] {
        assert!(
            by_column["resourceId"].contains(&labels.to_string()),
            "{labels}"
        );
    }

    let blocked = UserPermission::block("ProjectMember").with_labels([L2]);
    let left = scope(vec![member(), blocked])?;
    let says_a_kind = left.iter().find_map(|condition| match condition {
        ScopePredicate::ColumnIn { column, values } => Some((column.as_str(), values.len())),
        _ => None,
    });
    assert_eq!(says_a_kind, Some(("resourceType", 25)));
    let weighed: BTreeSet<&str> = left
        .iter()
        .filter_map(|condition| match condition {
            ScopePredicate::KeyLinkedToNoLabel { column, .. } => Some(column.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(weighed, named);
    Ok(())
}

/// A record that belongs to one without labels goes with the labelled record that one names, on the
/// record's own permission, and a role that reads both asks for it once.
#[test]
fn a_record_goes_with_what_the_unlabelled_one_it_belongs_to_names(
) -> Result<(), Box<dyn std::error::Error>> {
    let rbac = RbacEngine::new();
    let props = user_with_perms(P1, Vec::new());
    let scope = |table: &'static str, rows: &[UserPermission]| {
        let table = find_table(table).ok_or(table)?;
        let held = HeldPermissions::from_rows(rows, &[]);
        rbac.build_record_scope_predicates(table, &props, DatabaseRequestType::Read, &held)
            .map_err(Box::<dyn std::error::Error>::from)
    };
    let following = |column: &str, table: &str, parent_predicates| ScopePredicate::ParentReadable {
        child_fk_column: column.to_string(),
        parent_table: table.to_string(),
        parent_predicates,
    };
    let of_the_case = |predicates| following("securityCaseId", "SecurityCase", predicates);
    let incidents = || {
        vec![LabelJoin {
            join_table: "IncidentLabel".to_string(),
            source_fk: "incidentId".to_string(),
            target_fk: "labelId".to_string(),
        }]
    };
    let none_of_incident = ScopePredicate::AllColumnsNull(vec!["incidentId".to_string()]);
    let of_no_label = |label: &str| -> Result<ScopePredicate, uuid::Error> {
        Ok(ScopePredicate::KeyLinkedToNoLabel {
            column: "incidentId".to_string(),
            kinds: incidents(),
            label_ids: vec![uuid(label)?],
        })
    };
    let reads = |permission: &str| UserPermission::allow(permission);
    let reads_cases = reads("ReadSecurityCase");

    // A block on the notes' own permission: the case's incident carries none of its labels.
    let blocked = UserPermission::block("ReadSecurityCaseNote").with_labels([L2]);
    let notes = [reads("ReadSecurityCaseNote"), blocked, reads_cases.clone()];
    let expected = of_the_case(vec![of_no_label(L2)?]);
    assert_eq!(scope("SecurityCaseNote", &notes)?, vec![expected.clone()]);

    // A grant: the case's incident carries one, or the case names none.
    let limited = reads("ReadSecurityCaseNote").with_labels([L1]);
    let carrying_one = ScopePredicate::KeyLinkedToAnyLabel {
        column: "incidentId".to_string(),
        kinds: incidents(),
        label_ids: vec![uuid(L1)?],
    };
    let granted = ScopePredicate::Or(vec![none_of_incident, carrying_one]);
    assert_eq!(
        scope("SecurityCaseNote", &[limited, reads_cases])?,
        vec![of_the_case(vec![granted])]
    );

    // A role that reads the case and its notes narrows both the same way.
    let role = [
        UserPermission::allow("SecurityViewer"),
        UserPermission::block("SecurityViewer").with_labels([L2]),
    ];
    assert_eq!(scope("SecurityCaseNote", &role)?, vec![expected.clone()]);

    // What enforces a block goes with the block's case. A block of no case belongs to the project.
    let of_a_block = vec![ScopePredicate::Or(vec![
        ScopePredicate::AllColumnsNull(vec!["securityCaseId".to_string()]),
        expected,
    ])];
    assert_eq!(scope("SecurityBlock", &role)?, of_a_block);
    let enforcements = scope("SecurityBlockEnforcement", &role)?;
    let of_the_block = following("securityBlockId", "SecurityBlock", of_a_block);
    assert!(enforcements.contains(&of_the_block), "{enforcements:?}");
    Ok(())
}

/// Announcements, read through the status pages they are on: within the caller's read of
/// status pages - on one they read, on none their block on reading pages takes away - and
/// refused without one, as Node's `BasePermission` holds them. A grant on announcements
/// limited to labels reaches those on a page carrying one. A page that is deleted keeps them from
/// whoever it did before.
#[test]
fn rows_read_through_a_list_of_parents_keep_to_the_parents_read(
) -> Result<(), Box<dyn std::error::Error>> {
    let rbac = RbacEngine::new();
    let announcements = find_table("StatusPageAnnouncement").ok_or("StatusPageAnnouncement")?;
    let props = user_with_perms(P1, Vec::new());
    let read = DatabaseRequestType::Read;
    let on = |parent_predicates, on_one, is_live| ScopePredicate::ParentListReadable {
        join_table: "AnnouncementStatusPage".to_string(),
        child_fk: "announcementId".to_string(),
        parent_fk: "statusPageId".to_string(),
        parent_table: "StatusPage".to_string(),
        parent_predicates,
        on_one,
        is_live,
    };
    let carrying = |label: &str| -> Result<Vec<ScopePredicate>, uuid::Error> {
        Ok(vec![ScopePredicate::HasAnyLabel {
            join_table: "StatusPageLabel".to_string(),
            source_fk: "statusPageId".to_string(),
            target_fk: "labelId".to_string(),
            label_ids: vec![uuid(label)?],
        }])
    };
    let [of_deleted, row, label] =
        ["ou_deleted_resource_labels", "resource_id", "label_id"].map(str::to_string);
    let blocked_of_deleted = ScopePredicate::NotHasAnyLabel {
        join_table: of_deleted.clone(),
        source_fk: row.clone(),
        target_fk: label.clone(),
        label_ids: vec![uuid(L2)?],
    };
    let reads = || UserPermission::allow("ReadStatusPageAnnouncement");
    let pages = || UserPermission::allow("ReadProjectStatusPage");
    let scope = |rows: Vec<UserPermission>| {
        let held = HeldPermissions::from_rows(&rows, &[]);
        rbac.build_record_scope_predicates(announcements, &props, read, &held)
    };

    assert_eq!(
        scope(vec![reads(), pages().with_labels([L1])])?,
        vec![on(carrying(L1)?, true, true)]
    );
    for blocked in ["ReadProjectStatusPage", "ReadStatusPageAnnouncement"] {
        let blocked = UserPermission::block(blocked).with_labels([L2]);
        assert_eq!(
            scope(vec![reads(), pages(), blocked])?,
            vec![on(carrying(L2)?, false, false), blocked_of_deleted.clone()]
        );
    }
    assert_eq!(scope(vec![reads(), pages()])?, Vec::new());
    // The announcements' own grant: the ones on a page carrying the label, and on no page, unless
    // they were on one that carried others.
    assert_eq!(
        scope(vec![reads().with_labels([L1]), pages()])?,
        vec![ScopePredicate::Or(vec![
            ScopePredicate::And(vec![
                ScopePredicate::AllColumnsNull(Vec::new()),
                on(Vec::new(), false, false),
                ScopePredicate::Or(vec![
                    ScopePredicate::LinkedToNothing {
                        join_table: of_deleted.clone(),
                        source_fk: row.clone(),
                    },
                    ScopePredicate::HasAnyLabel {
                        join_table: of_deleted,
                        source_fk: row,
                        target_fk: label,
                        label_ids: vec![uuid(L1)?],
                    },
                ]),
            ]),
            on(carrying(L1)?, true, false),
        ])]
    );
    assert!(matches!(
        scope(vec![reads()]),
        Err(DbError::NotAuthorized(_))
    ));
    Ok(())
}

#[test]
fn merged_column_lists_allow_rule_actor_and_working_hours_columns(
) -> Result<(), Box<dyn std::error::Error>> {
    let rbac = RbacEngine::new();
    let owner = user_with_perms(P1, vec![UserPermission::allow("ProjectOwner")]);
    let held_owner = RbacEngine::held_permissions_for(&owner, Some(P1));

    // 1. RuleBaseModel `criteria` and `emptiedLimits` (#13919)
    for rule_table in ["AIPostmortemRule", "AlertEpisodeLabelRule"] {
        let table = find_table(rule_table).ok_or(rule_table)?;
        let select = object(json!({ "criteria": true, "emptiedLimits": true }));
        rbac.check_select_permission(table, &select, &owner, &held_owner)?;
        rbac.check_query_columns_permission(
            table,
            &object(json!({ "criteria": "x", "emptiedLimits": "y" })),
            &owner,
            &held_owner,
        )?;
        let kept = rbac.without_unreadable_columns(table, &select, &owner);
        assert!(kept.contains_key("criteria"), "{rule_table}.criteria");
        assert!(
            kept.contains_key("emptiedLimits"),
            "{rule_table}.emptiedLimits"
        );
    }

    // 2. Record-actor columns and relation on any model (#13919), never readable by Public
    let incident = find_table("Incident").ok_or("Incident")?;
    let actor_select = object(json!({
        "createdByActorType": true,
        "createdByActorId": true,
        "lastModifiedAt": true,
        "lastModifiedByActorType": true,
        "lastModifiedByActorId": true,
        "lastModifiedByUserId": true,
        "lastModifiedByUser": { "name": true },
    }));
    rbac.check_select_permission(incident, &actor_select, &owner, &held_owner)?;
    let public = InteractionProps::public();
    let held_public = RbacEngine::held_permissions_for(&public, None);
    let status_page = find_table("StatusPage").ok_or("StatusPage")?;
    let pub_actor = rbac.check_select_permission(
        status_page,
        &object(json!({ "createdByActorType": true })),
        &public,
        &held_public,
    );
    assert!(
        pub_actor.is_err(),
        "Public must never read record-actor columns"
    );

    // 3. OnCallRuleBaseModel working-hours columns + relation (#13919)
    let on_call_rule = find_table("IncidentOnCallRule").ok_or("IncidentOnCallRule")?;
    let wh_select = object(json!({
        "whenToPage": true,
        "workingHours": true,
        "workingHoursTimezone": true,
        "workingHoursHolidayCalendarId": true,
        "workingHoursHolidayCalendar": { "name": true },
        "aiHoldTimeInMinutes": true,
        "pageAs": true,
    }));
    rbac.check_select_permission(on_call_rule, &wh_select, &owner, &held_owner)?;
    let wh_kept = rbac.without_unreadable_columns(on_call_rule, &wh_select, &owner);
    for key in [
        "whenToPage",
        "workingHours",
        "workingHoursTimezone",
        "workingHoursHolidayCalendarId",
        "workingHoursHolidayCalendar",
        "aiHoldTimeInMinutes",
        "pageAs",
    ] {
        assert!(wh_kept.contains_key(key), "missing {key}");
    }
    Ok(())
}

/// When a related record was made and last changed is read by who may read that record (#17317).
/// Its ID is read by everybody who reads the relation.
#[test]
fn a_related_records_times_are_read_by_who_may_read_the_record(
) -> Result<(), Box<dyn std::error::Error>> {
    let rbac = RbacEngine::new();
    let held_by_everybody = [
        "Public",
        "User",
        "CurrentUser",
        "UnAuthorizedSsoUser",
        "ProjectUser",
        "ProjectApiKey",
    ];
    let mut relations = 0;
    for table in ou_schema_ir::pg_tables() {
        for relation in table.relations() {
            let Some(target) = target_table_of(relation) else {
                continue;
            };
            let of_target = target.read_permissions();
            let of_relation =
                effective_relation_permissions(table, relation, DatabaseRequestType::Read);
            let of_the_relation_alone = of_relation
                .iter()
                .find(|reader| !of_target.contains(reader) && !held_by_everybody.contains(reader));
            let (Some(relation_reader), Some(target_reader)) =
                (of_the_relation_alone, of_target.first())
            else {
                continue;
            };
            if of_target
                .iter()
                .any(|reader| held_by_everybody.contains(reader))
            {
                continue;
            }
            relations += 1;
            let name = relation.property_name;
            let place = format!("{}.{name}", table.table_name);
            let permissions = [relation_reader, target_reader].map(|p| UserPermission::allow(*p));
            let relation_alone = user_with_perms(P1, permissions[..1].to_vec());
            let both = user_with_perms(P1, permissions.to_vec());
            let check = |props: &InteractionProps, column: &str| {
                let held = RbacEngine::held_permissions_for(props, Some(P1));
                let select = object(json!({ name: { column: true } }));
                rbac.check_select_permission(table, &select, props, &held)
                    .map(|_| ())
            };
            assert_eq!(check(&relation_alone, "_id"), Ok(()), "{place}");
            let times = ["createdAt", "updatedAt", "deletedAt", "version"];
            for time in times {
                let refused = check(&relation_alone, time)
                    .err()
                    .ok_or_else(|| place.clone())?;
                assert!(matches!(refused, DbError::NotAuthorized(_)), "{refused:?}");
                let words = format!("You do not have permissions to read {time} of ");
                assert!(
                    refused.to_string().starts_with(&words),
                    "{place}: {refused}"
                );
                assert_eq!(check(&both, time), Ok(()), "{place}.{time}");
            }
            let all: Map<String, Value> = times
                .iter()
                .chain(&["_id"])
                .map(|column| (column.to_string(), json!(true)))
                .collect();
            let select = object(json!({ name: all }));
            let kept = rbac.without_unreadable_columns(table, &select, &relation_alone);
            assert_eq!(
                Value::Object(kept),
                json!({ name: { "_id": true } }),
                "{place}"
            );
            let kept = rbac.without_unreadable_columns(table, &select, &both);
            assert_eq!(kept, select, "{place}");
        }
    }
    assert!(relations > 700, "{relations} relations");
    Ok(())
}

#[test]
fn relation_read_rules_honor_can_read_on_relation_query_and_column_readers(
) -> Result<(), Box<dyn std::error::Error>> {
    let rbac = RbacEngine::new();
    let monitor_probe = find_table("MonitorProbe").ok_or("MonitorProbe")?;

    // Caller can read MonitorProbe (and its `probe` relation) but NOT the `Probe` table.
    let mp_reader = user_with_perms(P1, vec![UserPermission::allow("ReadMonitorProbe")]);
    let held_mp = RbacEngine::held_permissions_for(&mp_reader, Some(P1));

    // `Probe.isGlobalProbe` has canReadOnRelationQuery=true, relationReaders=None, and own
    // read_permissions=[] -> every reader of `probe` may read it through the relation (#13919).
    rbac.check_select_permission(
        monitor_probe,
        &object(json!({ "probe": { "isGlobalProbe": true, "name": true } })),
        &mp_reader,
        &held_mp,
    )?;

    // `Probe.snmpTrapReceiver` has canReadOnRelationQuery=true, relationReaders="column-readers":
    // refused to caller lacking Probe read permissions, allowed to caller with ReadProjectProbe.
    let refused_traps = rbac
        .check_select_permission(
            monitor_probe,
            &object(json!({ "probe": { "snmpTrapReceiver": true } })),
            &mp_reader,
            &held_mp,
        )
        .err()
        .ok_or("expected column-readers refusal")?;
    assert_eq!(
        refused_traps,
        DbError::NotAuthorized(
            "You do not have permissions to read snmpTrapReceiver of Probe through probe on Monitor Probe. You need one of these permissions: Project Owner, Project Admin, Project Member, Viewer, Monitor Admin, Monitor Member, Monitor Viewer, Settings Admin, Settings Member, Settings Viewer, Read Probe.".to_string()
        )
    );

    let both = user_with_perms(
        P1,
        vec![
            UserPermission::allow("ReadMonitorProbe"),
            UserPermission::allow("ReadProjectProbe"),
        ],
    );
    let held_both = RbacEngine::held_permissions_for(&both, Some(P1));
    rbac.check_select_permission(
        monitor_probe,
        &object(json!({ "probe": { "snmpTrapReceiver": true } })),
        &both,
        &held_both,
    )?;

    // `Probe.key` has canReadOnRelationQuery=false -> refused as 400 BadData even to ProjectOwner.
    let owner = user_with_perms(P1, vec![UserPermission::allow("ProjectOwner")]);
    let held_owner = RbacEngine::held_permissions_for(&owner, Some(P1));
    let refused_key = rbac
        .check_select_permission(
            monitor_probe,
            &object(json!({ "probe": { "key": true } })),
            &owner,
            &held_owner,
        )
        .err()
        .ok_or("expected bad data for non-relation-readable column")?;
    assert_eq!(
        refused_key,
        DbError::BadData(
            "Column key on Probe does not support read on relation query.".to_string()
        )
    );

    // `UserOnCallLog.acknowledgedByUser` relation has empty read permissions -> refused even to owner.
    let on_call_log = find_table("UserOnCallLog").ok_or("UserOnCallLog")?;
    let refused_rel = rbac
        .check_select_permission(
            on_call_log,
            &object(json!({ "acknowledgedByUser": { "name": true } })),
            &owner,
            &held_owner,
        )
        .err()
        .ok_or("expected unreadable relation refusal")?;
    assert_eq!(
        refused_rel,
        DbError::NotAuthorized(
            "You do not have permissions to select on - acknowledgedByUser. No permission allows it: the column is not readable through the API.".to_string()
        )
    );

    // `without_unreadable_columns` honors the exact same relation-read rules.
    let filtered = rbac.without_unreadable_columns(
        monitor_probe,
        &object(json!({
            "probe": {
                "isGlobalProbe": true,
                "snmpTrapReceiver": true,
                "key": true,
            }
        })),
        &mp_reader,
    );
    assert_eq!(
        Value::Object(filtered),
        json!({ "probe": { "isGlobalProbe": true } })
    );
    let filtered_log = rbac.without_unreadable_columns(
        on_call_log,
        &object(json!({ "_id": true, "acknowledgedByUser": { "name": true } })),
        &owner,
    );
    assert_eq!(Value::Object(filtered_log), json!({ "_id": true }));
    Ok(())
}

/// An on-call run, and a person's own page of it, name what triggered them and which policy ran
/// (#16336). Whoever may read the run reads that much of each through it, whatever else they may
/// not: the Dashboard asks for all of it in one read, which one refused column would fail.
#[test]
fn a_reader_of_a_run_reads_what_triggered_it() -> Result<(), Box<dyn std::error::Error>> {
    let rbac = RbacEngine::new();
    let trigger = json!({
        "triggeredByIncident": {
            "title": true, "incidentNumber": true, "incidentNumberWithPrefix": true
        },
        "triggeredByIncidentId": true,
        "triggeredByAlert": { "title": true, "alertNumber": true, "alertNumberWithPrefix": true },
        "triggeredByAlertId": true,
        "triggeredByAlertEpisode": {
            "title": true, "episodeNumber": true, "episodeNumberWithPrefix": true
        },
        "triggeredByAlertEpisodeId": true,
        "triggeredByIncidentEpisode": {
            "title": true, "episodeNumber": true, "episodeNumberWithPrefix": true
        },
        "triggeredByIncidentEpisodeId": true,
        "userNotificationEventType": true,
        "onCallDutyPolicy": { "name": true },
        "onCallDutyPolicyId": true,
        "status": true,
        "createdAt": true,
    });
    let of_a_run = json!({
        "statusMessage": true,
        "pagingStartsAt": true,
        "aiHoldOutcome": true,
        "pageAgainNumber": true,
        "isObserverPage": true,
        "testPageFireDrillId": true,
        "testPageFireDrillMonitorId": true,
        "testPageFireDrillMonitor": { "name": true },
        "triggeredByWorkflowId": true,
        "triggeredByWorkflowName": true,
        "triggeredByUser": { "name": true, "email": true },
        "acknowledgedByUser": { "name": true, "email": true },
    });
    let of_a_page = json!({
        "onCallDutyPolicyEscalationRule": { "name": true },
        "onCallDutyPolicyEscalationRuleId": true,
        "acknowledgedAt": true,
    });

    let viewer = vec![UserPermission::allow("OnCallViewer")];
    for (table, more, permissions) in [
        ("OnCallDutyPolicyExecutionLog", of_a_run, viewer),
        // Their own page, with no role at all in the project.
        ("UserOnCallLog", of_a_page, Vec::new()),
    ] {
        let table = find_table(table).ok_or(table)?;
        let reader = user_with_perms(P1, permissions);
        let held = RbacEngine::held_permissions_for(&reader, Some(P1));
        let mut select = object(trigger.clone());
        select.extend(object(more));

        rbac.check_select_permission(table, &select, &reader, &held)?;
        let kept = rbac.without_unreadable_columns(table, &select, &reader);
        assert_eq!(kept, select, "{}", table.table_name);
    }

    // The same viewer opens none of the records themselves.
    let viewer = user_with_perms(P1, vec![UserPermission::allow("OnCallViewer")]);
    let held = RbacEngine::held_permissions_for(&viewer, Some(P1));
    for table in ["Incident", "Alert", "IncidentEpisode", "AlertEpisode"] {
        let table = find_table(table).ok_or(table)?;
        let title = object(json!({ "title": true }));
        assert!(
            rbac.check_select_permission(table, &title, &viewer, &held)
                .is_err(),
            "{}",
            table.table_name
        );
    }
    Ok(())
}

#[test]
fn billing_unknown_plan_refuses_non_free_gate_when_billing_enabled(
) -> Result<(), Box<dyn std::error::Error>> {
    let hosted = RbacEngine::new().with_billing_enabled(true);
    let self_hosted = RbacEngine::new().with_billing_enabled(false);
    let sso = find_table("ProjectSSO").ok_or("ProjectSSO")?;
    let scim = find_table("ProjectSCIM").ok_or("ProjectSCIM")?;
    let sp_scim = find_table("StatusPageSCIM").ok_or("StatusPageSCIM")?;
    let api_key_perm = find_table("ApiKeyPermission").ok_or("ApiKeyPermission")?;
    let ai_agent = find_table("AIAgent").ok_or("AIAgent")?;
    let workflow = find_table("Workflow").ok_or("Workflow")?;
    let cloud_account = find_table("CloudAccount").ok_or("CloudAccount")?;
    let incident = find_table("Incident").ok_or("Incident")?;
    let status_page = find_table("StatusPage").ok_or("StatusPage")?;

    let mut tenant_no_plan = user_with_perms(P1, vec![UserPermission::allow("ProjectOwner")]);
    tenant_no_plan.current_plan = None;

    // Hosted (billing enabled): missing plan on a non-Free plan gate refuses with PLAN_UNKNOWN_MESSAGE (#14072).
    for (table, op) in [
        (sso, DatabaseRequestType::Create),
        (scim, DatabaseRequestType::Create),
        (sp_scim, DatabaseRequestType::Create),
        (api_key_perm, DatabaseRequestType::Delete),
        (sso, DatabaseRequestType::Update),
        (ai_agent, DatabaseRequestType::Create),
        (workflow, DatabaseRequestType::Create),
    ] {
        let err = hosted
            .check_billing_permissions(table, &tenant_no_plan, op, None)
            .err()
            .ok_or("expected PLAN_UNKNOWN_MESSAGE refusal")?;
        assert_eq!(
            err,
            DbError::NotAuthorized(PLAN_UNKNOWN_MESSAGE.to_string())
        );
    }

    // Downgrade leftovers: disable-only update, readableBelowPlan reads, and non-deleteStaysGated deletes
    // are allowed without knowing the plan (matches Node `PlanGatedTable.ts`).
    hosted.check_billing_permissions(
        sso,
        &tenant_no_plan,
        DatabaseRequestType::Update,
        Some(&object(json!({ "isEnabled": false }))),
    )?;
    hosted.check_billing_permissions(scim, &tenant_no_plan, DatabaseRequestType::Read, None)?;
    hosted.check_billing_permissions(scim, &tenant_no_plan, DatabaseRequestType::Delete, None)?;

    // Operations met by every plan (Free or ungated) pass even without plan metadata.
    hosted.check_billing_permissions(
        incident,
        &tenant_no_plan,
        DatabaseRequestType::Create,
        None,
    )?;
    hosted.check_billing_permissions(
        cloud_account,
        &tenant_no_plan,
        DatabaseRequestType::Create,
        None,
    )?;
    hosted.check_billing_permissions(ai_agent, &tenant_no_plan, DatabaseRequestType::Read, None)?;
    hosted.check_billing_permissions(
        ai_agent,
        &tenant_no_plan,
        DatabaseRequestType::Delete,
        None,
    )?;

    // Scale and Enterprise plans are allowed on ProjectSCIM & StatusPageSCIM; Free & Growth are refused.
    for scim_tbl in [scim, sp_scim] {
        for allowed_plan in [PlanType::Scale, PlanType::Enterprise] {
            let mut props = user_with_perms(P1, vec![UserPermission::allow("ProjectOwner")]);
            props.current_plan = Some(allowed_plan);
            hosted.check_billing_permissions(
                scim_tbl,
                &props,
                DatabaseRequestType::Create,
                None,
            )?;
        }
        for denied_plan in [PlanType::Free, PlanType::Growth] {
            let mut props = user_with_perms(P1, vec![UserPermission::allow("ProjectOwner")]);
            props.current_plan = Some(denied_plan);
            assert!(matches!(
                hosted.check_billing_permissions(
                    scim_tbl,
                    &props,
                    DatabaseRequestType::Create,
                    None,
                ),
                Err(DbError::PaymentRequired(_))
            ));
        }
    }

    // Column-level billing gates enforce plan tier, while writing the default value stays allowed.
    let custom_css_col = find_column(status_page, "customCSS").ok_or("customCSS")?;
    let mut free_props = user_with_perms(P1, vec![UserPermission::allow("ProjectOwner")]);
    free_props.current_plan = Some(PlanType::Free);
    assert!(matches!(
        hosted.check_column_billing_permission(
            status_page,
            custom_css_col,
            &json!("body { color: red; }"),
            &free_props,
            DatabaseRequestType::Update,
        ),
        Err(DbError::PaymentRequired(_))
    ));
    // Clearing customCSS back to empty string / null is allowed on Free plan.
    hosted.check_column_billing_permission(
        status_page,
        custom_css_col,
        &json!(""),
        &free_props,
        DatabaseRequestType::Update,
    )?;
    hosted.check_column_billing_permission(
        status_page,
        custom_css_col,
        &Value::Null,
        &free_props,
        DatabaseRequestType::Update,
    )?;
    let mut growth_props = free_props.clone();
    growth_props.current_plan = Some(PlanType::Growth);
    hosted.check_column_billing_permission(
        status_page,
        custom_css_col,
        &json!("body { color: red; }"),
        &growth_props,
        DatabaseRequestType::Update,
    )?;

    // Root, master admin, tenantless, and billing-disabled installs pass without plan metadata.
    let mut root = InteractionProps::root();
    root.tenant_id = Some(P1.to_string());
    hosted.check_billing_permissions(sso, &root, DatabaseRequestType::Create, None)?;

    let mut ma = tenant_no_plan.clone();
    ma.is_master_admin = true;
    hosted.check_billing_permissions(sso, &ma, DatabaseRequestType::Create, None)?;

    let mut tenantless = tenant_no_plan.clone();
    tenantless.tenant_id = None;
    hosted.check_billing_permissions(sso, &tenantless, DatabaseRequestType::Create, None)?;

    self_hosted.check_billing_permissions(
        sso,
        &tenant_no_plan,
        DatabaseRequestType::Create,
        None,
    )?;
    Ok(())
}

/// Whoever changes or deletes a record without the permission to is told what takes it from them:
/// the block of it, the block of reading the record, or the read they were not given.
#[test]
fn a_refused_write_names_the_block_or_the_missing_read() -> Result<(), Box<dyn std::error::Error>> {
    let rbac = RbacEngine::new();
    let workflow = find_table("Workflow").ok_or("Workflow")?;
    let blocked = |name: &str| UserPermission::block(name).with_team(T1, Some("Ops"));
    let only = "You do not have permission to {verb} workflows: changing or deleting a record needs permission to read it too. Ask a Project Owner or Project Admin to give you one of these permissions: Project Owner, Project Admin, Project Member, ";
    for (permissions, says) in [
        (
            vec![UserPermission::allow("WorkflowAdmin"), blocked("WorkflowAdmin")],
            "You are not authorized to {verb} Workflow because Workflow Admin is in the \"Ops\" team's permission block list.",
        ),
        (
            vec![
                UserPermission::allow("WorkflowAdmin"),
                blocked("WorkflowAdmin"),
                UserPermission::block("WorkflowAdmin").with_team(T2, Some("Security")),
            ],
            "You are not authorized to {verb} Workflow because Workflow Admin is in the \"Ops\", \"Security\" teams' permission block list.",
        ),
        (
            vec![UserPermission::allow("WorkflowAdmin"), blocked("ReadWorkflow")],
            "You are not authorized to {verb} Workflow because you may not read it: Read Workflow is in the \"Ops\" team's permission block list.",
        ),
        (
            vec![
                UserPermission::allow("EditWorkflow"),
                UserPermission::allow("DeleteWorkflow"),
            ],
            only,
        ),
    ] {
        let caller = user_with_perms(P1, permissions);
        let name = object(json!({ "name": "Renamed" }));
        let changed = rbac
            .check_update_permission(workflow, &Map::new(), &name, &caller)
            .err()
            .ok_or("changed")?;
        let deleted = rbac
            .check_query_permissions(
                workflow,
                &Map::new(),
                None,
                None,
                &caller,
                DatabaseRequestType::Delete,
                None,
            )
            .err()
            .ok_or("deleted")?;
        for (verb, refusal) in [("update", changed), ("delete", deleted)] {
            let says = says.replace("{verb}", verb);
            assert!(
                matches!(&refusal, DbError::NotAuthorized(said) if said.starts_with(&says)),
                "{refusal:?}"
            );
        }
    }
    Ok(())
}

#[test]
fn rbac_refusals_of_a_read_say_what_is_missing_or_blocked() -> Result<(), Box<dyn std::error::Error>>
{
    let rbac = RbacEngine::new();
    let service = find_table("Service").ok_or("Service")?;

    // 1. Missing read permission on Service matches Node's `getMissingPermissionRefusal` (#14173).
    let member_no_service = user_with_perms(P1, vec![UserPermission::allow("ReadAlert")]);
    let missing = rbac
        .check_query_permissions(
            service,
            &Map::new(),
            None,
            None,
            &member_no_service,
            DatabaseRequestType::Read,
            None,
        )
        .err()
        .ok_or("expected missing permission refusal")?;
    assert_eq!(
        missing,
        DbError::NotAuthorized(
            "You do not have permission to read services. Ask a Project Owner or Project Admin to give you one of these permissions: Project Owner, Project Admin, Project Member, Viewer, Settings Admin, Settings Member, Settings Viewer, Read Service, Service Admin, Service Member, Service Viewer.".to_string()
        )
    );

    // 2. A blocked owner is told which team's block it is (#18974).
    let blocked_owner = user_with_perms(
        P1,
        vec![
            UserPermission::allow("ProjectOwner"),
            UserPermission::block("ProjectOwner").with_team(T1, Some("Ops")),
        ],
    );
    let blocked_read = rbac
        .check_query_permissions(
            service,
            &Map::new(),
            None,
            None,
            &blocked_owner,
            DatabaseRequestType::Read,
            None,
        )
        .err()
        .ok_or("expected blocked owner refusal")?;
    let named = DbError::NotAuthorized(
        "You are not authorized to read Service because Project Owner is in the \"Ops\" team's permission block list.".to_string()
    );
    assert_eq!(blocked_read, named);

    // 3. The table's own check says the same (#13941, #14173).
    let held_blocked = RbacEngine::held_permissions_for(&blocked_owner, Some(P1));
    let table_block = rbac
        .check_table_permission(
            service,
            &blocked_owner,
            DatabaseRequestType::Read,
            &held_blocked,
        )
        .err()
        .ok_or("expected table block")?;
    assert_eq!(table_block, named);

    // 4. Read-for-Write refusal matches Node's `getReadForWriteRefusal` (#14173).
    let edit_only = user_with_perms(P1, vec![UserPermission::allow("EditService")]);
    let held_edit = RbacEngine::held_permissions_for(&edit_only, Some(P1));
    let rfw = rbac
        .check_table_permission(service, &edit_only, DatabaseRequestType::Update, &held_edit)
        .err()
        .ok_or("expected read-for-write refusal")?;
    assert_eq!(
        rfw,
        DbError::NotAuthorized(
            "You do not have permission to update services: changing or deleting a record needs permission to read it too. Ask a Project Owner or Project Admin to give you one of these permissions: Project Owner, Project Admin, Project Member, Viewer, Settings Admin, Settings Member, Settings Viewer, Read Service, Service Admin, Service Member, Service Viewer.".to_string()
        )
    );

    // 5. Table with no permissions for an operation uses `getNobodyMayRefusal` (#14173).
    let alert_feed = find_table("AlertFeed").ok_or("AlertFeed")?;
    let owner = user_with_perms(P1, vec![UserPermission::allow("ProjectOwner")]);
    let held_owner = RbacEngine::held_permissions_for(&owner, Some(P1));
    let nobody = rbac
        .check_table_permission(alert_feed, &owner, DatabaseRequestType::Update, &held_owner)
        .err()
        .ok_or("expected nobody-may refusal")?;
    assert_eq!(
        nobody,
        DbError::NotAuthorized(
            "Alert Feed records cannot be updated through the Dashboard or the API: OneUptime keeps them itself.".to_string()
        )
    );
    Ok(())
}

#[test]
fn multi_tenant_create_allows_project_and_refuses_tenant_scoped_tables(
) -> Result<(), Box<dyn std::error::Error>> {
    let rbac = RbacEngine::new();
    let project = find_table("Project").ok_or("Project")?;
    let incident = find_table("Incident").ok_or("Incident")?;
    let team_member = find_table("TeamMember").ok_or("TeamMember")?;

    let mut props = InteractionProps::for_user(U1, None::<String>);
    props.is_multi_tenant_request = true;
    props.user_global_access_permission = Some(UserGlobalAccessPermission {
        project_ids: vec![],
        global_permissions: vec!["User".into(), "Public".into(), "CurrentUser".into()],
    });

    // Dashboard Welcome / ProjectPicker sends `is-multi-tenant-query: true` on POST /api/project.
    let project_data = object(json!({"name": "First Project"}));
    let created = rbac.check_create_permission(project, &project_data, &props, vec![])?;
    assert_eq!(created.data["name"], json!("First Project"));

    // Tenant-scoped tables (e.g. Incident) still reject multi-tenant creates with 400 BadData.
    let incident_data = object(json!({"title": "Outage"}));
    let err = rbac
        .check_create_permission(incident, &incident_data, &props, vec![])
        .err()
        .ok_or("expected 400")?;
    assert_eq!(err.http_status(), 400);

    // TeamMember (`@AllowUserQueryWithoutTenant` + `is_multi_tenant_query_allowed`) allows
    // accepting/declining the caller's own invitation with `is-multi-tenant-query: true`,
    // strictly scoped to `userId = caller` and `CurrentUser`-writable columns.
    let accept_data = object(json!({"hasAcceptedInvitation": true}));
    let accepted = rbac.check_update_permission(
        team_member,
        &object(json!({"_id": P1})),
        &accept_data,
        &props,
    )?;
    assert_eq!(accepted.branches.len(), 1);
    assert_eq!(accepted.branches[0].query["userId"], json!(U1));

    // Refuses targeting another user's TeamMember row.
    let cross_user = rbac
        .check_update_permission(
            team_member,
            &object(json!({"_id": P1, "userId": U2})),
            &accept_data,
            &props,
        )
        .err()
        .ok_or("expected 422")?;
    assert_eq!(cross_user.http_status(), 422);

    // Refuses updating admin-only columns (e.g. `teamId`) via multi-tenant CurrentUser write.
    let admin_col = rbac
        .check_update_permission(
            team_member,
            &object(json!({"_id": P1})),
            &object(json!({"teamId": T1})),
            &props,
        )
        .err()
        .ok_or("expected 400")?;
    assert_eq!(admin_col.http_status(), 400);

    // `TeamMember` delete does not grant `CurrentUser`, so tenantless multi-tenant delete
    // is still refused with 422 NotAuthorized (never widens past table permissions).
    let delete_err = rbac
        .check_query_permissions(
            team_member,
            &object(json!({"_id": P1})),
            None,
            None,
            &props,
            DatabaseRequestType::Delete,
            None,
        )
        .err()
        .ok_or("expected 422")?;
    assert_eq!(delete_err.http_status(), 422);

    Ok(())
}

#[derive(Debug)]
struct TestEditionGate {
    table_err: Option<&'static str>,
    column_err: Option<&'static str>,
}

impl EditionWriteGate for TestEditionGate {
    fn check_table_write(&self, _table_name: &str) -> Result<(), DbError> {
        match self.table_err {
            Some(msg) => Err(DbError::PaymentRequired(msg.to_string())),
            None => Ok(()),
        }
    }

    fn check_column_writes(
        &self,
        table_name: &str,
        data: &Map<String, Value>,
    ) -> Result<(), DbError> {
        if table_name == "StatusPage"
            && data.get("hidePoweredByOneUptimeBranding") == Some(&Value::Bool(true))
        {
            if let Some(msg) = self.column_err {
                return Err(DbError::PaymentRequired(msg.to_string()));
            }
        }
        Ok(())
    }
}

#[test]
fn edition_write_gate_enforces_table_and_column_writes_with_tighten_only_and_billing_bypass(
) -> Result<(), Box<dyn std::error::Error>> {
    let scim = find_table("ProjectSCIM").ok_or("ProjectSCIM")?;
    let status_page = find_table("StatusPage").ok_or("StatusPage")?;
    let gate = Arc::new(TestEditionGate {
        table_err: Some("license required"),
        column_err: Some("column license required"),
    });

    let rbac = RbacEngine::new().with_edition_gate(Arc::clone(&gate) as Arc<dyn EditionWriteGate>);
    let mut owner = user_with_perms(P1, vec![UserPermission::allow("ProjectOwner")]);
    // Even with static is_enterprise_edition = true (enterprise binary), a lapsed gate refuses!
    owner.is_enterprise_edition = true;

    // 1. Create and ordinary update on ProjectSCIM are refused with 402 from the gate.
    let create_err = rbac
        .check_edition_permissions(
            scim,
            &owner,
            DatabaseRequestType::Create,
            Some(&object(json!({"name": "Okta"}))),
        )
        .err()
        .ok_or("expected 402 on create")?;
    assert_eq!(
        create_err,
        DbError::PaymentRequired("license required".to_string())
    );

    let update_err = rbac
        .check_edition_permissions(
            scim,
            &owner,
            DatabaseRequestType::Update,
            Some(&object(json!({"name": "Renamed"}))),
        )
        .err()
        .ok_or("expected 402 on update")?;
    assert_eq!(
        update_err,
        DbError::PaymentRequired("license required".to_string())
    );

    // 2. Tighten-only SCIM bearerToken rotation (>= 32 chars) bypasses the table gate.
    rbac.check_edition_permissions(
        scim,
        &owner,
        DatabaseRequestType::Update,
        Some(&object(
            json!({"bearerToken": "0123456789abcdef0123456789abcdef"}),
        )),
    )?;

    // 3. Reads and deletes bypass the edition write gate.
    rbac.check_edition_permissions(scim, &owner, DatabaseRequestType::Read, None)?;
    rbac.check_edition_permissions(scim, &owner, DatabaseRequestType::Delete, None)?;

    // 4. Column-level write gate refuses setting gated columns and allows clearing them.
    let col_err = rbac
        .check_edition_permissions(
            status_page,
            &owner,
            DatabaseRequestType::Update,
            Some(&object(json!({"hidePoweredByOneUptimeBranding": true}))),
        )
        .err()
        .ok_or("expected 402 on gated column")?;
    assert_eq!(
        col_err,
        DbError::PaymentRequired("column license required".to_string())
    );
    rbac.check_edition_permissions(
        status_page,
        &owner,
        DatabaseRequestType::Update,
        Some(&object(json!({"hidePoweredByOneUptimeBranding": false}))),
    )?;

    // 5. Billing-enabled deployments delegate to plan gates instead of the edition gate.
    let hosted = RbacEngine::new()
        .with_billing_enabled(true)
        .with_edition_gate(gate);
    hosted.check_edition_permissions(
        scim,
        &owner,
        DatabaseRequestType::Create,
        Some(&object(json!({"name": "Okta"}))),
    )?;

    Ok(())
}

/// Regression test for #16095: `check_sort_permission` and `check_relation_sort_columns` enforce
/// relation read permissions on both single-hop and multi-hop nested relation sort keys.
#[test]
fn sort_permission_enforces_relation_permissions_single_and_multi_hop(
) -> Result<(), Box<dyn std::error::Error>> {
    let rbac = RbacEngine::new();
    let ai_agent = find_table("AIAgent").ok_or("AIAgent")?;
    let ai_agent_owner_team = find_table("AIAgentOwnerTeam").ok_or("AIAgentOwnerTeam")?;
    let incident = find_table("Incident").ok_or("Incident")?;
    let alert = find_table("Alert").ok_or("Alert")?;
    let props = user_with_perms(P1, Vec::new());

    // 1. Single-hop relation sort: `AIAgent.createdByUser` requires `ProjectOwner`, while the
    //    table allows `ReadProjectAIAgent`. Sorting by `createdByUser` (nested column, `_id`, or
    //    bare relation key) must be refused for a `ReadProjectAIAgent`-only caller.
    let agent_reader =
        HeldPermissions::from_rows(&[UserPermission::allow("ReadProjectAIAgent")], &[]);
    for sort in [
        json!({"createdByUser": {"name": "ASC"}}),
        json!({"createdByUser": {"_id": "ASC"}}),
        json!({"createdByUser": "ASC"}),
    ] {
        let refused = rbac
            .check_sort_permission(ai_agent, &object(sort), &props, &agent_reader)
            .err()
            .ok_or("expected 403 for ungranted single-hop relation sort")?;
        assert!(matches!(refused, DbError::NotAuthorized(_)), "{refused:?}");
        assert_eq!(refused.http_status(), 422);
        assert!(
            refused
                .to_string()
                .starts_with("You do not have permissions to sort on - createdByUser."),
            "{refused}"
        );
    }

    // 2. Single-hop relation sort with explicit table-wide block on the relation's permission -> 403.
    let blocked_owner = HeldPermissions::from_rows(
        &[
            UserPermission::allow("ProjectOwner"),
            UserPermission::block("ProjectOwner").with_team(T1, Some("SecOps")),
        ],
        &[],
    );
    let refused = rbac
        .check_sort_permission(
            ai_agent,
            &object(json!({"createdByUser": {"name": "ASC"}})),
            &props,
            &blocked_owner,
        )
        .err()
        .ok_or("expected 403 for blocked single-hop relation sort")?;
    assert!(matches!(refused, DbError::NotAuthorized(_)), "{refused:?}");
    assert_eq!(refused.http_status(), 422);

    let blocked_incident_reader = HeldPermissions::from_rows(
        &[
            UserPermission::allow("ReadProjectIncident"),
            UserPermission::block("ReadProjectIncident").with_team(T1, Some("SecOps")),
        ],
        &[],
    );
    let refused = rbac
        .check_sort_permission(
            incident,
            &object(json!({"currentIncidentState": {"name": "ASC"}})),
            &props,
            &blocked_incident_reader,
        )
        .err()
        .ok_or("expected 403 for blocked Incident.currentIncidentState sort")?;
    assert!(matches!(refused, DbError::NotAuthorized(_)), "{refused:?}");
    assert_eq!(refused.http_status(), 422);

    // Permitted caller succeeds on single-hop relation sort.
    let owner = HeldPermissions::from_rows(&[UserPermission::allow("ProjectOwner")], &[]);
    rbac.check_sort_permission(
        ai_agent,
        &object(json!({"createdByUser": {"name": "ASC"}})),
        &props,
        &owner,
    )?;

    // 3. Multi-hop nested relation sort: `Alert -> monitor -> currentMonitorStatus`.
    //    Caller with only `ReadAlert` can sort by `monitor.name` (label every reader of `monitor`
    //    reads), but CANNOT traverse `Monitor.currentMonitorStatus` (requires `ReadProjectMonitor`).
    let alert_only = HeldPermissions::from_rows(&[UserPermission::allow("ReadAlert")], &[]);
    rbac.check_sort_permission(
        alert,
        &object(json!({"monitor": {"name": "ASC"}})),
        &props,
        &alert_only,
    )?;
    for nested_sort in [
        json!({"monitor": {"currentMonitorStatus": {"name": "ASC"}}}),
        json!({"monitor": {"currentMonitorStatus": {"_id": "ASC"}}}),
    ] {
        let refused = rbac
            .check_sort_permission(alert, &object(nested_sort), &props, &alert_only)
            .err()
            .ok_or("expected 403 for ungranted nested relation sort")?;
        assert!(matches!(refused, DbError::NotAuthorized(_)), "{refused:?}");
        assert_eq!(refused.http_status(), 422);
        assert!(
            refused.to_string().starts_with(
                "You do not have permissions to sort on - currentMonitorStatus of Monitor through monitor."
            ),
            "{refused}"
        );
    }

    // Multi-hop nested relation sort blocked by table-wide block on inner relation's permission -> 403.
    let blocked_monitor_reader = HeldPermissions::from_rows(
        &[
            UserPermission::allow("ReadAlert"),
            UserPermission::allow("ReadProjectMonitor"),
            UserPermission::block("ReadProjectMonitor").with_team(T1, Some("SecOps")),
        ],
        &[],
    );
    let refused = rbac
        .check_sort_permission(
            alert,
            &object(json!({"monitor": {"currentMonitorStatus": {"name": "ASC"}}})),
            &props,
            &blocked_monitor_reader,
        )
        .err()
        .ok_or("expected 403 for blocked nested relation sort")?;
    assert!(matches!(refused, DbError::NotAuthorized(_)), "{refused:?}");
    assert_eq!(refused.http_status(), 422);

    // Permitted caller (`ReadAlert` + `ReadProjectMonitor`) succeeds on multi-hop sort.
    let alert_and_monitor_reader = HeldPermissions::from_rows(
        &[
            UserPermission::allow("ReadAlert"),
            UserPermission::allow("ReadProjectMonitor"),
        ],
        &[],
    );
    rbac.check_sort_permission(
        alert,
        &object(json!({"monitor": {"currentMonitorStatus": {"name": "ASC"}}})),
        &props,
        &alert_and_monitor_reader,
    )?;

    // 4. Multi-hop nested relation where caller can read BOTH outer and inner tables, yet lacks
    //    the narrower read permission on the inner relation (`AIAgent.createdByUser` -> ProjectOwner).
    let team_and_agent_reader = HeldPermissions::from_rows(
        &[
            UserPermission::allow("ReadAIAgentOwnerTeam"),
            UserPermission::allow("ReadProjectAIAgent"),
        ],
        &[],
    );
    let refused = rbac
        .check_sort_permission(
            ai_agent_owner_team,
            &object(json!({"aiAgent": {"createdByUser": {"name": "ASC"}}})),
            &props,
            &team_and_agent_reader,
        )
        .err()
        .ok_or("expected 403 for narrower inner relation permission")?;
    assert!(matches!(refused, DbError::NotAuthorized(_)), "{refused:?}");
    assert_eq!(refused.http_status(), 422);
    assert!(
        refused.to_string().starts_with(
            "You do not have permissions to sort on - createdByUser of AI Agent through aiAgent."
        ),
        "{refused}"
    );
    rbac.check_sort_permission(
        ai_agent_owner_team,
        &object(json!({"aiAgent": {"createdByUser": {"name": "ASC"}}})),
        &props,
        &owner,
    )?;

    Ok(())
}

#[test]
fn a_request_in_one_project_reads_that_project_whatever_project_its_query_names(
) -> Result<(), Box<dyn std::error::Error>> {
    let rbac = RbacEngine::new();
    let monitor = find_table("Monitor").ok_or("Monitor")?;
    let empty_user = user_with_perms(P1, vec![]);
    let owner = user_with_perms(P1, vec![UserPermission::allow("ProjectOwner")]);
    let viewer = user_with_perms(P1, vec![UserPermission::allow("Viewer")]);

    // 1. Unauthorized caller passing another projectId MUST still be refused (422), NOT get Ok(False).
    let cross_query = object(json!({ "projectId": P2 }));
    let denied = rbac
        .check_query_permissions(
            monitor,
            &cross_query,
            None,
            None,
            &empty_user,
            DatabaseRequestType::Read,
            None,
        )
        .err()
        .ok_or("unauthorized cross-tenant query must be refused")?;
    assert!(matches!(denied, DbError::NotAuthorized(_)), "{denied:?}");
    assert_eq!(denied.http_status(), 422);

    // 2. Caller with table read but unauthorized select or sort column + cross-tenant projectId
    //    MUST still be refused rather than short-circuiting before select/sort checks.
    let secret_select = object(json!({ "incomingEmailCustomLocalPart": true }));
    let denied_select = rbac
        .check_query_permissions(
            monitor,
            &cross_query,
            Some(&secret_select),
            None,
            &viewer,
            DatabaseRequestType::Read,
            None,
        )
        .err()
        .ok_or("unauthorized select on cross-tenant query must be refused")?;
    assert!(
        matches!(denied_select, DbError::NotAuthorized(_)),
        "{denied_select:?}"
    );
    let secret_sort = object(json!({ "incomingEmailCustomLocalPart": "ASC" }));
    let denied_sort = rbac
        .check_query_permissions(
            monitor,
            &cross_query,
            None,
            Some(&secret_sort),
            &viewer,
            DatabaseRequestType::Read,
            None,
        )
        .err()
        .ok_or("unauthorized sort on cross-tenant query must be refused")?;
    assert!(
        matches!(denied_sort, DbError::NotAuthorized(_)),
        "{denied_sort:?}"
    );

    // 3. Whoever may read reads the request's project, whatever the query says of the project's
    //    column: a script sends the project of the documentation, an old one, or none (#17043).
    for filter in [
        json!(P1),
        json!(P2),
        json!("my-project"),
        Value::Null,
        json!({ "_type": "EqualTo", "value": P2 }),
        json!({ "_type": "NotEqual", "value": P1 }),
        json!({ "_type": "Includes", "value": [P1, P2] }),
        json!({ "_type": "Includes", "value": [P2] }),
        json!({ "_type": "IncludesNone", "value": [P1] }),
        json!({ "_type": "IsNull" }),
        json!({ "_type": "Search", "value": "2222" }),
    ] {
        let q = object(json!({ "projectId": filter, "name": "Checkout" }));
        for op in [
            DatabaseRequestType::Read,
            DatabaseRequestType::Update,
            DatabaseRequestType::Delete,
        ] {
            let res = rbac.check_query_permissions(monitor, &q, None, None, &owner, op, None)?;
            let asked = object(json!({ "projectId": P1, "name": "Checkout" }));
            assert_eq!(res.branches.len(), 1);
            assert_eq!(res.branches[0].query, asked, "{op:?} {filter}");
            assert_eq!(res.branches[0].scope_predicates, vec![], "{op:?} {filter}");
        }
    }

    // 4. A project asked for by its own id is that project or none, never the request's instead:
    //    whoever asks, a server admin and OneUptime itself too, and for a change as for a read.
    let project = find_table("Project").ok_or("Project")?;
    let mut admin = InteractionProps::master_admin(Some(U1));
    admin.tenant_id = Some(P1.to_string());
    let mut oneuptime = InteractionProps::root();
    oneuptime.tenant_id = Some(P1.to_string());
    let (read, update, delete) = (
        DatabaseRequestType::Read,
        DatabaseRequestType::Update,
        DatabaseRequestType::Delete,
    );
    for (caller, ops) in [
        (&owner, vec![read]),
        (&admin, vec![read, update, delete]),
        (&oneuptime, vec![read, update, delete]),
    ] {
        for op in ops {
            for (id, kept) in [
                (json!(P1), vec![]),
                (json!({ "_type": "Includes", "value": [P1, P2] }), vec![]),
                (json!(P2), vec![ScopePredicate::False]),
                (
                    json!({ "_type": "NotEqual", "value": P1 }),
                    vec![ScopePredicate::False],
                ),
            ] {
                let q = object(json!({ "_id": id }));
                let res =
                    rbac.check_query_permissions(project, &q, None, None, caller, op, None)?;
                let predicates: Vec<_> = res.branches.iter().map(|b| &b.scope_predicates).collect();
                assert_eq!(predicates, [&kept], "{op:?} {id}");
            }
        }
    }

    Ok(())
}

/// A filter by owners is held to the read of the owner tables alone, so whoever reads one of them
/// reads which record a row is about and who owns it.
#[test]
fn who_reads_an_owner_table_reads_whose_each_record_is() -> Result<(), Box<dyn std::error::Error>> {
    let read = DatabaseRequestType::Read;
    for entry in OwnerTableRegistry::ALL {
        for (name, owner) in [
            (entry.owner_user_table, "userId"),
            (entry.owner_team_table, "teamId"),
        ] {
            let table = find_table(name).ok_or(name)?;
            let readers: BTreeSet<&str> = table.read_permissions().iter().copied().collect();
            for column in [entry.fk_column, owner] {
                let column = find_column(table, column).ok_or(format!("{name}.{column}"))?;
                let readers_of_it: BTreeSet<&str> =
                    effective_column_permissions(table, column, read)
                        .into_iter()
                        .collect();
                assert_eq!(readers_of_it, readers, "{name}.{}", column.name);
            }
        }
    }
    Ok(())
}

/// Who is in no project has none to read, and is refused the one they name as somebody in another
/// project is: neither reads with more rights than they have.
#[test]
fn who_is_in_no_project_reads_none() -> Result<(), Box<dyn std::error::Error>> {
    let rbac = RbacEngine::new();
    let project = find_table("Project").ok_or("Project")?;
    let asks = |caller: &InteractionProps, query: &Value| {
        let select = object(json!({ "name": true, "createdByUser": { "email": true } }));
        let (query, read) = (object(query.clone()), DatabaseRequestType::Read);
        rbac.check_query_permissions(project, &query, Some(&select), None, caller, read, None)
    };
    let queries = [
        json!({}),
        json!({ "_id": P1 }),
        json!({ "_id": { "_type": "Includes", "value": [P1, P2] } }),
        json!({ "name": "Shop" }),
    ];
    let in_none = |named: Option<&str>| {
        let mut props = InteractionProps::for_user(U1, named);
        props.user_global_access_permission = Some(UserGlobalAccessPermission {
            project_ids: Vec::new(),
            global_permissions: ["Public", "User", "CurrentUser"].map(String::from).to_vec(),
        });
        props
    };

    let mut across = in_none(None);
    across.is_multi_tenant_request = true;
    for caller in [in_none(None), across] {
        for query in &queries {
            let none = asks(&caller, query)?;
            let predicates: Vec<_> = none.branches.iter().map(|b| &b.scope_predicates).collect();
            assert_eq!(predicates, [&vec![ScopePredicate::False]], "{query}");
        }
    }

    let mut in_another = user_with_perms(P2, vec![UserPermission::allow("ProjectOwner")]);
    in_another.tenant_id = Some(P1.to_string());
    for query in &queries {
        let of_none = asks(&in_none(Some(P1)), query).err().ok_or("answered")?;
        let of_another = asks(&in_another, query).err().ok_or("answered")?;
        assert_eq!(of_none.http_status(), 422, "{query}: {of_none}");
        assert_eq!(of_none.to_string(), of_another.to_string(), "{query}");
    }

    // Of anything else that is a project's, whoever names no project is refused as before.
    let monitor = find_table("Monitor").ok_or("Monitor")?;
    let (all, read) = (Map::new(), DatabaseRequestType::Read);
    let refused = rbac
        .check_query_permissions(monitor, &all, None, None, &in_none(None), read, None)
        .err()
        .ok_or("answered")?;
    let why = "A tenant/project ID is required to read Monitor.";
    assert_eq!(refused.to_string(), why);
    Ok(())
}

#[test]
fn engine_columns_write_covers_composite_filters_nested_selects_withholding_and_writes(
) -> Result<(), Box<dyn std::error::Error>> {
    let rbac = RbacEngine::new();
    let incident = find_table("Incident").ok_or("Incident")?;
    let alert = find_table("Alert").ok_or("Alert")?;
    let monitor = find_table("Monitor").ok_or("Monitor")?;
    let user_tbl = find_table("User").ok_or("User")?;
    let owner = user_with_perms(P1, vec![UserPermission::allow("ProjectOwner")]);
    let owner_held = RbacEngine::held_permissions_for(&owner, Some(P1));

    // 1. MultiSearch, FilterGroups, OwnedBy (AnyOwner / me / myTeams), LinkedTo (link table / relation / column)
    let composite = object(json!({
        "_multi": { "_type": "MultiSearch", "fields": ["title", "description"] },
        "_groups": { "_type": "FilterGroups", "groups": [{ "title": "Outage" }] },
        "owners": { "_type": "OwnedBy", "match": "AnyOwner", "me": true, "myTeams": true },
        "_linked": { "_type": "LinkedTo", "relations": { "monitors": {}, "currentIncidentState": {}, "title": {} } }
    }));
    rbac.check_query_columns_permission(incident, &composite, &owner, &owner_held)?;

    // OwnedBy refused when caller cannot read owner tables.
    let inc_only = user_with_perms(P1, vec![UserPermission::allow("ReadIncident")]);
    let inc_only_held = RbacEngine::held_permissions_for(&inc_only, Some(P1));
    assert!(rbac
        .check_owned_by_filter(
            incident,
            &json!({ "_type": "OwnedBy", "match": "AnyOwner" }),
            &inc_only,
            &inc_only_held
        )
        .is_err());
    // OwnedBy on a table with no owner table registry entry is a no-op.
    rbac.check_owned_by_filter(
        user_tbl,
        &json!({ "_type": "OwnedBy", "match": "AnyOwner" }),
        &inc_only,
        &inc_only_held,
    )?;

    // LinkedTo denied when caller lacks read permission on linked table / relation / column.
    assert!(rbac
        .check_query_columns_permission(
            incident,
            &object(json!({ "_l": { "_type": "LinkedTo", "relations": { "monitors": {} } } })),
            &inc_only,
            &inc_only_held
        )
        .is_err());

    // 2. Nested relation filter: protected column refused, ungranted column refused, 2-hop traversal.
    let alert_only = user_with_perms(P1, vec![UserPermission::allow("ReadAlert")]);
    let alert_only_held = RbacEngine::held_permissions_for(&alert_only, Some(P1));
    // Ungranted relation filter column (`monitor.description`) refused for Alert-only reader.
    assert!(rbac
        .check_query_columns_permission(
            alert,
            &object(json!({ "monitor": { "description": "Prod" } })),
            &alert_only,
            &alert_only_held
        )
        .is_err());
    // Protected column through relation (User.password via createdByUser) -> denied.
    assert!(rbac
        .check_query_columns_permission(
            alert,
            &object(json!({ "createdByUser": { "password": "secret" } })),
            &owner,
            &owner_held
        )
        .is_err());
    // Deep nested relation filter (Alert -> monitor -> currentMonitorStatus -> name).
    rbac.check_query_columns_permission(
        alert,
        &object(json!({ "monitor": { "currentMonitorStatus": { "name": "Operational" } } })),
        &owner,
        &owner_held,
    )?;
    // Blocked target table triggers none_read_reason_sentence with table-wide block clause.
    let blocked_mon = user_with_perms(
        P1,
        vec![
            UserPermission::allow("ReadAlert"),
            UserPermission::allow("ReadProjectMonitor"),
            UserPermission::block("ReadProjectMonitor").with_team(T1, Some("Ops")),
        ],
    );
    let blocked_mon_held = RbacEngine::held_permissions_for(&blocked_mon, Some(P1));
    let why_blocked = rbac.none_read_reason_sentence(monitor, &blocked_mon_held);
    assert!(why_blocked.as_deref().is_some_and(|w| w.contains("Ops")));
    // Parent read missing triggers vowel/consonant article wording (`IncidentInternalNote` / `AlertInternalNote`).
    let alert_note = find_table("AlertInternalNote").ok_or("AlertInternalNote")?;
    let inc_note = find_table("IncidentInternalNote").ok_or("IncidentInternalNote")?;
    let mon_only_held = RbacEngine::held_permissions_for(
        &user_with_perms(P1, vec![UserPermission::allow("ReadProjectMonitor")]),
        Some(P1),
    );
    assert!(rbac
        .none_read_reason_sentence(alert_note, &mon_only_held)
        .as_deref()
        .is_some_and(|w| w.starts_with("An ")));
    assert!(rbac
        .none_read_reason_sentence(inc_note, &mon_only_held)
        .as_deref()
        .is_some_and(|w| w.starts_with("An ")));
    let sp_res = find_table("StatusPageResource").ok_or("StatusPageResource")?;
    assert!(rbac
        .none_read_reason_sentence(sp_res, &mon_only_held)
        .as_deref()
        .is_some_and(|w| w.starts_with("A ")));

    // 3. check_select_permission: nested relation select, non-relation-readable column refusal,
    //    label + owned withholding plan, without_unreadable_columns (root + restricted).
    assert!(rbac
        .check_select_permission(
            alert,
            &object(json!({ "createdByUser": { "password": true } })),
            &owner,
            &owner_held
        )
        .is_err());
    let cleaned_root = rbac.without_unreadable_columns(
        alert,
        &object(json!({ "title": true, "monitor": { "name": true } })),
        &InteractionProps::root(),
    );
    assert!(cleaned_root.contains_key("title"));
    let cleaned_restricted = rbac.without_unreadable_columns(
        alert,
        &object(json!({
            "_id": true,
            "title": true,
            "monitor": { "_id": true, "name": true, "currentMonitorStatus": { "name": true } },
            "createdByUser": { "password": true, "name": true }
        })),
        &alert_only,
    );
    assert!(cleaned_restricted.contains_key("title"));

    // 4. Protected sort column on base & target, and deep relation sort outside reach.
    assert!(rbac
        .check_sort_permission(
            user_tbl,
            &object(json!({ "password": "ASC" })),
            &owner,
            &owner_held
        )
        .is_err());
    assert!(rbac
        .check_sort_permission(
            alert,
            &object(json!({ "createdByUser": { "password": "ASC" } })),
            &owner,
            &owner_held
        )
        .is_err());

    // 5. Create & update permission refusals: multi-tenant create, _id/tenant/server-owned/unknown on update,
    //    blocked column on create & update, check_owner_only_write, is_disable_only_update, is_plan_gated_column_default.
    let mut multi = owner.clone();
    multi.is_multi_tenant_request = true;
    assert!(rbac
        .check_create_permission(monitor, &object(json!({ "name": "X" })), &multi, Vec::new())
        .is_err());
    assert!(rbac
        .check_update_system_columns(monitor, &object(json!({ "_id": P1 })), &owner)
        .is_err());
    assert!(rbac
        .check_update_system_columns(monitor, &object(json!({ "projectId": P2 })), &owner)
        .is_err());
    assert!(rbac
        .check_update_system_columns(
            monitor,
            &object(json!({ "createdAt": "2026-01-01" })),
            &owner
        )
        .is_err());
    assert!(rbac
        .check_update_system_columns(monitor, &object(json!({ "unknownCol": 1 })), &owner)
        .is_err());
    rbac.check_update_system_columns(
        monitor,
        &object(json!({ "_id": P1 })),
        &InteractionProps::root(),
    )?;

    // Blocked column on create/update
    let blocked_edit = user_with_perms(
        P1,
        vec![
            UserPermission::allow("CreateProjectMonitor"),
            UserPermission::allow("EditProjectMonitor"),
            UserPermission::allow("ReadProjectMonitor"),
            UserPermission::block("EditProjectMonitor").with_team(T1, Some("Sec")),
        ],
    );
    assert!(rbac
        .check_update_permission(
            monitor,
            &object(json!({ "projectId": P1 })),
            &object(json!({ "name": "X" })),
            &blocked_edit
        )
        .is_err());

    // check_owner_only_write: no user_id denied, different userId denied, same userId ok
    let no_user = InteractionProps::default();
    assert!(rbac
        .check_owner_only_write(
            &object(json!({ "userId": U1 })),
            &no_user,
            user_tbl,
            "email"
        )
        .is_err());
    let u2 = "99999999-9999-4999-8999-999999999999";
    assert!(rbac
        .check_owner_only_write(&object(json!({ "userId": u2 })), &owner, user_tbl, "email")
        .is_err());
    rbac.check_owner_only_write(&object(json!({ "userId": U1 })), &owner, user_tbl, "email")?;

    // is_disable_only_update & is_plan_gated_column_default
    assert!(!is_disable_only_update(None));
    assert!(!is_disable_only_update(Some(&Map::new())));
    assert!(is_disable_only_update(Some(&object(
        json!({ "isEnabled": false, "isArchived": true, "disableActiveMonitoring": true })
    ))));
    assert!(!is_disable_only_update(Some(&object(
        json!({ "isEnabled": true })
    ))));

    let disabled_col = find_column(monitor, "disableActiveMonitoring").ok_or("col")?;
    assert!(is_plan_gated_column_default(disabled_col, &Value::Null));
    assert!(is_plan_gated_column_default(disabled_col, &json!(false)));
    assert!(!is_plan_gated_column_default(disabled_col, &json!(true)));
    let desc_col = find_column(monitor, "description").ok_or("desc")?;
    assert!(is_plan_gated_column_default(desc_col, &json!("")));

    // 6. rbac/mod.rs helpers: timestamp_read_permissions, effective_column_permissions,
    //    effective_relation_permissions, is_excluded_for_read_with_props (SSO awaited).
    let ts_mapped =
        timestamp_read_permissions(&["ProjectOwner", "UnAuthorizedSsoUser", "ProjectApiKey"]);
    assert_eq!(ts_mapped, vec!["ProjectOwner", "ProjectApiKey"]);

    let created_at = find_column(monitor, "createdAt").ok_or("createdAt")?;
    let version_col = find_column(monitor, "version").ok_or("version")?;
    let actor_col = find_column(monitor, "createdByActorType").ok_or("actor")?;
    assert!(
        effective_column_permissions(monitor, created_at, DatabaseRequestType::Delete).is_empty()
    );
    assert!(
        !effective_column_permissions(monitor, created_at, DatabaseRequestType::Read).is_empty()
    );
    assert!(
        !effective_column_permissions(monitor, created_at, DatabaseRequestType::Create).is_empty()
    );
    assert!(
        !effective_column_permissions(monitor, version_col, DatabaseRequestType::Read).is_empty()
    );
    assert!(
        effective_column_permissions(monitor, version_col, DatabaseRequestType::Update).is_empty()
    );
    assert!(
        !effective_column_permissions(monitor, actor_col, DatabaseRequestType::Read).is_empty()
    );
    assert!(
        effective_column_permissions(monitor, actor_col, DatabaseRequestType::Update).is_empty()
    );

    let rule_tbl = find_table("IncidentOnCallRule").ok_or("IncidentOnCallRule")?;
    if let Some(c) = find_column(rule_tbl, "criteria") {
        assert!(!effective_column_permissions(rule_tbl, c, DatabaseRequestType::Read).is_empty());
    }
    if let Some(c) = find_column(rule_tbl, "emptiedLimits") {
        assert!(!effective_column_permissions(rule_tbl, c, DatabaseRequestType::Read).is_empty());
        assert!(effective_column_permissions(rule_tbl, c, DatabaseRequestType::Update).is_empty());
    }
    if let Some(c) = find_column(rule_tbl, "workingHoursEnabled") {
        assert!(!effective_column_permissions(rule_tbl, c, DatabaseRequestType::Update).is_empty());
    }
    if let Some(r) = find_relation(monitor, "lastModifiedByUser") {
        assert!(!effective_relation_permissions(monitor, r, DatabaseRequestType::Read).is_empty());
        assert!(effective_relation_permissions(monitor, r, DatabaseRequestType::Update).is_empty());
        assert!(effective_relation_permissions(monitor, r, DatabaseRequestType::Delete).is_empty());
    }
    if let Some(r) = find_relation(rule_tbl, "workingHoursHolidayCalendar") {
        assert!(!effective_relation_permissions(rule_tbl, r, DatabaseRequestType::Read).is_empty());
    }

    let mut sso_props = user_with_perms(P1, vec![UserPermission::allow("ProjectOwner")]);
    if let Some(t) = sso_props.user_tenant_access_permission.get_mut(P1) {
        t.is_sso_sign_in_awaited = true;
    }
    assert!(is_excluded_for_read_with_props("_id", &sso_props));
    assert!(!is_excluded_for_read_with_props("createdAt", &sso_props));

    Ok(())
}

/// Regression tests for Audit Round 4 RBAC findings in `ou-db-pg`:
/// - `A4-T1-02`: Depth-2 relation filter RBAC bypass on scalar, null, array, operator, and nested values
/// - `A4-T1-03`: Withholding `CREDENTIAL_SETTINGS` non-label columns from `UserType::Workflow` through relations
/// - `A4-T1-09`: Preserving `CurrentUser` permission on non-`User` related columns when outer query is pinned
/// - `A4-T8-12`: Enforcing `is_read_only_credential` ahead of `is_master_admin`
/// - `A4-T1-01`: Stripping `User` account dates in `without_unreadable_columns` through relations
#[test]
fn audit4_rbac_regressions_depth2_workflow_current_user_readonly_and_user_dates(
) -> Result<(), Box<dyn std::error::Error>> {
    let rbac = RbacEngine::new();

    // --- A4-T1-02: Depth-2 relation filter RBAC across ALL value shapes ---
    let ai_agent_owner_team = find_table("AIAgentOwnerTeam").ok_or("AIAgentOwnerTeam")?;
    let team_and_agent_reader = user_with_perms(
        P1,
        vec![
            UserPermission::allow("ReadAIAgentOwnerTeam"),
            UserPermission::allow("ReadProjectAIAgent"),
        ],
    );
    let owner = user_with_perms(P1, vec![UserPermission::allow("ProjectOwner")]);
    let restricted_values = [
        ("bare uuid", json!(U1)),
        ("null", Value::Null),
        ("array", json!([U1])),
        ("operator", json!({ "_type": "EqualTo", "value": U1 })),
        ("is_null_op", json!({ "_type": "IsNull" })),
        ("nested_obj", json!({ "_id": U1 })),
    ];
    for (shape, val) in restricted_values {
        let query = object(json!({
            "aiAgent": { "createdByUser": val }
        }));
        let err = rbac
            .check_query_permissions(
                ai_agent_owner_team,
                &query,
                None,
                None,
                &team_and_agent_reader,
                DatabaseRequestType::Read,
                None,
            )
            .err()
            .ok_or_else(|| {
                format!("depth-2 restricted relation must be refused for shape {shape}")
            })?;
        assert!(matches!(err, DbError::NotAuthorized(_)), "{shape}: {err:?}");
        // ProjectOwner holds the inner relation permission and is allowed.
        rbac.check_query_permissions(
            ai_agent_owner_team,
            &query,
            None,
            None,
            &owner,
            DatabaseRequestType::Read,
            None,
        )?;
    }

    // --- A4-T1-03: Withhold CREDENTIAL_SETTINGS non-label columns from UserType::Workflow ---
    let status_page = find_table("StatusPage").ok_or("StatusPage")?;
    let mut workflow_owner = user_with_perms(P1, vec![UserPermission::allow("ProjectOwner")]);
    workflow_owner.user_type = UserType::Workflow;

    // Non-label column (`hostname`) on `ProjectSMTPConfig` through `StatusPage.smtpConfig` refused for Workflow
    for (label, sel, qry, srt) in [
        (
            "select",
            Some(object(json!({ "smtpConfig": { "hostname": true } }))),
            object(json!({})),
            None,
        ),
        (
            "filter",
            None,
            object(json!({ "smtpConfig": { "hostname": "smtp.example.com" } })),
            None,
        ),
        (
            "sort",
            None,
            object(json!({})),
            Some(object(json!({ "smtpConfig": { "hostname": "ASC" } }))),
        ),
    ] {
        let err = rbac
            .check_query_permissions(
                status_page,
                &qry,
                sel.as_ref(),
                srt.as_ref(),
                &workflow_owner,
                DatabaseRequestType::Read,
                None,
            )
            .err()
            .ok_or_else(|| {
                format!("Workflow {label} on CREDENTIAL_SETTINGS non-label must fail")
            })?;
        if label == "select" {
            assert!(matches!(err, DbError::BadData(_)), "{label}: {err:?}");
        } else {
            assert!(matches!(err, DbError::NotAuthorized(_)), "{label}: {err:?}");
        }
    }
    // Label column (`name`) on `ProjectSMTPConfig` remains readable for Workflow
    rbac.check_query_permissions(
        status_page,
        &object(json!({})),
        Some(&object(
            json!({ "smtpConfig": { "_id": true, "name": true } }),
        )),
        None,
        &workflow_owner,
        DatabaseRequestType::Read,
        None,
    )?;
    // `without_unreadable_columns` strips `hostname` for Workflow while keeping `name`
    let pruned = rbac.without_unreadable_columns(
        status_page,
        &object(
            json!({ "_id": true, "smtpConfig": { "_id": true, "name": true, "hostname": true } }),
        ),
        &workflow_owner,
    );
    let smtp_sel = pruned
        .get("smtpConfig")
        .and_then(Value::as_object)
        .ok_or("smtpConfig select")?;
    assert!(smtp_sel.contains_key("name"));
    assert!(!smtp_sel.contains_key("hostname"));
    // Non-workflow ProjectOwner can still filter and sort on `hostname` through `smtpConfig`
    rbac.check_query_permissions(
        status_page,
        &object(json!({ "smtpConfig": { "hostname": "smtp.example.com" } })),
        None,
        Some(&object(json!({ "smtpConfig": { "hostname": "ASC" } }))),
        &owner,
        DatabaseRequestType::Read,
        None,
    )?;

    // --- A4-T1-09: Preserve CurrentUser on non-User related columns when outer query is pinned ---
    // ProjectOwner can read every user's UserNotificationRule (so `apply_current_user_scope` does
    // NOT auto-pin the query): unpinned reads MUST strip `CurrentUser` on `userEmail`, while a
    // query explicitly pinned to `userId = U1` MUST preserve `CurrentUser` on non-User `userEmail`
    // (and STILL strip it on `User`).
    let notif_rule = find_table("UserNotificationRule").ok_or("UserNotificationRule")?;
    let caller_props = InteractionProps {
        user_id: Some(U1.to_string()),
        tenant_id: Some(P1.to_string()),
        user_type: UserType::User,
        user_global_access_permission: Some(UserGlobalAccessPermission {
            project_ids: vec![P1.to_string()],
            global_permissions: vec!["User".to_string(), "CurrentUser".to_string()],
        }),
        user_tenant_access_permission: {
            let mut m = HashMap::new();
            m.insert(
                P1.to_string(),
                UserTenantAccessPermission {
                    permissions: vec![UserPermission::allow("ProjectOwner")],
                    ..UserTenantAccessPermission::default()
                },
            );
            m
        },
        ..InteractionProps::default()
    };
    // Outer query pinned to caller's userId -> CurrentUser preserved on non-User `userEmail`,
    // so filtering and sorting on CurrentUser-only `isVerified` succeeds!
    rbac.check_query_permissions(
        notif_rule,
        &object(json!({ "userId": U1, "userEmail": { "isVerified": true } })),
        None,
        Some(&object(json!({ "userEmail": { "isVerified": "ASC" } }))),
        &caller_props,
        DatabaseRequestType::Read,
        None,
    )?;
    // Outer query NOT pinned to caller -> CurrentUser stripped on `userEmail`, so `isVerified` is refused.
    let unpinned_err = rbac
        .check_query_permissions(
            notif_rule,
            &object(json!({ "userEmail": { "isVerified": true } })),
            None,
            None,
            &caller_props,
            DatabaseRequestType::Read,
            None,
        )
        .err()
        .ok_or("unpinned filter on CurrentUser-only related column must fail")?;
    assert!(
        matches!(unpinned_err, DbError::NotAuthorized(_)),
        "{unpinned_err:?}"
    );
    let unpinned_sort_err = rbac
        .check_query_permissions(
            notif_rule,
            &object(json!({})),
            None,
            Some(&object(json!({ "userEmail": { "isVerified": "ASC" } }))),
            &caller_props,
            DatabaseRequestType::Read,
            None,
        )
        .err()
        .ok_or("unpinned sort on CurrentUser-only related column must fail")?;
    assert!(
        matches!(unpinned_sort_err, DbError::NotAuthorized(_)),
        "{unpinned_sort_err:?}"
    );
    // On `User` itself, `CurrentUser` is STILL stripped even when outer query IS pinned to caller
    // (`User.companyName` is CurrentUser-only and never queryable/sortable through a relation).
    let user_rel_err = rbac
        .check_query_permissions(
            notif_rule,
            &object(json!({ "userId": U1, "user": { "companyName": "Acme" } })),
            None,
            None,
            &caller_props,
            DatabaseRequestType::Read,
            None,
        )
        .err()
        .ok_or(
            "CurrentUser-only User column through relation must stay refused even when pinned",
        )?;
    assert!(
        matches!(user_rel_err, DbError::NotAuthorized(_)),
        "{user_rel_err:?}"
    );

    // --- A4-T8-12: is_read_only_credential enforced ahead of is_master_admin ---
    let monitor = find_table("Monitor").ok_or("Monitor")?;
    let ro_master = InteractionProps {
        is_master_admin: true,
        is_read_only_credential: true,
        ..InteractionProps::default()
    };
    let ro_root = InteractionProps {
        is_root: true,
        is_read_only_credential: true,
        ..InteractionProps::default()
    };
    // Reads allowed
    rbac.check_public_and_credential_rules(monitor, &ro_master, DatabaseRequestType::Read)?;
    // Writes refused even for is_master_admin
    for op in [
        DatabaseRequestType::Create,
        DatabaseRequestType::Update,
        DatabaseRequestType::Delete,
    ] {
        let err = rbac
            .check_public_and_credential_rules(monitor, &ro_master, op)
            .err()
            .ok_or("read-only master admin write must fail")?;
        assert!(matches!(err, DbError::NotAuthorized(_)), "{op:?}: {err:?}");
    }
    let create_err = rbac
        .check_create_permission(
            monitor,
            &object(json!({ "name": "x" })),
            &ro_master,
            Vec::new(),
        )
        .err()
        .ok_or("read-only master admin create must fail")?;
    assert!(matches!(create_err, DbError::NotAuthorized(_)));
    let update_err = rbac
        .check_query_permissions(
            monitor,
            &object(json!({})),
            None,
            None,
            &ro_master,
            DatabaseRequestType::Update,
            None,
        )
        .err()
        .ok_or("read-only master admin update must fail")?;
    assert!(matches!(update_err, DbError::NotAuthorized(_)));
    // Root still bypasses
    rbac.check_public_and_credential_rules(monitor, &ro_root, DatabaseRequestType::Create)?;

    // --- A4-T1-01: without_unreadable_columns strips User account dates through relation ---
    let team_member = find_table("TeamMember").ok_or("TeamMember")?;
    let pruned_tm = rbac.without_unreadable_columns(
        team_member,
        &object(json!({
            "_id": true,
            "user": {
                "_id": true,
                "name": true,
                "createdAt": true,
                "updatedAt": true,
                "deletedAt": true,
                "version": true
            }
        })),
        &owner,
    );
    let user_sel = pruned_tm
        .get("user")
        .and_then(Value::as_object)
        .ok_or("user select")?;
    assert!(user_sel.contains_key("name"));
    for date_col in ["createdAt", "updatedAt", "deletedAt", "version"] {
        assert!(
            !user_sel.contains_key(date_col),
            "{date_col} must be stripped from related User select"
        );
    }

    Ok(())
}

/// How a person is reached, by the record that says so: the relation of a notification rule to it,
/// and the column holding it.
const REACHED_BY: &[(&str, &str)] = &[
    ("userCall", "phone"),
    ("userEmail", "email"),
    ("userMattermost", "mattermostUserId"),
    ("userMicrosoftTeams", "microsoftTeamsUserId"),
    ("userSlack", "slackUserId"),
    ("userSms", "phone"),
    ("userTelegram", "telegramChatId"),
    ("userWhatsApp", "phone"),
];

/// `OwnerOnlyColumnPermission`: an administrator reads everybody's notification rules, but through
/// them, and in what they filter and sort them by, how one person is reached only when the read is
/// of their own rules. The query of the read says whose they are, by naming the caller alone.
#[test]
fn how_a_person_is_reached_is_read_only_of_the_callers_own_rows(
) -> Result<(), Box<dyn std::error::Error>> {
    let rbac = RbacEngine::new();
    let rule = find_table("UserNotificationRule").ok_or("UserNotificationRule")?;
    let owner = user_with_perms(P1, vec![UserPermission::allow("ProjectOwner")]);
    let check = |query: &Value, select: &Value, sort: &Value, props: &InteractionProps| {
        rbac.check_query_permissions(
            rule,
            &object(query.clone()),
            Some(&object(select.clone())),
            Some(&object(sort.clone())),
            props,
            DatabaseRequestType::Read,
            None,
        )
        .map(|_| ())
    };
    let with = |query: &Value, relation: &str, filter: Value| {
        let mut query = object(query.clone());
        query.insert(relation.to_string(), filter);
        Value::Object(query)
    };
    let (none, id) = (json!({}), json!({ "_id": true }));
    let everybodys = [
        json!({}),
        json!({ "userId": U2 }),
        json!({ "userId": { "_type": "NotEqual", "value": U1 } }),
        json!({ "userId": { "_type": "Includes", "value": [U1] } }),
    ];
    let their_own = [
        json!({ "userId": U1 }),
        json!({ "userId": { "_type": "ObjectID", "value": U1.to_uppercase() } }),
    ];
    for (relation, column) in REACHED_BY {
        let method = find_relation(rule, relation)
            .and_then(target_table_of)
            .ok_or("no notification method")?
            .singular_name;
        let select = json!({ *relation: { *column: true } });
        let sort = json!({ *relation: { *column: "ASC" } });
        let filter = json!({ *column: "+15550001111" });
        for query in &everybodys {
            let refused = |answer: Result<(), DbError>, sentence: String| {
                assert_eq!(answer, Err(DbError::NotAuthorized(sentence)), "{query}");
            };
            refused(
                check(query, &select, &none, &owner),
                format!("You do not have permissions to read {column} of {method} through {relation} on Notification Rule. This column belongs to the user it was created for, so it can only be read by a query restricted to your own records."),
            );
            let by_it = format!("You do not have permissions to query on {column} of {method} through {relation} on Notification Rule. This column belongs to the user it was created for, so it can only be queried by a request restricted to your own records.");
            for filter in [filter.clone(), json!([filter])] {
                let filtered = with(query, relation, filter);
                refused(check(&filtered, &id, &none, &owner), by_it.clone());
            }
            refused(
                check(query, &id, &sort, &owner),
                format!("You do not have permissions to sort on - {column} of {method} through {relation}. This column belongs to the user it was created for, so a list can be sorted by it only when the query is restricted to your own records."),
            );
        }
        for query in &their_own {
            let filtered = with(query, relation, filter.clone());
            assert_eq!(check(&filtered, &select, &sort, &owner), Ok(()), "{query}");
        }
        // OneUptime itself and a server admin read everybody's.
        let filtered = with(&none, relation, filter);
        let mut server_admin = owner.clone();
        server_admin.is_master_admin = true;
        for props in [InteractionProps::root(), server_admin] {
            assert_eq!(check(&filtered, &select, &sort, &props), Ok(()));
        }
    }
    Ok(())
}

/// The same of the records that hold it, asked by what names them: selected, sorted by, compared by
/// itself or inside a search, a group of filters or a filter by linked records.
#[test]
fn how_a_person_is_reached_is_named_only_in_a_read_of_the_callers_own_rows(
) -> Result<(), Box<dyn std::error::Error>> {
    let rbac = RbacEngine::new();
    let caller = user_with_perms(P1, vec![UserPermission::allow("ProjectOwner")]);
    let held = RbacEngine::held_permissions_for(&caller, Some(P1));
    for (table, column) in contact_details() {
        let refused = DbError::NotAuthorized(format!("You do not have permissions to read {column} on {}. This column belongs to the user it was created for, so it can only be read by a query restricted to your own records.", table.singular_name));
        let selected =
            rbac.check_select_permission(table, &object(json!({ column: true })), &caller, &held);
        assert_eq!(selected.err(), Some(refused.clone()));
        let sorted =
            rbac.check_sort_permission(table, &object(json!({ column: "ASC" })), &caller, &held);
        assert_eq!(sorted, Err(DbError::NotAuthorized(format!("You do not have permissions to sort on - {column}. This column belongs to the user it was created for, so a list can be sorted by it only when the query is restricted to your own records."))));
        let is_protected = find_column(table, column)
            .is_some_and(|column| column.encrypted || column.secret || column.hashed);
        for (key, filter) in [
            (column, json!("+15550001111")),
            (column, json!({ "_type": "Search", "value": "+1555" })),
            (
                "multiSearch",
                json!({ "_type": "MultiSearch", "value": "+1555", "fields": ["_id", column] }),
            ),
            (
                "filterGroups",
                json!({ "_type": "FilterGroups", "match": "AnyOf", "groups": [{ "_id": T1 }, { column: "+15550001111" }] }),
            ),
            (
                "linkedTo",
                json!({ "_type": "LinkedTo", "match": "AnyOf", "relations": { column: [T1] } }),
            ),
        ] {
            let query = |whose: &str| object(json!({ "userId": whose, key: filter }));
            let check = |query: Map<String, Value>| {
                rbac.check_query_columns_permission(table, &query, &caller, &held)
            };
            assert_eq!(
                check(object(json!({ key: filter }))),
                Err(refused.clone()),
                "{key}"
            );
            assert_eq!(check(query(U2)), Err(refused.clone()), "{key}");
            // In their own rows a person finds one by it, unless it is stored encrypted: a filter
            // compares the stored text.
            let own = check(query(U1));
            assert_eq!(own.is_err(), is_protected, "{key} {column}: {own:?}");
        }
    }
    Ok(())
}

/// `QueryPermission.checkRelationPermission`: records are found by what they link to with the read
/// of the relation that links them, as a select of it is. The linked record's own read is not
/// asked: who sees an incident's monitors filters by one without reading monitors, and who does not
/// see which teams a sign-on adds people to does not find out by reading teams.
#[test]
fn records_are_found_by_what_they_link_to_with_the_read_of_the_relation(
) -> Result<(), Box<dyn std::error::Error>> {
    let rbac = RbacEngine::new();
    let check = |table: &str, permissions: &[&str], relation: &str| {
        let table = find_table(table).ok_or(DbError::BadData(format!("no table {table}")))?;
        let permissions = permissions.iter().map(|name| UserPermission::allow(*name));
        let filter =
            json!({ "_type": "LinkedTo", "match": "AnyOf", "relations": { relation: [T2] } });
        rbac.check_query_permissions(
            table,
            &object(json!({ "linkedTo": filter })),
            Some(&object(json!({ "_id": true }))),
            None,
            &user_with_perms(P1, permissions.collect()),
            DatabaseRequestType::Read,
            None,
        )
        .map(|_| ())
    };
    for (table, permission, relation) in [
        ("Incident", "IncidentViewer", "monitors"),
        ("Incident", "IncidentViewer", "labels"),
        ("Alert", "AlertViewer", "monitorId"),
        ("StatusPage", "StatusPageViewer", "labels"),
        ("Probe", "MonitorViewer", "labels"),
        ("ProjectSSO", "Viewer", "teams"),
        ("AIAgent", "ProjectOwner", "createdByUserId"),
        // The people of a team, through the table that holds them.
        ("Team", "Viewer", "members"),
        ("Team", "ReadProjectTeam", "members"),
    ] {
        assert_eq!(
            check(table, &[permission], relation),
            Ok(()),
            "{table}.{relation}"
        );
    }
    let need = |column: &str, permissions: &str| {
        Err(DbError::NotAuthorized(format!("You do not have permissions to query on - {column}. You need one of these permissions: {permissions}.")))
    };
    assert_eq!(
        check("ProjectSSO", &["ProjectUser", "ReadProjectTeam"], "teams"),
        need("teams", "Project Owner, Project Admin, Project Member, Viewer, Settings Admin, Settings Member, Settings Viewer, Read Project SSO")
    );
    assert_eq!(
        check("ProjectOIDC", &["ProjectUser", "ReadProjectDomain"], "domains"),
        need("domains", "Project Owner, Project Admin, Project Member, Viewer, Settings Admin, Settings Member, Settings Viewer, Read Project OIDC")
    );
    assert_eq!(
        check("Probe", &["ReadProjectMonitor", "ReadProjectLabel"], "labels"),
        need("labels", "Project Owner, Project Admin, Project Member, Viewer, Monitor Admin, Monitor Member, Monitor Viewer, Settings Admin, Settings Member, Settings Viewer, Read Probe")
    );
    assert_eq!(
        check("AIAgent", &["ProjectAdmin"], "createdByUserId"),
        need("createdByUserId", "Project Owner")
    );
    // Every list of linked records, by every permission that reads the list.
    let mut lists = 0;
    for table in ou_schema_ir::pg_tables() {
        for relation in table.relations() {
            if relation.relation_type != "many-to-many" {
                continue;
            }
            lists += 1;
            let readers =
                effective_relation_permissions(table, relation, DatabaseRequestType::Read);
            let caller = user_with_perms(P1, Vec::new());
            for reader in readers.into_iter().filter(|name| *name != "Public") {
                let held = HeldPermissions::from_rows(&[UserPermission::allow(reader)], &[]);
                let filter = json!({ "_type": "LinkedTo", "match": "NoneOf", "relations": { relation.property_name: [T2] } });
                let filter = object(json!({ "linkedTo": filter }));
                assert_eq!(
                    rbac.check_query_columns_permission(table, &filter, &caller, &held),
                    Ok(()),
                    "{}.{} by {reader}",
                    table.table_name,
                    relation.property_name
                );
            }
        }
    }
    assert!(lists > 400, "{lists} lists of linked records");
    Ok(())
}

/// `QueryPermission.checkLinkTableRelationPermission`: the people of a team are the rows of its
/// members, so finding the teams they are in reads those rows: with the read of them, and not
/// against a block on it.
#[test]
fn the_teams_somebody_is_in_are_found_with_the_read_of_the_members(
) -> Result<(), Box<dyn std::error::Error>> {
    let rbac = RbacEngine::new();
    let team = find_table("Team").ok_or("Team")?;
    let filter = json!({ "_type": "LinkedTo", "match": "AnyOf", "relations": { "members": [U2] } });
    let filter = object(json!({ "linkedTo": filter }));
    let check = |permissions: Vec<UserPermission>| {
        let caller = user_with_perms(P1, permissions);
        let held = RbacEngine::held_permissions_for(&caller, Some(P1));
        rbac.check_query_columns_permission(team, &filter, &caller, &held)
    };
    assert_eq!(check(vec![UserPermission::allow("ProjectMember")]), Ok(()));
    let block = UserPermission::block("ReadProjectTeam").with_team(T1, Some("Ops"));
    assert_eq!(
        check(vec![UserPermission::allow("Viewer"), block]),
        Err(DbError::NotAuthorized("You are not authorized to read Team Member because Read Teams is in the \"Ops\" team's permission block list.".to_string()))
    );
    // Reading their own membership says nothing of anybody else's.
    assert_eq!(
        check(Vec::new()),
        Err(DbError::NotAuthorized("You do not have permissions to query on - teamId of Team Member through members. You need one of these permissions: Project Owner, Project Admin, Project Member, Viewer, Project User, Settings Admin, Settings Member, Settings Viewer, Read Teams.".to_string()))
    );
    Ok(())
}

/// `QueryPermission.checkRelationQueryPermission`: a select follows a relation once. A relation of
/// the related record is read by nobody, not even the id it holds: what the caller may see of that
/// record is asked of nobody.
#[test]
fn a_relation_of_a_related_record_is_read_by_nobody() -> Result<(), Box<dyn std::error::Error>> {
    let rbac = RbacEngine::new();
    let sms = find_table("SmsLog").ok_or("SmsLog")?;
    let incident = find_table("Incident").ok_or("Incident")?;
    let owner = user_with_perms(P1, vec![UserPermission::allow("ProjectOwner")]);
    let read = |table: &PgTableDescriptor, select: Value| {
        rbac.check_query_permissions(
            table,
            &Map::new(),
            Some(&object(select)),
            None,
            &owner,
            DatabaseRequestType::Read,
            None,
        )
        .map(|_| ())
    };
    let deep = "You cannot query deep relations. Querying deep relations is not supported.";
    for (table, select, refusal) in [
        (sms, json!({ "userOnCallLogTimeline": { "triggeredByIncident": true } }), "Column triggeredByIncident on User On-Call Log Timeline does not support read on relation query."),
        // Read as true, or as anything the compiler takes for selected.
        (sms, json!({ "userOnCallLogTimeline": { "userSms": 1 } }), "Column userSms on User On-Call Log Timeline does not support read on relation query."),
        (incident, json!({ "monitors": { "labels": true } }), "Column labels on Monitor does not support read on relation query."),
        (incident, json!({ "project": { "createdByUser": true } }), "Column createdByUser on Project does not support read on relation query."),
        (sms, json!({ "userOnCallLogTimeline": { "userSms": { "phone": true } } }), deep),
        (sms, json!({ "userOnCallLogTimeline": { "userSms": {} } }), deep),
        (sms, json!({ "userOnCallLogTimeline": { "userSms": [] } }), deep),
        (sms, json!({ "userOnCallLogTimeline": { "nowhere": true } }), "Column nowhere not found on User On-Call Log Timeline"),
    ] {
        assert_eq!(
            read(table, select.clone()),
            Err(DbError::BadData(refusal.to_string())),
            "{select}"
        );
    }
    for select in [
        json!({ "userOnCallLogTimeline": { "_id": true, "userSmsId": true } }),
        json!({ "userOnCallLogTimeline": { "_id": true, "userSms": false } }),
        json!({ "userOnCallLogTimeline": true }),
    ] {
        assert_eq!(read(sms, select.clone()), Ok(()), "{select}");
    }
    Ok(())
}

/// `SelectPermission.withoutUnreadableColumns`: a read that asks for what its caller may read is
/// left without the rest in one project, whose permissions the caller holds. A read across
/// projects is weighed in each of them, and one of OneUptime's own or a server admin's in none:
/// their select is left whole, for the check of each to say what is wrong with it.
#[test]
fn only_a_read_of_one_project_is_left_without_what_its_caller_may_not_read(
) -> Result<(), Box<dyn std::error::Error>> {
    let rbac = RbacEngine::new();
    let repository = find_table("CodeRepository").ok_or("CodeRepository")?;
    let select = json!({ "_id": true, "createdAt": true, "name": true, "project": true, "labels": { "name": true }, "gitHubAppInstallationId": true, "secretToken": true, "nowhere": true });
    let kept = |props: &InteractionProps| {
        let select = object(select.clone());
        Value::Object(rbac.without_unreadable_columns(repository, &select, props))
    };
    let viewer = user_with_perms(P1, vec![UserPermission::allow("Viewer")]);
    // A name the table does not have is refused, and not left out: the caller misspelled it.
    assert_eq!(
        kept(&viewer),
        json!({ "_id": true, "createdAt": true, "name": true, "project": true, "labels": { "name": true }, "nowhere": true })
    );
    let nobody = user_with_perms(P1, Vec::new());
    assert_eq!(
        kept(&nobody),
        json!({ "_id": true, "createdAt": true, "nowhere": true })
    );
    let props = |change: fn(&mut InteractionProps)| {
        let mut props = viewer.clone();
        change(&mut props);
        props
    };
    for whole in [
        props(|props| props.is_multi_tenant_request = true),
        props(|props| {
            props.is_multi_tenant_request = true;
            props.tenant_id = None;
        }),
        props(|props| props.tenant_id = None),
        props(|props| props.is_root = true),
        props(|props| props.is_master_admin = true),
    ] {
        assert_eq!(kept(&whole), select, "{whole:?}");
    }
    Ok(())
}

/// Relations read on narrower label or owner grants than their table (`#11429`, `#21314`) are
/// recorded in `ColumnWithholdingPlan` when selected and narrow `LinkedTo` / direct filters.
#[test]
fn a_relation_kept_to_labels_or_owners_is_withheld_and_narrows_linked_to_queries(
) -> Result<(), Box<dyn std::error::Error>> {
    let rbac = RbacEngine::new();
    let probe = find_table("Probe").ok_or("Probe")?;
    let team_id = "22222222-2222-4222-8222-222222222222";
    let read = DatabaseRequestType::Read;

    let label_props = user_with_perms(
        P1,
        vec![
            UserPermission::allow("ReadProjectMonitor"),
            UserPermission::allow("ReadProjectProbe")
                .with_labels([L1])
                .with_scope(PermissionScope::Labels),
            UserPermission::allow("ReadProjectLabel"),
            UserPermission::allow("ProjectOwner")
                .with_labels([L1])
                .with_scope(PermissionScope::Labels),
        ],
    );
    let select = object(json!({
        "name": true,
        "labels": { "name": true },
        "createdByUser": { "_id": true, "name": true },
    }));
    let selected = rbac.check_query_permissions(
        probe,
        &Map::new(),
        Some(&select),
        None,
        &label_props,
        read,
        None,
    )?;
    let l1_id = uuid(L1)?;
    let team_uuid = uuid(team_id)?;
    assert_eq!(
        selected.withholding.columns_kept_to_labels,
        HashMap::from([
            ("labels".to_string(), vec![l1_id]),
            ("createdByUser".to_string(), vec![l1_id]),
        ])
    );

    let linked_labels = object(json!({
        "linkedTo": {
            "_type": "LinkedTo",
            "match": "AnyOf",
            "relations": { "labels": [L2] },
        }
    }));
    let linked_creator = object(json!({
        "linkedTo": {
            "_type": "LinkedTo",
            "match": "AnyOf",
            "relations": { "createdByUser": [U1] },
        }
    }));
    for query in [&linked_labels, &linked_creator] {
        let filtered =
            rbac.check_query_permissions(probe, query, None, None, &label_props, read, None)?;
        assert!(
            filtered
                .branches
                .iter()
                .all(|b| b.scope_predicates.iter().any(|p| matches!(
                    p,
                    ScopePredicate::HasAnyLabel { label_ids, .. } if label_ids == &[l1_id]
                ))),
            "{:?}",
            filtered.branches
        );
    }

    let sso = find_table("StatusPageSSO").ok_or("StatusPageSSO")?;
    let owned_props = user_with_perms(
        P1,
        vec![
            UserPermission::allow("Viewer"),
            UserPermission::allow("ReadStatusPageSSO")
                .with_scope(PermissionScope::Owned)
                .with_team(team_id, None::<String>),
        ],
    );
    let select_creator = object(json!({
        "name": true,
        "createdByUser": { "_id": true, "name": true },
    }));
    let selected_owned = rbac.check_query_permissions(
        sso,
        &Map::new(),
        Some(&select_creator),
        None,
        &owned_props,
        read,
        None,
    )?;
    assert_eq!(
        selected_owned.withholding.columns_kept_to_owners,
        HashMap::from([(
            "createdByUser".to_string(),
            (Some(uuid(U1)?), vec![team_uuid]),
        )])
    );

    let filtered_owner =
        rbac.check_query_permissions(sso, &linked_creator, None, None, &owned_props, read, None)?;
    assert!(
        filtered_owner.branches.iter().all(|b| {
            b.scope_predicates.iter().any(|p| {
                matches!(
                    p,
                    ScopePredicate::InOwnedRecords { column, grant_team_ids, .. }
                        if column == "statusPageId" && grant_team_ids == &[team_uuid]
                )
            })
        }),
        "{:?}",
        filtered_owner.branches
    );
    Ok(())
}

#[test]
fn multi_tenant_and_self_reads_enforce_unpaid_subscription_and_unknown_plan_fail_closed(
) -> Result<(), Box<dyn std::error::Error>> {
    let hosted = RbacEngine::new().with_billing_enabled(true);
    let self_hosted = RbacEngine::new().with_billing_enabled(false);
    let incident = find_table("Incident").ok_or("Incident")?;
    let project = find_table("Project").ok_or("Project")?;
    let notification_rule = find_table("UserNotificationRule").ok_or("UserNotificationRule")?;
    let user_email = find_table("UserEmail").ok_or("UserEmail")?;
    let read = DatabaseRequestType::Read;

    // Billing enabled: tables locked when unpaid require project plan lookup even on Free plan.
    assert!(hosted.is_held_to_a_plan(incident, read));
    assert!(hosted.is_held_to_a_plan(notification_rule, read));
    // Tables allowed when unpaid with no non-Free read gate are not held to a plan.
    assert!(!hosted.is_held_to_a_plan(project, read));
    assert!(!hosted.is_held_to_a_plan(user_email, read));
    // Billing disabled: never held to a plan.
    assert!(!self_hosted.is_held_to_a_plan(incident, read));

    let p3 = "99999999-9999-4999-8999-999999999999";
    let mut mt = InteractionProps::for_user(U1, None::<String>);
    mt.is_multi_tenant_request = true;
    mt.user_global_access_permission = Some(UserGlobalAccessPermission {
        project_ids: vec![P1.into(), P2.into(), p3.into()],
        global_permissions: vec!["CurrentUser".into()],
    });
    for pid in [P1, P2, p3] {
        mt.user_tenant_access_permission.insert(
            pid.to_string(),
            UserTenantAccessPermission {
                permissions: vec![UserPermission::allow("ProjectOwner")],
                is_sso_sign_in_awaited: false,
            },
        );
    }
    // P1 is paid, P2 is unpaid, p3 is missing from `project_plans` (failed lookup).
    mt.project_plans.insert(
        P1.to_string(),
        crate::props::ProjectPlan {
            plan: PlanType::Free,
            is_subscription_unpaid: false,
        },
    );
    mt.project_plans.insert(
        P2.to_string(),
        crate::props::ProjectPlan {
            plan: PlanType::Growth,
            is_subscription_unpaid: true,
        },
    );

    // Multi-tenant read on Incident keeps ONLY P1 (drops unpaid P2 and unknown-plan p3).
    let res = hosted.check_query_permissions(incident, &Map::new(), None, None, &mt, read, None)?;
    let reached: Vec<&str> = res
        .branches
        .iter()
        .filter_map(|b| b.query.get("projectId").and_then(Value::as_str))
        .collect();
    assert_eq!(reached, vec![P1]);

    // When all projects are unpaid or unknown-plan, multi-tenant read is refused.
    let mut all_blocked = mt.clone();
    all_blocked.project_plans.remove(P1);
    all_blocked.user_tenant_access_permission.remove(P1);
    let err = hosted
        .check_query_permissions(incident, &Map::new(), None, None, &all_blocked, read, None)
        .err()
        .ok_or("expected refusal when no project is paid/known")?;
    assert!(matches!(err, DbError::NotAuthorized(_)), "{err:?}");

    // Project itself (`allow_access_if_subscription_is_unpaid = true`) still lists all 3 projects.
    let proj_res =
        hosted.check_query_permissions(project, &Map::new(), None, None, &mt, read, None)?;
    assert_eq!(proj_res.branches.len(), 3);

    // Tenantless `reads_as_oneself` on an unpaid-locked table keeps ONLY P1.
    let mut self_read = mt.clone();
    self_read.is_multi_tenant_request = false;
    let self_res = hosted.check_query_permissions(
        notification_rule,
        &Map::new(),
        None,
        None,
        &self_read,
        read,
        None,
    )?;
    let self_reached: Vec<&str> = self_res
        .branches
        .iter()
        .filter_map(|b| b.query.get("projectId").and_then(Value::as_str))
        .collect();
    assert_eq!(self_reached, vec![P1]);

    // Tenantless `reads_as_oneself` on `UserEmail` (`allow_access_if_subscription_is_unpaid = true`)
    // keeps all 3 projects.
    let email_res = hosted.check_query_permissions(
        user_email,
        &Map::new(),
        None,
        None,
        &self_read,
        read,
        None,
    )?;
    assert_eq!(email_res.branches.len(), 3);
    Ok(())
}

/// Sign-in secrets (`User.password`, `User.passwordSalt`, `User.resetPasswordToken`,
/// `User.magicLinkToken`, `DashboardPrivateUser.password`, `FormPrivateUser.password`,
/// `UserTotpAuth.twoFactorSecret`, `UserTotpAuth.twoFactorOtpUrl`) must never be readable or
/// filterable/sortable by any non-root caller (normal session, master admin, or Master API Key),
/// while internal server (`is_root`) queries and UI-required columns keep working.
#[test]
fn sign_in_secrets_are_refused_for_every_caller_except_root(
) -> Result<(), Box<dyn std::error::Error>> {
    let rbac = RbacEngine::new();
    let user = find_table("User").ok_or("User")?;
    let totp = find_table("UserTotpAuth").ok_or("UserTotpAuth")?;
    let incident = find_table("Incident").ok_or("Incident")?;
    let global_config = find_table("GlobalConfig").ok_or("GlobalConfig")?;
    let status_page = find_table("StatusPage").ok_or("StatusPage")?;
    let subscriber = find_table("StatusPageSubscriber").ok_or("StatusPageSubscriber")?;
    let read = DatabaseRequestType::Read;

    let normal = InteractionProps::for_user(U1, None::<String>);
    let admin = InteractionProps::master_admin(Some(U1));
    let mut master_key = InteractionProps::master_admin(Some(U1));
    master_key.api_key_name = Some("Master API Key".to_string());
    let root = InteractionProps::root();

    let non_root_callers = [
        ("user", &normal),
        ("admin", &admin),
        ("master_key", &master_key),
    ];

    // 1. User.password and sibling sign-in secret columns: refused in select, query, and sort.
    for col in [
        "password",
        "passwordSalt",
        "resetPasswordToken",
        "magicLinkToken",
    ] {
        let sel = object(json!({ col: true }));
        let sort = object(json!({ col: "ASC" }));
        let queries = [
            object(json!({ col: { "_type": "Search", "value": "scrypt" } })),
            object(json!({ col: { "_type": "IsNull" } })),
            object(json!({ "_m": { "_type": "MultiSearch", "value": "scrypt", "fields": [col] } })),
            object(
                json!({ "_f": { "_type": "FilterGroups", "match": "AnyOf", "groups": [{ col: "x" }] } }),
            ),
        ];
        for (who, props) in &non_root_callers {
            assert!(
                matches!(
                    rbac.check_query_permissions(
                        user,
                        &Map::new(),
                        Some(&sel),
                        None,
                        props,
                        read,
                        None
                    ),
                    Err(DbError::NotAuthorized(_))
                ),
                "{who} select User.{col} must be refused"
            );
            assert!(
                matches!(
                    rbac.check_query_permissions(
                        user,
                        &Map::new(),
                        None,
                        Some(&sort),
                        props,
                        read,
                        None
                    ),
                    Err(DbError::NotAuthorized(_))
                ),
                "{who} sort User.{col} must be refused"
            );
            for q in &queries {
                assert!(
                    matches!(
                        rbac.check_query_permissions(user, q, None, None, props, read, None),
                        Err(DbError::NotAuthorized(_))
                    ),
                    "{who} query User.{col} ({q:?}) must be refused"
                );
            }
        }
        // Internal server (is_root) remains allowed.
        rbac.check_query_permissions(
            user,
            &queries[0],
            Some(&sel),
            Some(&sort),
            &root,
            read,
            None,
        )?;
    }

    // 2. Nested relation select/query/sort on Incident.createdByUser.password refused even for admin & Master API Key.
    let rel_sel = object(json!({ "createdByUser": { "password": true } }));
    let rel_q = object(
        json!({ "createdByUser": { "password": { "_type": "Search", "value": "scrypt" } } }),
    );
    let rel_sort = object(json!({ "createdByUser": { "password": "ASC" } }));
    for (who, props) in [("admin", &admin), ("master_key", &master_key)] {
        assert!(
            matches!(
                rbac.check_query_permissions(
                    incident,
                    &Map::new(),
                    Some(&rel_sel),
                    None,
                    props,
                    read,
                    None
                ),
                Err(DbError::NotAuthorized(_))
            ),
            "{who} relation select createdByUser.password must be refused"
        );
        assert!(
            matches!(
                rbac.check_query_permissions(incident, &rel_q, None, None, props, read, None),
                Err(DbError::NotAuthorized(_))
            ),
            "{who} relation query createdByUser.password must be refused"
        );
        assert!(
            matches!(
                rbac.check_query_permissions(
                    incident,
                    &Map::new(),
                    None,
                    Some(&rel_sort),
                    props,
                    read,
                    None
                ),
                Err(DbError::NotAuthorized(_))
            ),
            "{who} relation sort createdByUser.password must be refused"
        );
    }

    // 3. UserTotpAuth.twoFactorOtpUrl and twoFactorSecret: refused in all filters and sorts.
    for col in ["twoFactorOtpUrl", "twoFactorSecret"] {
        let sort = object(json!({ col: "ASC" }));
        let queries = [
            object(json!({ col: { "_type": "Search", "value": "secret=AB" } })),
            object(json!({ col: "otpauth://totp/x" })),
            object(json!({ col: { "_type": "IsNull" } })),
            object(json!({ col: { "_type": "NotNull" } })),
            object(json!({ "_m": { "_type": "MultiSearch", "value": "AB", "fields": [col] } })),
            object(
                json!({ "_f": { "_type": "FilterGroups", "match": "AllOf", "groups": [{ col: { "_type": "Search", "value": "AB" } }] } }),
            ),
        ];
        for (who, props) in &non_root_callers {
            assert!(
                matches!(
                    rbac.check_query_permissions(
                        totp,
                        &Map::new(),
                        None,
                        Some(&sort),
                        props,
                        read,
                        None
                    ),
                    Err(DbError::NotAuthorized(_))
                ),
                "{who} sort UserTotpAuth.{col} must be refused"
            );
            for q in &queries {
                assert!(
                    matches!(
                        rbac.check_query_permissions(totp, q, None, None, props, read, None),
                        Err(DbError::NotAuthorized(_))
                    ),
                    "{who} query UserTotpAuth.{col} ({q:?}) must be refused"
                );
            }
        }
        rbac.check_query_permissions(totp, &queries[0], None, Some(&sort), &root, read, None)?;
    }

    // 4. without_unreadable_columns strips never-selectable columns for master admin while keeping root intact.
    let all_user = object(json!({
        "_id": true,
        "email": true,
        "password": true,
        "passwordSalt": true,
        "resetPasswordToken": true,
        "magicLinkToken": true
    }));
    let cleaned_admin = rbac.without_unreadable_columns(user, &all_user, &admin);
    assert!(cleaned_admin.contains_key("email"));
    for secret in [
        "password",
        "passwordSalt",
        "resetPasswordToken",
        "magicLinkToken",
    ] {
        assert!(
            !cleaned_admin.contains_key(secret),
            "admin readableColumnsOnly kept {secret}"
        );
    }
    let cleaned_root = rbac.without_unreadable_columns(user, &all_user, &root);
    assert!(cleaned_root.contains_key("password"));

    // 5. Legitimate AdminDashboard / Dashboard UI reads still work, including admin-only
    //    configuration secrets (`EnterpriseLicense.licenseKey`, `CustomNotificationChannel.secret`).
    let enterprise_license = find_table("EnterpriseLicense").ok_or("EnterpriseLicense")?;
    let custom_channel =
        find_table("CustomNotificationChannel").ok_or("CustomNotificationChannel")?;
    let signing_key = find_table("InstanceTokenSigningKey").ok_or("InstanceTokenSigningKey")?;
    rbac.check_query_permissions(
        global_config,
        &Map::new(),
        Some(&object(json!({ "smtpPassword": true }))),
        None,
        &admin,
        read,
        None,
    )?;
    rbac.check_query_permissions(
        status_page,
        &Map::new(),
        Some(&object(json!({ "masterPassword": true }))),
        None,
        &admin,
        read,
        None,
    )?;
    rbac.check_query_permissions(
        enterprise_license,
        &Map::new(),
        Some(&object(json!({ "licenseKey": true }))),
        None,
        &admin,
        read,
        None,
    )?;
    rbac.check_query_permissions(
        custom_channel,
        &Map::new(),
        Some(&object(json!({ "secret": true, "mqttPassword": true }))),
        None,
        &admin,
        read,
        None,
    )?;
    assert!(matches!(
        rbac.check_query_permissions(
            signing_key,
            &Map::new(),
            Some(&object(json!({ "signingKey": true }))),
            None,
            &admin,
            read,
            None,
        ),
        Err(DbError::NotAuthorized(_))
    ));
    rbac.check_query_permissions(
        subscriber,
        &object(json!({ "subscriberWebhook": { "_type": "NotNull" } })),
        None,
        None,
        &admin,
        read,
        None,
    )?;

    // R4-AUTHZ-003: server-only secret hashes, verification codes, and WebAuthn challenges
    // must never be selectable or filterable by master admins / Master API Key.
    for (table_name, col_name) in [
        ("UserTwoFactorBackupCode", "codeHash"),
        ("UserEmail", "verificationCode"),
        ("UserCall", "verificationCode"),
        ("UserSMS", "verificationCode"),
        ("UserWhatsApp", "verificationCode"),
        ("UserIncomingCallNumber", "verificationCode"),
        ("User", "alertPhoneVerificationCode"),
        ("User", "webauthnAuthenticationChallenge"),
        ("User", "webauthnRegistrationChallenge"),
        ("OnCallDutyPolicyScheduleCalendarFeed", "tokenHash"),
        ("OnCallDutyPolicyScheduleCalendarFeed", "previousTokenHash"),
        ("ProjectOnCallCalendarFeed", "tokenHash"),
        ("ProjectOnCallCalendarFeed", "previousTokenHash"),
        ("ScheduledMaintenanceCalendarFeed", "tokenHash"),
        ("ScheduledMaintenanceCalendarFeed", "previousTokenHash"),
        ("UserOnCallCalendarFeed", "tokenHash"),
        ("UserOnCallCalendarFeed", "previousTokenHash"),
        ("CloudConnection", "streamKeyHashes"),
        ("KubernetesAiAgent", "keyHash"),
        ("ResourceAiAgent", "keyHash"),
        ("McpOAuthClient", "clientSecretHash"),
        ("McpOAuthToken", "tokenHash"),
        ("WorkflowVariable", "content"),
        ("CloudAccount", "aiAgentKeys"),
    ] {
        let tbl = find_table(table_name).ok_or(table_name)?;
        assert!(
            matches!(
                rbac.check_query_permissions(
                    tbl,
                    &Map::new(),
                    Some(&object(json!({ col_name: true }))),
                    None,
                    &admin,
                    read,
                    None,
                ),
                Err(DbError::NotAuthorized(_))
            ),
            "expected master admin select on {table_name}.{col_name} to be refused"
        );
        assert!(
            matches!(
                rbac.check_query_permissions(
                    tbl,
                    &object(json!({ col_name: "probe" })),
                    None,
                    None,
                    &admin,
                    read,
                    None,
                ),
                Err(DbError::NotAuthorized(_))
            ),
            "expected master admin filter on {table_name}.{col_name} to be refused"
        );
    }
    Ok(())
}

/// A record says who made it and who changed it last, by their ID and as the person they are, with
/// their name. Who is refused the one is refused the other: in what a read shows, in what it
/// compares, and in what it leaves out by itself.
#[test]
fn who_made_a_record_is_read_by_who_reads_their_id() -> Result<(), Box<dyn std::error::Error>> {
    let rbac = RbacEngine::new();
    let mut asked = 0;
    let mut refused = 0;
    for table in ou_schema_ir::pg_tables() {
        for (id, person) in [
            ("createdByUserId", "createdByUser"),
            ("lastModifiedByUserId", "lastModifiedByUser"),
        ] {
            if find_column(table, id).is_none() || find_relation(table, person).is_none() {
                continue;
            }
            for &permission in table.read_permissions() {
                let reader = user_with_perms(P1, vec![UserPermission::allow(permission)]);
                let read = |filter: Value, select: Value| {
                    let (filter, select) = (object(filter), object(select));
                    let op = DatabaseRequestType::Read;
                    rbac.check_query_permissions(
                        table,
                        &filter,
                        Some(&select),
                        None,
                        &reader,
                        op,
                        None,
                    )
                    .is_ok()
                };
                // A record read through another one takes a permission to read that one too.
                if !read(json!({}), json!({ "_id": true })) {
                    continue;
                }
                let named = json!({ "_id": true, "name": true });
                let of = format!("{} of {} for {permission}", person, table.table_name);
                let reads_id = read(json!({}), json!({ id: true }));
                assert_eq!(
                    read(json!({}), json!({ person: named.clone() })),
                    reads_id,
                    "{of}"
                );
                assert_eq!(
                    read(json!({ person: { "name": "Ada" } }), json!({ "_id": true })),
                    read(json!({ id: U1 }), json!({ "_id": true })),
                    "a filter by {of}"
                );
                let both = object(json!({ id: true, person: named }));
                let kept = rbac.without_unreadable_columns(table, &both, &reader);
                assert_eq!(
                    (kept.contains_key(id), kept.contains_key(person)),
                    (reads_id, reads_id),
                    "{of}"
                );
                asked += 1;
                refused += usize::from(!reads_id);
            }
        }
    }
    assert!(
        asked > 2_000 && refused > 50,
        "{asked} asked, {refused} refused"
    );
    Ok(())
}
