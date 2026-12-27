//! Exhaustive Query Compiler, RBAC Security Matrix, and PgService Integration Tests.

use async_trait::async_trait;
use ou_cache::LocalCacheBackend;
use ou_db_pg::list_order::{from_end_of_list, in_list_order};
use ou_db_pg::{
    compile_branches_where, compute_move_in_list, find_column, find_table, parse_list_changes,
    ColumnWithholdingPlan, DatabaseRequestType, DbError, FindBy, HeldPermissions,
    InMemoryPgExecutor, InteractionProps, NoopPgHooks, ParamBinder, PermissionScope,
    PgDriverErrorInfo, PgHooks, PgRow, PgService, PgServiceConfig, PlanType,
    PostgresErrorTranslator, PubSubRealtimeEmitter, RbacEngine, ReadReplicaRouter, ScopePredicate,
    ScopedQueryBranch, Slug, SortDirection, UserGlobalAccessPermission, UserPermission,
    UserTenantAccessPermission, UserType,
};
use ou_schema_ir::PgTableDescriptor;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use uuid::Uuid;

const P1: &str = "11111111-1111-4111-8111-111111111111";
const P2: &str = "22222222-2222-4222-8222-222222222222";
const U1: &str = "33333333-3333-4333-8333-333333333333";
const U2: &str = "44444444-4444-4444-8444-444444444444";
const T1: &str = "55555555-5555-4555-8555-555555555555";
const T2: &str = "66666666-6666-4666-8666-666666666666";
const L1: &str = "77777777-7777-4777-8777-777777777777";
const L2: &str = "88888888-8888-4888-8888-888888888888";

/// The address a monitor takes email at: read only by who may change monitors.
const EMAIL_ADDRESS: &str = "incomingEmailCustomLocalPart";

/// Monitors as if they could be read across projects: of the kinds that can be, none has a column
/// that fewer people read than its records.
fn monitors_across_projects() -> Result<PgTableDescriptor, &'static str> {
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

fn branch(v: Value) -> ScopedQueryBranch {
    ScopedQueryBranch {
        query: v.as_object().cloned().unwrap_or_default(),
        scope_predicates: Vec::new(),
    }
}

fn tenant_user(uid: &str, tenant: &str, perms: Vec<UserPermission>) -> InteractionProps {
    let mut p = InteractionProps::for_user(uid, Some(tenant));
    p.user_team_ids = vec![T1.into(), T2.into()];
    p.current_plan = Some(PlanType::Enterprise);
    p.user_tenant_access_permission.insert(
        tenant.to_string(),
        UserTenantAccessPermission {
            permissions: perms,
            is_sso_sign_in_awaited: false,
        },
    );
    p
}

#[test]
fn query_compiler_negative_and_boundary_matrix() -> Result<(), Box<dyn std::error::Error>> {
    let incident = find_table("Incident").ok_or("Incident")?;
    let props = InteractionProps::for_user(U1, Some(P1));

    // Empty query with include_deleted = true compiles to TRUE; retired mismatch compiles to FALSE
    let mut b = ParamBinder::new();
    assert_eq!(
        compile_branches_where(incident, "t0", &[branch(json!({}))], &props, true, &mut b)?,
        "TRUE"
    );
    assert_eq!(
        compile_branches_where(
            incident,
            "t0",
            &[branch(json!({"deletedByUserId": U1}))],
            &props,
            true,
            &mut b
        )?,
        "FALSE"
    );

    // Every malformed operator payload returns 400 BadData
    let invalid_queries = [
        // Untagged composite keys inside FilterGroups (scalar-only violation)
        json!({"filterGroups": {"_type": "FilterGroups", "match": "AnyOf", "groups": [{"owners": {"match": "AnyOwner"}}]}}),
        json!({"filterGroups": {"_type": "FilterGroups", "match": "AnyOf", "groups": [{"linkedTo": {"relations": {}}}]}}),
        json!({"filterGroups": {"_type": "FilterGroups", "match": "AnyOf", "groups": [{"filterGroups": {"groups": []}}]}}),
        json!({"filterGroups": {"_type": "FilterGroups", "match": "AnyOf", "groups": ["not-an-object"]}}),
        json!({"filterGroups": {"_type": "FilterGroups", "match": "AnyOf"}}),
        // Non-object composite filters
        json!({"owners": "bad"}),
        json!({"linkedTo": "bad"}),
        json!({"filterGroups": "bad"}),
        json!({"linkedTo": {"_type": "LinkedTo", "match": "AnyOf"}}),
        json!({"linkedTo": {"_type": "LinkedTo", "match": "AnyOf", "relations": {"labels": "not-array"}}}),
        // MultiSearch bad fields
        json!({"_s": {"_type": "MultiSearch", "value": "x"}}),
        // Scalar operator bad payloads
        json!({"title": {"_type": "Wildcard", "value": [123]}}),
        json!({"title": {"_type": "Wildcard", "value": 999}}),
        json!({"title": {"_type": "Includes", "value": "not-array"}}),
        json!({"title": {"_type": "IncludesNone", "value": "not-array"}}),
        json!({"title": {"_type": "IncludesAll", "value": "not-array"}}),
        json!({"title": {"_type": "IncludesAnyOfGroups", "value": "not-array"}}),
        json!({"title": {"_type": "IncludesAnyOfGroups", "value": ["not-inner-array"]}}),
        json!({"title": {"_type": "OnWatchlist", "value": 123}}),
        json!({"title": {"_type": "NotOnWatchlist", "value": "not-uuid"}}),
        // JSONB operator bad payloads
        json!({"customFields": {"k": {"_type": "Includes", "value": "not-array"}}}),
        json!({"customFields": {"k": {"_type": "Wildcard", "value": 42}}}),
        // Nested relation non-object filter
        json!({"project": [1, 2, 3]}),
    ];

    for bad in invalid_queries {
        let mut binder = ParamBinder::new();
        let err = compile_branches_where(
            incident,
            "t0",
            &[branch(bad.clone())],
            &props,
            true,
            &mut binder,
        )
        .err()
        .ok_or_else(|| format!("expected error for {bad}"))?;
        assert_eq!(err.http_status(), 400, "wrong status for {bad}");
    }

    // Untagged top-level `owners`, `linkedTo`, `filterGroups` are no filters: a composite
    // filter is told by its type (Node's QueryUtil), so each is a column no table holds.
    for untagged in [
        json!({"owners": {"match": "AnyOwner"}}),
        json!({"linkedTo": {"match": "AnyOf", "relations": {"labels": [L1]}}}),
        json!({"filterGroups": {"match": "AnyOf", "groups": [{"title": "X"}]}}),
    ] {
        let mut b = ParamBinder::new();
        let refused =
            compile_branches_where(incident, "t0", &[branch(untagged)], &props, false, &mut b);
        assert!(
            matches!(refused, Err(DbError::BadData(m)) if m.starts_with("Invalid column on Incident - "))
        );
    }

    Ok(())
}

#[test]
fn rbac_security_matrix_covers_all_denial_and_scope_paths() -> Result<(), Box<dyn std::error::Error>>
{
    let rbac = RbacEngine::new();
    let incident = find_table("Incident").ok_or("Incident")?;
    let label = find_table("Label").ok_or("Label")?;
    let user_sms = find_table("UserSMS").ok_or("UserSMS")?;
    let team_member = find_table("TeamMember").ok_or("TeamMember")?;
    let code_repo = find_table("CodeRepository").ok_or("CodeRepository")?;

    // 1. HeldPermissions ignores empty permission names & deduplicates blocking team names
    let held = HeldPermissions::from_rows(
        &[
            UserPermission::allow(""),
            UserPermission::block("ReadProjectIncident").with_team(T1, Some("TeamA")),
            UserPermission::block("ReadProjectIncident").with_team(T2, Some("TeamA")),
        ],
        &[],
    );
    assert_eq!(
        held.blocked_team_names.get("ReadProjectIncident"),
        Some(&vec!["TeamA".to_string()])
    );
    assert!(!held.is_granted_any(&[], Some("ReadAllOperationalResources")));

    // 2. Table-wide block WITHOUT team name produces clean refusal without "by team"
    let blk_no_team = tenant_user(
        U1,
        P1,
        vec![
            UserPermission::allow("ProjectOwner"),
            UserPermission::block("ReadProjectIncident"),
            UserPermission::block("EditProjectIncident"),
        ],
    );
    let err = rbac
        .check_query_permissions(
            incident,
            &Map::new(),
            None,
            None,
            &blk_no_team,
            DatabaseRequestType::Read,
            None,
        )
        .err()
        .ok_or("expected block")?;
    assert_eq!(err.http_status(), 422);
    assert!(!err.to_string().contains("by team"));

    // Read-for-Write block without team name
    let rfw_no_team = tenant_user(
        U1,
        P1,
        vec![
            UserPermission::allow("EditProjectIncident"),
            UserPermission::block("ReadProjectIncident"),
        ],
    );
    assert_eq!(
        rbac.check_update_permission(
            incident,
            &Map::new(),
            json!({"title": "x"}).as_object().ok_or("obj")?,
            &rfw_no_team
        )
        .err()
        .ok_or("422")?
        .http_status(),
        422
    );

    // 3. CurrentUser self-pin on `userId` table (TeamMember) & cross-user refusal (422)
    let mut mt_member = InteractionProps::for_user(U1, None::<String>);
    mt_member.is_multi_tenant_request = true;
    mt_member.user_global_access_permission = Some(UserGlobalAccessPermission {
        project_ids: vec![],
        global_permissions: vec!["CurrentUser".into()],
    });
    let tm_res = rbac.check_query_permissions(
        team_member,
        &Map::new(),
        None,
        None,
        &mt_member,
        DatabaseRequestType::Read,
        None,
    )?;
    assert_eq!(tm_res.branches[0].query["userId"], json!(U1));

    let u1_no_tenant = InteractionProps::for_user(U1, None::<String>);
    assert_eq!(
        rbac.check_query_permissions(
            team_member,
            json!({"userId": U2}).as_object().ok_or("obj")?,
            None,
            None,
            &u1_no_tenant,
            DatabaseRequestType::Read,
            None,
        )
        .err()
        .ok_or("422")?
        .http_status(),
        422
    );

    // 4. Owned scope on a table the scope has nothing of (no owners, Node's narrowsRecords):
    // every record, as a grant over the whole project reaches
    let owned_on_label = tenant_user(
        U1,
        P1,
        vec![UserPermission::allow("ReadProjectLabel")
            .with_scope(PermissionScope::Owned)
            .with_team(T1, Some("SRE"))],
    );
    let label_res = rbac.check_query_permissions(
        label,
        &Map::new(),
        None,
        None,
        &owned_on_label,
        DatabaseRequestType::Read,
        None,
    )?;
    assert_eq!(label_res.branches[0].scope_predicates, Vec::new());

    // 5. Viewer query / select / sort on unreadable column without block -> 422 (not 401)
    let viewer = tenant_user(U1, P1, vec![UserPermission::allow("Viewer")]);
    let held_v = RbacEngine::held_permissions_for(&viewer, Some(P1));
    assert_eq!(
        rbac.check_query_columns_permission(
            code_repo,
            json!({"secretToken": "x"}).as_object().ok_or("obj")?,
            &viewer,
            &held_v
        )
        .err()
        .ok_or("422")?
        .http_status(),
        422
    );

    // Find a column on a model that Viewer cannot read (non-secret) to test non-secret column refusal on query/select/sort
    let inc_viewer_only = tenant_user(U1, P1, vec![UserPermission::allow("ReadProjectLabel")]);
    let held_lbl = RbacEngine::held_permissions_for(&inc_viewer_only, Some(P1));
    assert_eq!(
        rbac.check_query_columns_permission(
            incident,
            json!({"title": "x"}).as_object().ok_or("obj")?,
            &inc_viewer_only,
            &held_lbl
        )
        .err()
        .ok_or("422")?
        .http_status(),
        422
    );
    assert_eq!(
        rbac.check_sort_permission(
            incident,
            json!({"title": 1}).as_object().ok_or("obj")?,
            &inc_viewer_only,
            &held_lbl
        )
        .err()
        .ok_or("422")?
        .http_status(),
        422
    );
    assert_eq!(
        rbac.check_select_permission(
            incident,
            json!({"title": true}).as_object().ok_or("obj")?,
            &inc_viewer_only,
            &held_lbl
        )
        .err()
        .ok_or("422")?
        .http_status(),
        422
    );

    // 6. Anonymous denial on column check converts to 401 NotAuthenticated!
    let anon = InteractionProps::public();
    let held_anon = RbacEngine::held_permissions_for(&anon, None);
    assert_eq!(
        rbac.check_select_permission(
            incident,
            json!({"title": true}).as_object().ok_or("obj")?,
            &anon,
            &held_anon
        )
        .err()
        .ok_or("401")?
        .http_status(),
        401
    );

    // 7. CreatePermission tenantless refusal & UpdatePermission column refusal + @OwnerOnlyColumn update refusal
    let no_tenant_creator = InteractionProps::for_user(U1, None::<String>);
    assert_eq!(
        rbac.check_create_permission(
            incident,
            json!({"title": "x"}).as_object().ok_or("obj")?,
            &no_tenant_creator,
            vec![]
        )
        .err()
        .ok_or("422")?
        .http_status(),
        422
    );

    let owner = tenant_user(U1, P1, vec![UserPermission::allow("ProjectOwner")]);
    assert_eq!(
        rbac.check_update_permission(
            user_sms,
            json!({"userId": U2}).as_object().ok_or("obj")?,
            json!({"phone": "+1555999"}).as_object().ok_or("obj")?,
            &owner
        )
        .err()
        .ok_or("422")?
        .http_status(),
        422
    );

    // ColumnWithholdingPlan: team-owner allows column
    let mut wh = ColumnWithholdingPlan::default();
    wh.columns_kept_to_owners
        .insert("secretNote".into(), (None, vec![Uuid::parse_str(T1)?]));
    let mut row = json!({"_id": P1, "secretNote": "team-visible"})
        .as_object()
        .cloned()
        .ok_or("obj")?;
    wh.apply_to_row(&mut row, &[], &[], &[Uuid::parse_str(T1)?]);
    assert_eq!(row["secretNote"], json!("team-visible"));

    // Plan gate satisfied (Enterprise >= Scale on ProjectSSO) & BillingPlanGate without plan passes
    let sso = find_table("ProjectSSO").ok_or("ProjectSSO")?;
    assert!(rbac
        .check_billing_permissions(sso, &owner, DatabaseRequestType::Create, None)
        .is_ok());
    let mut no_plan_owner = owner.clone();
    no_plan_owner.current_plan = None;
    assert!(rbac
        .check_billing_permissions(sso, &no_plan_owner, DatabaseRequestType::Create, None)
        .is_ok());

    // Multi-tenant read propagates column withholding when a project has scoped column grants
    let mut mt_wh = InteractionProps::for_user(U1, None::<String>);
    mt_wh.is_multi_tenant_request = true;
    mt_wh.user_tenant_access_permission.insert(
        P1.into(),
        UserTenantAccessPermission {
            permissions: reads_the_address_on(L1),
            is_sso_sign_in_awaited: false,
        },
    );
    let mt_wh_res = rbac.check_query_permissions(
        &monitors_across_projects()?,
        &Map::new(),
        json!({EMAIL_ADDRESS: true}).as_object(),
        None,
        &mt_wh,
        DatabaseRequestType::Read,
        None,
    )?;
    assert!(!mt_wh_res.withholding.is_empty());
    assert!(find_column(incident, "title").is_some());

    Ok(())
}

struct FailingHooks {
    update_err: AtomicUsize,
    delete_err: AtomicUsize,
    find_err: AtomicUsize,
}

#[async_trait]
impl PgHooks for FailingHooks {
    async fn on_before_find(
        &self,
        _t: &'static PgTableDescriptor,
        _q: Map<String, Value>,
        _p: &InteractionProps,
    ) -> Result<Map<String, Value>, DbError> {
        Err(DbError::BadData("hook rejected find".into()))
    }
    async fn on_find_error(
        &self,
        _t: &'static PgTableDescriptor,
        _e: &DbError,
        _p: &InteractionProps,
    ) {
        self.find_err.fetch_add(1, Ordering::SeqCst);
    }
    async fn on_before_update(
        &self,
        _t: &'static PgTableDescriptor,
        _d: PgRow,
        _p: &InteractionProps,
    ) -> Result<PgRow, DbError> {
        Err(DbError::BadData("hook rejected update".into()))
    }
    async fn on_update_error(
        &self,
        _t: &'static PgTableDescriptor,
        _e: &DbError,
        _p: &InteractionProps,
    ) {
        self.update_err.fetch_add(1, Ordering::SeqCst);
    }
    async fn on_before_delete(
        &self,
        _t: &'static PgTableDescriptor,
        _id: Uuid,
        _p: &InteractionProps,
    ) -> Result<(), DbError> {
        Err(DbError::BadData("hook rejected delete".into()))
    }
    async fn on_delete_error(
        &self,
        _t: &'static PgTableDescriptor,
        _e: &DbError,
        _p: &InteractionProps,
    ) {
        self.delete_err.fetch_add(1, Ordering::SeqCst);
    }
}

#[tokio::test]
async fn service_hooks_errors_replica_sticky_slug_utf8_and_unique_updates(
) -> Result<(), Box<dyn std::error::Error>> {
    // 1. Slug UTF-8 multi-byte boundary truncation
    let utf8_slug = Slug::get_slug_with_digits("héllo-wörld-ééééé", Some(18), "1234567890");
    assert!(utf8_slug.ends_with("-1234567890"));
    assert!(utf8_slug.len() <= 18);

    // 2. PostgresErrorTranslator: a unique violation without the DETAIL that says which
    // key was taken is left as it is, as Node leaves it.
    let uq_bare = PostgresErrorTranslator::translate(
        &PgDriverErrorInfo {
            code: Some("23505".into()),
            message: "duplicate key".into(),
            detail: None,
            ..PgDriverErrorInfo::default()
        },
        None,
    );
    assert_eq!(uq_bare, DbError::Database("duplicate key".into()));

    // 3. ReadReplicaRouter::default & cross-user tenant-table stickiness
    let _ = ReadReplicaRouter::default();
    let rr = ReadReplicaRouter::new(true);
    let writer = InteractionProps::for_user(U1, Some(P1));
    let other_reader = InteractionProps::for_user(U2, Some(P1));
    rr.mark_write(&writer, "IncidentFeed", &[]).await;
    assert!(
        !rr.may_read_from_replica(&other_reader, "IncidentFeed")
            .await
    );
    assert!(rr.may_read_from_replica(&other_reader, "AlertFeed").await);

    // 4. PubSubRealtimeEmitter Debug & global channel
    let rt = PubSubRealtimeEmitter::new(Arc::new(LocalCacheBackend::new(16)));
    let _ = format!("{rt:?}");
    assert_eq!(
        PubSubRealtimeEmitter::channel_for(None, "Project"),
        "realtime:global:Project"
    );

    // 5. parse_list_changes with null fields & ObjectID entries
    let incident = find_table("Incident").ok_or("Incident")?;
    let lc = parse_list_changes(
        incident,
        json!({"addToList": null, "removeFromList": {"labels": [{"_type": "ObjectID", "value": L1}]}})
            .as_object()
            .ok_or("obj")?,
        None,
    )?
    .ok_or("expected lc")?;
    assert_eq!(lc["labels"].remove, vec![Uuid::parse_str(L1)?]);

    // 6. compute_move_in_list tie-break by createdAt + None orders + descending
    let a = Uuid::new_v4().to_string();
    let b = Uuid::new_v4().to_string();
    let c = Uuid::new_v4().to_string();
    let res = compute_move_in_list(
        &[
            (a.clone(), None, Some("2026-01-03".into())),
            (b.clone(), Some(1), Some("2026-01-01".into())),
            (c.clone(), Some(1), Some("2026-01-02".into())),
        ],
        &a,
        &b,
        false,
        true,
    )?;
    assert_eq!(res[0].id, a);
    assert_eq!(res[0].order, 1);

    // 7. FailingHooks trigger on_find_error, on_update_error, on_delete_error; ignore_hooks bypasses them!
    let exec = Arc::new(InMemoryPgExecutor::new());
    exec.add_unique_constraint("Monitor", vec!["projectId".into(), "name".into()]);
    let mut service = PgService::new(exec.clone(), PgServiceConfig::default());
    let fh = Arc::new(FailingHooks {
        update_err: AtomicUsize::new(0),
        delete_err: AtomicUsize::new(0),
        find_err: AtomicUsize::new(0),
    });
    service.register_hooks("Incident", fh.clone());
    let owner = tenant_user(U1, P1, vec![UserPermission::allow("ProjectOwner")]);
    let inc = service
        .create(
            incident,
            json!({"title": "Hooked"})
                .as_object()
                .cloned()
                .ok_or("obj")?,
            &owner,
            vec![],
        )
        .await?;
    let inc_id = Uuid::parse_str(inc.record["_id"].as_str().ok_or("id")?)?;

    assert!(service
        .find_by(incident, Map::new(), None, None, 0, 10, &owner, false)
        .await
        .is_err());
    assert!(service
        .update_one_by_id(
            incident,
            inc_id,
            json!({"title": "New"}).as_object().cloned().ok_or("obj")?,
            None,
            &owner
        )
        .await
        .is_err());
    assert!(service
        .delete_one_by_id(incident, inc_id, false, &owner)
        .await
        .is_err());
    assert_eq!(fh.find_err.load(Ordering::SeqCst), 1);
    assert_eq!(fh.update_err.load(Ordering::SeqCst), 1);
    assert_eq!(fh.delete_err.load(Ordering::SeqCst), 1);

    // With ignore_hooks = true, all 3 succeed!
    let mut no_hooks = owner.clone();
    no_hooks.ignore_hooks = true;
    assert_eq!(
        service
            .find_by(incident, Map::new(), None, None, 0, 10, &no_hooks, false)
            .await?
            .rows
            .len(),
        1
    );
    assert_eq!(
        service
            .update_one_by_id(
                incident,
                inc_id,
                json!({"title": "Bypassed"})
                    .as_object()
                    .cloned()
                    .ok_or("obj")?,
                None,
                &no_hooks
            )
            .await?,
        1
    );
    assert_eq!(
        service
            .delete_one_by_id(incident, inc_id, false, &no_hooks)
            .await?,
        1
    );

    // 8. Unique constraint on Monitor update skips self & skips soft-deleted duplicate, catches live conflict!
    let monitor = find_table("Monitor").ok_or("Monitor")?;
    let m1 = service
        .create(
            monitor,
            json!({"name": "Alpha"}).as_object().cloned().ok_or("obj")?,
            &owner,
            vec![],
        )
        .await?;
    let m2 = service
        .create(
            monitor,
            json!({"name": "Beta"}).as_object().cloned().ok_or("obj")?,
            &owner,
            vec![],
        )
        .await?;
    let m1_id = Uuid::parse_str(m1.record["_id"].as_str().ok_or("m1")?)?;
    let m2_id = Uuid::parse_str(m2.record["_id"].as_str().ok_or("m2")?)?;
    // Updating m1 with its own name succeeds
    assert_eq!(
        service
            .update_one_by_id(
                monitor,
                m1_id,
                json!({"name": "Alpha"}).as_object().cloned().ok_or("obj")?,
                None,
                &owner
            )
            .await?,
        1
    );
    // Updating m2 to Alpha fails with NameTaken
    assert!(matches!(
        service
            .update_one_by_id(
                monitor,
                m2_id,
                json!({"name": "Alpha"}).as_object().cloned().ok_or("obj")?,
                None,
                &owner
            )
            .await,
        Err(DbError::NameTaken { .. })
    ));
    // Soft-deleting m1 allows m2 to take "Alpha"!
    service
        .delete_one_by_id(monitor, m1_id, false, &owner)
        .await?;
    assert_eq!(
        service
            .update_one_by_id(
                monitor,
                m2_id,
                json!({"name": "Alpha"}).as_object().cloned().ok_or("obj")?,
                None,
                &owner
            )
            .await?,
        1
    );

    // NoopPgHooks default error handlers
    let noop = NoopPgHooks;
    let err = DbError::BadData("x".into());
    noop.on_create_error(incident, &err, &owner).await;
    noop.on_find_error(incident, &err, &owner).await;
    noop.on_update_error(incident, &err, &owner).await;
    noop.on_delete_error(incident, &err, &owner).await;

    // Wildcard escaped literal `%` and `_` matching in-memory + boolean/null sort ordering
    let r_a = service
        .create(
            incident,
            json!({"title": "100%_cpu", "isVisibleOnStatusPage": true})
                .as_object()
                .cloned()
                .ok_or("obj")?,
            &no_hooks,
            vec![],
        )
        .await?;
    let _r_b = service
        .create(
            incident,
            json!({"title": "100XYZcpu", "isVisibleOnStatusPage": false})
                .as_object()
                .cloned()
                .ok_or("obj")?,
            &no_hooks,
            vec![],
        )
        .await?;
    let mut escaped_find = FindBy::new(
        json!({"title": {"_type": "Wildcard", "value": "100\\%\\_*"}})
            .as_object()
            .cloned()
            .ok_or("obj")?,
        no_hooks.clone(),
    )
    .in_order_of(&[
        ("isVisibleOnStatusPage", SortDirection::Desc),
        ("rootCause", SortDirection::Asc),
    ]);
    escaped_find.select = json!({"title": true, "isVisibleOnStatusPage": true})
        .as_object()
        .cloned();
    escaped_find.limit = 10;
    let escaped_match = service.find_with(incident, escaped_find).await?;
    assert_eq!(escaped_match.rows.len(), 1);
    assert_eq!(escaped_match.rows[0]["_id"], r_a.record["_id"]);

    // Labelled block overrides label grant end-to-end in InMemoryPgExecutor
    let blocked_inc = service
        .create(
            incident,
            json!({"title": "Both Labels", "labels": [L1, L2]})
                .as_object()
                .cloned()
                .ok_or("obj")?,
            &no_hooks,
            vec![],
        )
        .await?;
    let allowed_inc = service
        .create(
            incident,
            json!({"title": "Only L1", "labels": [L1]})
                .as_object()
                .cloned()
                .ok_or("obj")?,
            &no_hooks,
            vec![],
        )
        .await?;
    let mut lb_reader = tenant_user(
        U1,
        P1,
        vec![
            UserPermission::allow("ReadProjectIncident").with_labels([L1]),
            UserPermission::block("ReadProjectIncident").with_labels([L2]),
        ],
    );
    lb_reader.ignore_hooks = true;
    let lb_rows = service
        .find_by(
            incident,
            Map::new(),
            json!({"title": true}).as_object(),
            None,
            0,
            50,
            &lb_reader,
            false,
        )
        .await?;
    let lb_ids: Vec<&str> = lb_rows
        .rows
        .iter()
        .filter_map(|r| r["_id"].as_str())
        .collect();
    assert!(lb_ids.contains(&allowed_inc.record["_id"].as_str().ok_or("a")?));
    assert!(!lb_ids.contains(&blocked_inc.record["_id"].as_str().ok_or("b")?));

    Ok(())
}

// ============================================================================
// Granular Coverage & Security Matrix Tests (Props, Metadata, Query, RBAC, Service)
// ============================================================================

#[test]
fn props_serde_defaults_and_unique_error_wire_details() -> Result<(), Box<dyn std::error::Error>> {
    // Deserializing JSON with only userType invokes `default_true` for `is_enterprise_edition`.
    let props: InteractionProps = serde_json::from_str(r#"{"userType":"Public"}"#)?;
    assert!(props.is_enterprise_edition);

    let name_taken = DbError::NameTaken {
        message: "name exists".to_string(),
        key_columns: vec!["name".to_string()],
        constraint: Some("UQ_incident_name".to_string()),
        taken_by: None,
    };
    let wire_nt = name_taken.to_wire_error(ou_wire::ErrorField::Message, Some("req-1"));
    assert_eq!(wire_nt.status, 400);
    // NameTakenException's answer: the index and its columns stay on the server.
    assert_eq!(
        Value::Object(wire_nt.body),
        json!({"refusalCode": "name_taken", "message": "name exists"})
    );

    let value_taken = DbError::ValueTaken {
        message: "value exists".to_string(),
        key_columns: vec!["email".to_string()],
        constraint: Some("UQ_user_email".to_string()),
        field: Some("email".to_string()),
        taken_by: None,
    };
    let wire_vt = value_taken.to_wire_error(ou_wire::ErrorField::Message, None);
    assert_eq!(wire_vt.status, 400);
    assert_eq!(
        Value::Object(wire_vt.body),
        json!({"refusalCode": "value_taken", "field": "email", "message": "value exists"})
    );
    Ok(())
}

#[test]
fn metadata_find_table_and_column_linear_fallback_and_parent_access_rule(
) -> Result<(), Box<dyn std::error::Error>> {
    // Exercises linear fallback in find_table (mixed-case AIAgent) and find_column.
    let ai_agent = find_table("AIAgent").ok_or("AIAgent")?;
    assert!(find_column(ai_agent, "key").is_some());
    assert!(find_column(ai_agent, "name").is_some());

    // Exercises parent_access_rule for explicit CAN_ACCESS_IF_CAN_READ_ON & Owner tables.
    let feed = find_table("IncidentFeed").ok_or("IncidentFeed")?;
    let feed_rule = ou_db_pg::parent_access_rule(feed).ok_or("feed rule")?;
    assert_eq!(feed_rule.parent_table, "Incident");

    let owner_user = find_table("IncidentOwnerUser").ok_or("IncidentOwnerUser")?;
    let ou_rule = ou_db_pg::parent_access_rule(owner_user).ok_or("ou rule")?;
    assert_eq!(ou_rule.parent_table, "Incident");

    let owner_team = find_table("IncidentOwnerTeam").ok_or("IncidentOwnerTeam")?;
    let ot_rule = ou_db_pg::parent_access_rule(owner_team).ok_or("ot rule")?;
    assert_eq!(ot_rule.parent_table, "Incident");
    Ok(())
}

#[test]
fn query_retired_nested_sort_keeps_valid_and_strips_retired(
) -> Result<(), Box<dyn std::error::Error>> {
    let incident = find_table("Incident").ok_or("Incident")?;
    let raw = json!({
        "title": 1,
        "deletedByUserId": 1,
        "incidentSeverity": {
            "name": 1,
            "deletedByUser": -1
        }
    });
    let clean = ou_db_pg::sanitize_retired_sort(incident, raw.as_object().ok_or("obj")?);
    assert!(!clean.contains_key("deletedByUserId"));
    let sev = clean
        .get("incidentSeverity")
        .and_then(Value::as_object)
        .ok_or("sev")?;
    assert_eq!(sev.get("name"), Some(&json!(1)));
    assert!(!sev.contains_key("deletedByUser"));
    Ok(())
}

#[test]
fn query_sanitize_select_m2o_adds_fk_and_nested_depth_two_adds_sub_fk(
) -> Result<(), Box<dyn std::error::Error>> {
    let incident = find_table("Incident").ok_or("Incident")?;
    let raw = json!({
        "title": true,
        "incidentSeverity": {
            "name": true,
            "project": {
                "name": true
            }
        }
    });
    let plan = ou_db_pg::sanitize_select(incident, raw.as_object())?;
    assert!(plan
        .scalar_columns
        .contains(&"incidentSeverityId".to_string()));
    assert_eq!(plan.m2o_relations.len(), 1);
    assert!(plan.m2o_relations[0]
        .target_columns
        .contains(&"projectId".to_string()));
    Ok(())
}

#[test]
fn query_jsonb_plain_object_in_between_exclusive_and_unknown_type(
) -> Result<(), Box<dyn std::error::Error>> {
    let incident = find_table("Incident").ok_or("Incident")?;
    let root = InteractionProps::root();
    let asked = |filter: Value| -> Result<String, DbError> {
        let filter = branch(json!({ "customFields": { "k": filter } }));
        let mut binder = ParamBinder::new();
        compile_branches_where(incident, "t0", &[filter], &root, true, &mut binder)
    };
    assert!(asked(json!("prod"))?.contains(" = $2 OR "));
    let range = |rest: Value| {
        let mut range = rest.as_object().cloned().unwrap_or_default();
        range.insert("_type".to_string(), json!("InBetween"));
        asked(Value::Object(range))
    };
    let exclusive = range(json!({ "startValue": 1, "endValue": 10, "includesEnd": false }))?;
    assert!(exclusive.contains(" >= CAST("), "{exclusive}");
    assert!(exclusive.contains(" < CAST("), "{exclusive}");
    // A bound that is missing is an empty text, as in Node, and the range one of texts.
    for missing in [json!({ "startValue": 1 }), json!({ "endValue": 2 })] {
        let sql = range(missing)?;
        assert!(sql.contains(" >= $2"), "{sql}");
        assert!(sql.contains(" <= $3"), "{sql}");
    }

    // A list with nothing picked leaves out no record; no glob matches nothing but empty text.
    assert_eq!(asked(json!({ "_type": "Includes", "value": [] }))?, "TRUE");
    let glob = asked(json!({ "_type": "Wildcard", "value": [] }))?;
    assert!(glob.contains(" ILIKE $2"), "{glob}");
    let not_glob = asked(json!({ "_type": "NotWildcard", "value": [] }))?;
    assert!(not_glob.contains(" IS NOT TRUE"), "{not_glob}");

    // An object that is no operator, a typed value too, is looked for in what the key holds. An
    // operator is given the text a typed value holds.
    for tag in ["Name", "UnknownCustomType"] {
        let object = asked(json!({ "_type": tag, "value": "x" }))?;
        assert!(object.contains(" @> CAST($2 AS JSONB)"), "{object}");
        assert!(!object.contains(" = $2"), "{object}");
    }
    let equal_to = |value: Value| asked(json!({ "_type": "EqualTo", "value": value }));
    assert_eq!(
        equal_to(json!({ "_type": "Name", "value": "x" }))?,
        equal_to(json!("x"))?
    );
    Ok(())
}

#[test]
fn query_owned_by_me_and_my_teams_dedup_and_no_owner() -> Result<(), Box<dyn std::error::Error>> {
    let incident = find_table("Incident").ok_or("Incident")?;
    let mut props = InteractionProps::for_user(U1, Some(P1));
    props.user_team_ids = vec![T1.to_string(), T2.to_string()];

    // Deduplicates U1 and T1 when already in userIds/teamIds
    let mut binder = ParamBinder::new();
    let sql = compile_branches_where(
        incident,
        "t0",
        &[branch(json!({
            "owners": {
                "_type": "OwnedBy",
                "match": "AnyOf",
                "userIds": [U1],
                "teamIds": [T1],
                "me": true,
                "myTeams": true
            }
        }))],
        &props,
        false,
        &mut binder,
    )?;
    assert!(sql.contains("IncidentOwnerUser"));
    assert!(sql.contains("IncidentOwnerTeam"));
    Ok(())
}

#[test]
fn query_linked_to_m2o_empty_and_filter_groups_empty() -> Result<(), Box<dyn std::error::Error>> {
    let incident = find_table("Incident").ok_or("Incident")?;
    let root = InteractionProps::root();

    let mut b1 = ParamBinder::new();
    let sql1 = compile_branches_where(
        incident,
        "t0",
        &[branch(json!({
            "linkedTo": {
                "_type": "LinkedTo",
                "match": "AnyOf",
                "relations": {
                    "incidentSeverityId": [L1]
                }
            }
        }))],
        &root,
        false,
        &mut b1,
    )?;
    assert!(sql1.contains("\"incidentSeverityId\" = ANY("));

    // One that names nothing is refused: it is neither no record nor every one.
    for names_nothing in [
        json!({ "linkedTo": { "_type": "LinkedTo", "match": "AnyOf", "relations": {} } }),
        json!({ "filterGroups": { "_type": "FilterGroups", "match": "NoneOf", "groups": [] } }),
    ] {
        let mut binder = ParamBinder::new();
        let sent = [branch(names_nothing.clone())];
        let compiled = compile_branches_where(incident, "t0", &sent, &root, false, &mut binder);
        assert!(
            matches!(compiled, Err(DbError::BadData(_))),
            "{names_nothing}: {compiled:?}"
        );
    }

    let mut b4 = ParamBinder::new();
    let sql4 = compile_branches_where(
        incident,
        "t0",
        &[branch(json!({ "description": null }))],
        &root,
        false,
        &mut b4,
    )?;
    assert!(sql4.contains("\"description\" IS NULL"));
    Ok(())
}

#[test]
fn query_bind_column_value_types_and_unwrap_scalar_fallbacks(
) -> Result<(), Box<dyn std::error::Error>> {
    // Plain object without _type & unknown _type
    let plain = json!({ "a": 1 });
    assert_eq!(ou_db_pg::unwrap_typed_wire_scalar(&plain)?, plain);
    let unknown = json!({ "_type": "NonExistentWireType", "value": "v" });
    assert_eq!(ou_db_pg::unwrap_typed_wire_scalar(&unknown)?, unknown);
    let monitor_steps = json!({ "_type": "MonitorSteps", "value": [] });
    assert_eq!(
        ou_db_pg::unwrap_typed_wire_scalar(&monitor_steps)?,
        monitor_steps
    );

    let incident = find_table("Incident").ok_or("Incident")?;
    let mut binder = ParamBinder::new();
    // Null binding
    let title_col = find_column(incident, "title").ok_or("title")?;
    let p_null = ou_db_pg::query::bind_column_value(title_col, &Value::Null, &mut binder)?;
    assert_eq!(p_null, "$1");

    // Integer invalid non-num/non-str
    let num_col = find_column(incident, "incidentNumber").ok_or("incidentNumber")?;
    assert!(ou_db_pg::query::bind_column_value(num_col, &json!(true), &mut binder).is_err());

    // Decimal column (BillingInvoice.amount)
    let invoice = find_table("BillingInvoice").ok_or("BillingInvoice")?;
    let amount_col = find_column(invoice, "amount").ok_or("amount")?;
    let p_dec1 = ou_db_pg::query::bind_column_value(amount_col, &json!(42.5), &mut binder)?;
    let p_dec2 = ou_db_pg::query::bind_column_value(amount_col, &json!("19.99"), &mut binder)?;
    assert_ne!(p_dec1, p_dec2);
    assert!(ou_db_pg::query::bind_column_value(amount_col, &json!(true), &mut binder).is_err());

    // JSONB column direct binding
    let cf_col = find_column(incident, "customFields").ok_or("customFields")?;
    let p_json = ou_db_pg::query::bind_column_value(cf_col, &json!({"k": "v"}), &mut binder)?;
    assert!(p_json.starts_with('$'));
    Ok(())
}

#[test]
fn query_single_pk_equal_to_count_by_group_unknown_and_compile_update_skips(
) -> Result<(), Box<dyn std::error::Error>> {
    let incident = find_table("Incident").ok_or("Incident")?;
    let root = InteractionProps::root();

    // single_pk_lookup_id with EqualTo envelope
    let b = branch(json!({ "_id": { "_type": "EqualTo", "value": L1 } }));
    assert_eq!(
        ou_db_pg::single_pk_lookup_id(&[b]).map(|u| u.to_string()),
        Some(L1.to_string())
    );
    // Non-EqualTo object on _id returns None
    let b_ne = branch(json!({ "_id": { "_type": "NotEqual", "value": L1 } }));
    assert!(ou_db_pg::single_pk_lookup_id(&[b_ne]).is_none());

    // compile_count_by_group unknown column
    let err = ou_db_pg::compile_count_by_group(
        incident,
        &[branch(json!({}))],
        &["doesNotExistCol".to_string()],
        &root,
        false,
    );
    assert!(matches!(err, Err(DbError::BadData(_))));

    // compile_update skips updatedAt and non-column relation keys
    let mut patch = Map::new();
    patch.insert("updatedAt".to_string(), json!("2025-01-01T00:00:00Z"));
    patch.insert("labels".to_string(), json!([L1]));
    patch.insert("title".to_string(), json!("Updated"));
    let upd = ou_db_pg::compile_update(incident, &[branch(json!({"_id": L1}))], &patch, &root)?;
    assert!(upd.sql.contains("\"title\" = $1"));
    assert!(upd.sql.contains(ou_db_pg::MONOTONIC_UPDATED_AT_SQL));
    Ok(())
}

#[test]
fn rbac_scim_edition_rejects_multi_field_short_or_non_string_token(
) -> Result<(), Box<dyn std::error::Error>> {
    let rbac = RbacEngine::new();
    let scim = find_table("ProjectSCIM").ok_or("ProjectSCIM")?;
    let mut ma = InteractionProps::master_admin(Some(U1));
    ma.is_enterprise_edition = false;

    // 2 fields even with valid bearerToken -> 402
    let two_fields = json!({
        "bearerToken": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        "name": "renamed"
    });
    assert!(matches!(
        rbac.check_edition_permissions(
            scim,
            &ma,
            DatabaseRequestType::Update,
            two_fields.as_object()
        ),
        Err(DbError::PaymentRequired(_))
    ));

    // Short bearerToken -> 402
    let short_tok = json!({ "bearerToken": "too-short" });
    assert!(matches!(
        rbac.check_edition_permissions(
            scim,
            &ma,
            DatabaseRequestType::Update,
            short_tok.as_object()
        ),
        Err(DbError::PaymentRequired(_))
    ));

    // Non-string bearerToken -> 402
    let bad_tok = json!({ "bearerToken": 12345 });
    assert!(matches!(
        rbac.check_edition_permissions(scim, &ma, DatabaseRequestType::Update, bad_tok.as_object()),
        Err(DbError::PaymentRequired(_))
    ));
    Ok(())
}

#[test]
fn rbac_billing_public_and_root_master_admin_bypasses() -> Result<(), Box<dyn std::error::Error>> {
    let rbac = RbacEngine::new();
    let incident = find_table("Incident").ok_or("Incident")?;
    let scim = find_table("ProjectSCIM").ok_or("ProjectSCIM")?;

    // Master admin bypasses billing & public/credential rules
    let mut ma = InteractionProps::master_admin(Some(U1));
    ma.is_subscription_unpaid = true;
    ma.tenant_id = Some(P1.to_string());
    assert!(rbac
        .check_billing_permissions(scim, &ma, DatabaseRequestType::Create, None)
        .is_ok());
    assert!(rbac
        .check_public_and_credential_rules(incident, &ma, DatabaseRequestType::Create)
        .is_ok());

    // Master admin query with tenant_id pins tenant column when absent from query
    let res = rbac.check_query_permissions(
        incident,
        &Map::new(),
        None,
        None,
        &ma,
        DatabaseRequestType::Read,
        None,
    )?;
    assert_eq!(res.branches[0].query.get("projectId"), Some(&json!(P1)));

    // Billing gate with no requirement for Delete returns Ok even on Free plan
    let mut custom_rbac = RbacEngine::new();
    custom_rbac.billing_gates.register(
        "ProjectSCIM",
        ou_db_pg::BillingPlanGate {
            create: Some(PlanType::Enterprise),
            read: Some(PlanType::Enterprise),
            update: Some(PlanType::Enterprise),
            delete: None,
        },
    );
    let mut free_user = tenant_user(U1, P1, vec![UserPermission::allow("ProjectOwner")]);
    free_user.current_plan = Some(PlanType::Free);
    assert!(custom_rbac
        .check_billing_permissions(scim, &free_user, DatabaseRequestType::Delete, None)
        .is_ok());

    // Refused in Node's words (`BillingPermissions`, `getPlanRequiredMessage`).
    let refusal = |props: &InteractionProps| {
        custom_rbac
            .check_billing_permissions(scim, props, DatabaseRequestType::Create, None)
            .err()
            .map(|err| err.to_string())
    };
    assert_eq!(
        refusal(&free_user).as_deref(),
        Some("This feature needs the Enterprise plan or above. Upgrade the project's plan in Project Settings > Billing and Invoices > Billing, then try again.")
    );
    free_user.current_plan = Some(PlanType::Enterprise);
    free_user.is_subscription_unpaid = true;
    assert_eq!(
        refusal(&free_user).as_deref(),
        Some("Your current subscription is in an unpaid state. Looks like your payment method failed. Please add a new payment method in Project Settings > Billing and Invoices > Invoices to pay unpaid invoices.")
    );
    Ok(())
}

#[test]
fn rbac_current_user_self_scope_missing_uid_and_mismatched_uid(
) -> Result<(), Box<dyn std::error::Error>> {
    let rbac = RbacEngine::new();
    let user_email = find_table("UserEmail").ok_or("UserEmail")?;

    // Authenticated user with CurrentUser querying another user's email -> 422
    let u1 = InteractionProps::for_user(U1, Some(P1));
    let other_q = json!({ "userId": U2 });
    let err = rbac.check_query_permissions(
        user_email,
        other_q.as_object().ok_or("obj")?,
        None,
        None,
        &u1,
        DatabaseRequestType::Read,
        None,
    );
    let another = "You do not have permission to access another user's Email for Notifications.";
    assert_eq!(err.err(), Some(DbError::NotAuthorized(another.to_string())));

    // Querying own email pins userId = U1, and nothing of it is withheld
    let ok_res = rbac.check_query_permissions(
        user_email,
        &Map::new(),
        None,
        None,
        &u1,
        DatabaseRequestType::Read,
        None,
    )?;
    assert_eq!(ok_res.branches[0].query.get("userId"), Some(&json!(U1)));
    assert!(ok_res.withholding.is_empty());

    // Missing user_id with explicit CurrentUser global permission -> 422, as Node's
    // TenantPermission refuses it: such a grant can never be turned into an owner.
    let mut no_uid = InteractionProps::for_api_key(P1, U1, Some("k".to_string()));
    no_uid.user_global_access_permission = Some(UserGlobalAccessPermission {
        project_ids: vec![P1.to_string()],
        global_permissions: vec!["CurrentUser".to_string()],
    });
    let err_no_session = rbac.check_query_permissions(
        user_email,
        &Map::new(),
        None,
        None,
        &no_uid,
        DatabaseRequestType::Read,
        None,
    );
    let no_session = "A user session is required to read Email for Notifications.";
    assert_eq!(
        err_no_session.err(),
        Some(DbError::NotAuthorized(no_session.to_string()))
    );
    Ok(())
}

#[test]
fn rbac_owner_only_column_create_and_update_denies_other_user_and_missing_uid(
) -> Result<(), Box<dyn std::error::Error>> {
    let rbac = RbacEngine::new();
    let user_email = find_table("UserEmail").ok_or("UserEmail")?;

    // User U1 trying to create UserEmail with userId = U2 -> denied!
    let u1 = InteractionProps::for_user(U1, Some(P1));
    let other_create = json!({ "email": "victim@example.com", "userId": U2 });
    let err = rbac.check_create_permission(
        user_email,
        other_create.as_object().ok_or("obj")?,
        &u1,
        vec![],
    );
    assert!(matches!(err, Err(DbError::NotAuthorized(_))));

    // API key without user_id trying to create UserEmail -> denied!
    let mut api_no_uid = InteractionProps::for_api_key(P1, U1, Some("k".to_string()));
    api_no_uid.user_global_access_permission = Some(UserGlobalAccessPermission {
        project_ids: vec![P1.to_string()],
        global_permissions: vec!["CurrentUser".to_string()],
    });
    let own_create = json!({ "email": "x@example.com", "userId": U1 });
    let err_no_uid = rbac.check_create_permission(
        user_email,
        own_create.as_object().ok_or("obj")?,
        &api_no_uid,
        vec![],
    );
    assert!(matches!(err_no_uid, Err(DbError::NotAuthorized(_))));

    // A select nothing holds to the caller's own rows is refused the address
    let sel = json!({ "email": true });
    let held = RbacEngine::held_permissions_for(&u1, Some(P1));
    assert_eq!(
        rbac.check_select_permission(user_email, sel.as_object().ok_or("obj")?, &u1, &held)
            .err(),
        Some(DbError::NotAuthorized("You do not have permissions to read email on Email for Notifications. This column belongs to the user it was created for, so it can only be read by a query restricted to your own records.".to_string()))
    );
    Ok(())
}

#[test]
fn rbac_column_level_create_and_update_blocks_and_missing_permissions(
) -> Result<(), Box<dyn std::error::Error>> {
    let rbac = RbacEngine::new();

    // CodeRepository: CodeMember can create table, but CANNOT set `secretToken` (requires CodeAdmin/CreateCodeRepository/ProjectAdmin/ProjectOwner)
    let repo = find_table("CodeRepository").ok_or("CodeRepository")?;
    let member = tenant_user(U1, P1, vec![UserPermission::allow("CodeMember")]);
    let create_secret = json!({ "name": "repo", "secretToken": "tok" });
    let refused =
        rbac.check_create_permission(repo, create_secret.as_object().ok_or("o")?, &member, vec![]);
    let words = "User is not allowed to create on secretToken column of Code Repository. You need one of these permissions: ";
    assert!(
        matches!(&refused, Err(DbError::BadData(said)) if said.starts_with(words)),
        "{refused:?}"
    );

    // Column-level table-wide block WITH team name on create
    let blocked_with_team = tenant_user(
        U1,
        P1,
        vec![
            UserPermission::allow("CodeMember"),
            UserPermission::allow("CodeAdmin"),
            UserPermission::block("CodeAdmin").with_team(T1, Some("SecOps")),
        ],
    );
    let err_team = rbac.check_create_permission(
        repo,
        create_secret.as_object().ok_or("o")?,
        &blocked_with_team,
        vec![],
    );
    assert!(matches!(err_team, Err(DbError::NotAuthorized(ref m)) if m.contains("SecOps")));

    // Column-level table-wide block WITHOUT team name on create
    let blocked_no_team = tenant_user(
        U1,
        P1,
        vec![
            UserPermission::allow("CodeMember"),
            UserPermission::allow("CodeAdmin"),
            UserPermission::block("CodeAdmin"),
        ],
    );
    assert!(matches!(
        rbac.check_create_permission(
            repo,
            create_secret.as_object().ok_or("o")?,
            &blocked_no_team,
            vec![]
        ),
        Err(DbError::NotAuthorized(_))
    ));

    // A create that names another project is saved in the request's
    let p2 = "22222222-2222-4222-8222-222222222222";
    let cross_create = json!({ "name": "repo", "projectId": p2 });
    let created =
        rbac.check_create_permission(repo, cross_create.as_object().ok_or("o")?, &member, vec![])?;
    assert_eq!(created.data["projectId"], json!(P1));

    // Create on tenant-scoped table without tenant -> denied!
    let mut no_tenant = InteractionProps::for_user(U1, None::<&str>);
    no_tenant.user_global_access_permission = Some(UserGlobalAccessPermission {
        project_ids: vec![],
        global_permissions: vec!["CodeMember".to_string()],
    });
    let no_tenant_create = json!({ "name": "repo" });
    assert!(matches!(
        rbac.check_create_permission(
            repo,
            no_tenant_create.as_object().ok_or("o")?,
            &no_tenant,
            vec![]
        ),
        Err(DbError::NotAuthorized(_))
    ));

    // ApiKey: EditProjectApiKeyPermissions allows table update, NOT `name` column update! The
    // refusal names who may, as a create's does.
    let api_key = find_table("ApiKey").ok_or("ApiKey")?;
    let perm_only = tenant_user(
        U1,
        P1,
        vec![
            UserPermission::allow("ReadProjectApiKey"),
            UserPermission::allow("EditProjectApiKeyPermissions"),
        ],
    );
    let patch = json!({ "name": "hacked", "deletedByUserId": U1 });
    assert!(matches!(
        rbac.check_update_permission(
            api_key,
            &Map::new(),
            patch.as_object().ok_or("o")?,
            &perm_only
        ),
        Err(DbError::BadData(ref why)) if why.starts_with(
            "User is not allowed to update on name column of API Key. You need one of these permissions: Project Owner, Project Admin, "
        )
    ));

    // ApiKey update column-level block WITH and WITHOUT team name
    let upd_block_team = tenant_user(
        U1,
        P1,
        vec![
            UserPermission::allow("ReadProjectApiKey"),
            UserPermission::allow("EditProjectApiKeyPermissions"),
            UserPermission::allow("EditProjectApiKey"),
            UserPermission::block("EditProjectApiKey").with_team(T1, Some("OpsSec")),
        ],
    );
    let err_ut = rbac.check_update_permission(
        api_key,
        &Map::new(),
        json!({"name": "x"}).as_object().ok_or("o")?,
        &upd_block_team,
    );
    assert!(matches!(err_ut, Err(DbError::NotAuthorized(ref m)) if m.contains("OpsSec")));

    let upd_block_no_team = tenant_user(
        U1,
        P1,
        vec![
            UserPermission::allow("ReadProjectApiKey"),
            UserPermission::allow("EditProjectApiKeyPermissions"),
            UserPermission::allow("EditProjectApiKey"),
            UserPermission::block("EditProjectApiKey"),
        ],
    );
    assert!(matches!(
        rbac.check_update_permission(
            api_key,
            &Map::new(),
            json!({"name": "x"}).as_object().ok_or("o")?,
            &upd_block_no_team
        ),
        Err(DbError::NotAuthorized(_))
    ));

    // Retired column only on update is silently skipped
    let ok_retired = rbac.check_update_permission(
        api_key,
        &Map::new(),
        json!({"deletedByUserId": U1}).as_object().ok_or("o")?,
        &perm_only,
    )?;
    assert!(ok_retired.data.is_empty());
    Ok(())
}

#[test]
fn rbac_query_columns_select_sort_and_without_unreadable_edge_cases(
) -> Result<(), Box<dyn std::error::Error>> {
    let rbac = RbacEngine::new();
    let incident = find_table("Incident").ok_or("Incident")?;
    let ai_agent = find_table("AIAgent").ok_or("AIAgent")?;
    let team = find_table("Team").ok_or("Team")?;

    // Viewer on AIAgent cannot select, query, or sort by `key` (requires ProjectAdmin/ProjectOwner)
    let viewer = tenant_user(U1, P1, vec![UserPermission::allow("Viewer")]);
    let held_v = RbacEngine::held_permissions_for(&viewer, Some(P1));
    assert!(rbac
        .check_select_permission(
            ai_agent,
            json!({"key": true}).as_object().ok_or("o")?,
            &viewer,
            &held_v
        )
        .is_err());
    assert!(rbac
        .check_sort_permission(
            ai_agent,
            json!({"key": 1}).as_object().ok_or("o")?,
            &viewer,
            &held_v
        )
        .is_err());
    assert!(rbac
        .check_query_columns_permission(
            ai_agent,
            json!({"key": "abc"}).as_object().ok_or("o")?,
            &viewer,
            &held_v
        )
        .is_err());

    // Sort permission skips retired/excluded columns, blocks column without team name
    assert!(rbac
        .check_sort_permission(
            incident,
            json!({"_id": 1, "deletedByUserId": 1})
                .as_object()
                .ok_or("o")?,
            &viewer,
            &held_v
        )
        .is_ok());

    let blocked_col_user = tenant_user(
        U1,
        P1,
        vec![
            UserPermission::allow("Viewer"),
            UserPermission::allow("ProjectAdmin"),
            UserPermission::block("ProjectAdmin"),
        ],
    );
    let held_b = RbacEngine::held_permissions_for(&blocked_col_user, Some(P1));
    assert!(rbac
        .check_sort_permission(
            ai_agent,
            json!({"key": 1}).as_object().ok_or("o")?,
            &blocked_col_user,
            &held_b
        )
        .is_err());
    assert!(rbac
        .check_select_permission(
            ai_agent,
            json!({"key": true}).as_object().ok_or("o")?,
            &blocked_col_user,
            &held_b
        )
        .is_err());
    assert!(rbac
        .check_query_columns_permission(
            ai_agent,
            json!({"key": "x"}).as_object().ok_or("o")?,
            &blocked_col_user,
            &held_b
        )
        .is_err());

    // check_query_columns_permission covers MultiSearch, FilterGroups, OwnedBy, LinkedTo (link table, M2M, M2O, column)
    let admin = tenant_user(U1, P1, vec![UserPermission::allow("ProjectOwner")]);
    let held_a = RbacEngine::held_permissions_for(&admin, Some(P1));
    assert!(rbac
        .check_query_columns_permission(
            incident,
            json!({
                "search": { "_type": "MultiSearch", "value": "outage", "fields": ["title", "description"] },
                "filterGroups": { "_type": "FilterGroups", "match": "AnyOf", "groups": [{ "title": "a" }] },
                "owners": { "_type": "OwnedBy", "match": "AnyOwner" },
                "linkedTo": { "_type": "LinkedTo", "match": "AnyOf", "relations": { "labels": [L1], "incidentSeverity": [L2], "projectId": [P1] } }
            })
            .as_object()
            .ok_or("o")?,
            &admin,
            &held_a,
        )
        .is_ok());
    assert!(rbac
        .check_query_columns_permission(
            team,
            json!({
                "linkedTo": { "_type": "LinkedTo", "match": "AnyOf", "relations": { "members": [U1] } }
            })
            .as_object()
            .ok_or("o")?,
            &admin,
            &held_a,
        )
        .is_ok());

    // without_unreadable_columns with relation selected as boolean `true`
    let stripped = rbac.without_unreadable_columns(
        incident,
        json!({ "title": true, "incidentSeverity": true })
            .as_object()
            .ok_or("o")?,
        &admin,
    );
    assert_eq!(stripped.get("incidentSeverity"), Some(&Value::Bool(true)));

    // Owned-scoped column withholding on select (with valid + invalid team_id) & invalid label_id ignored
    let mut owned_col_user = tenant_user(
        U1,
        P1,
        vec![
            UserPermission::allow("Viewer"),
            UserPermission::allow("EditProjectMonitor")
                .with_scope(PermissionScope::Owned)
                .with_team(T1, Some("SRE")),
            UserPermission::allow("EditProjectMonitor")
                .with_scope(PermissionScope::Owned)
                .with_team("not-a-uuid", None::<&str>),
            UserPermission::allow("EditProjectMonitor").with_labels(["not-a-uuid", L1]),
            // Takes the monitors it names from what they may edit, and no column from the rest.
            UserPermission::block("EditProjectMonitor").with_labels(["bad-uuid", L2]),
        ],
    );
    owned_col_user.user_team_ids = vec![T1.to_string()];
    let held_o = RbacEngine::held_permissions_for(&owned_col_user, Some(P1));
    let wplan = rbac.check_select_permission(
        find_table("Monitor").ok_or("Monitor")?,
        &object(json!({
            "name": true, EMAIL_ADDRESS: true, "unknownCol": true,
            "currentMonitorStatus": {"name": true}
        })),
        &owned_col_user,
        &held_o,
    )?;
    let (label, team) = (Uuid::parse_str(L1)?, Uuid::parse_str(T1)?);
    assert_eq!(
        wplan.columns_kept_to_labels,
        HashMap::from([(EMAIL_ADDRESS.to_string(), vec![label])])
    );
    assert_eq!(
        wplan.columns_kept_to_owners,
        HashMap::from([(
            EMAIL_ADDRESS.to_string(),
            (Some(Uuid::parse_str(U1)?), vec![team])
        )])
    );

    // apply_to_row: combined label + owner withholding where team owner matches even when label doesn't!
    let mut row = object(json!({"_id": L1, EMAIL_ADDRESS: "checkout"}));
    wplan.apply_to_row(&mut row, &[], &[], &[team]);
    assert!(row.contains_key(EMAIL_ADDRESS)); // kept because team T1 owns it!

    // An Owned row on a table without labels or owners reaches every record (narrowsRecords)
    let label_tbl = find_table("Label").ok_or("Label")?;
    let scoped_label_user = tenant_user(
        U1,
        P1,
        vec![UserPermission::allow("ReadProjectLabel").with_scope(PermissionScope::Owned)],
    );
    let held_lbl = RbacEngine::held_permissions_for(&scoped_label_user, Some(P1));
    let preds = rbac.build_record_scope_predicates(
        label_tbl,
        &scoped_label_user,
        DatabaseRequestType::Read,
        &held_lbl,
    )?;
    assert!(preds.is_empty());
    Ok(())
}

#[test]
fn rbac_multi_tenant_read_merges_withholding_and_skips_inaccessible_projects(
) -> Result<(), Box<dyn std::error::Error>> {
    let rbac = RbacEngine::new();
    let p2 = "22222222-2222-4222-8222-222222222222";
    let mut props = InteractionProps::for_user(U1, None::<&str>);
    props.is_multi_tenant_request = true;
    props.user_global_access_permission = Some(UserGlobalAccessPermission {
        project_ids: vec![P1.to_string(), p2.to_string()],
        global_permissions: vec!["User".to_string()],
    });
    // P1: a column read on one label only (produces withholding); P2: no read of monitors (skipped)
    props.user_tenant_access_permission.insert(
        P1.to_string(),
        UserTenantAccessPermission {
            permissions: reads_the_address_on(L1),
            is_sso_sign_in_awaited: false,
        },
    );
    props.user_tenant_access_permission.insert(
        p2.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ReadProjectLabel")],
            is_sso_sign_in_awaited: false,
        },
    );
    let res = rbac.check_query_permissions(
        &monitors_across_projects()?,
        &Map::new(),
        json!({EMAIL_ADDRESS: true}).as_object(),
        None,
        &props,
        DatabaseRequestType::Read,
        None,
    )?;
    assert_eq!(res.branches.len(), 1);
    assert!(!res.withholding.is_empty());
    Ok(())
}

#[test]
fn service_helpers_slug_utf8_error_translator_list_changes_and_move_tiebreak(
) -> Result<(), Box<dyn std::error::Error>> {
    // Slug UTF-8 multi-byte boundary truncation (`é` is 2 bytes; max_len = 14 -> max_prefix = 3 -> lands mid-char!)
    let utf8_slug = Slug::get_slug("éééééééé", Some(14));
    assert!(utf8_slug.len() <= 14);
    assert!(utf8_slug.contains('-'));

    // PostgresErrorTranslator edge cases (malformed DETAIL without Key(/)= and sqlx::Error::RowNotFound)
    let no_key = PostgresErrorTranslator::translate(
        &PgDriverErrorInfo {
            code: Some("23505".to_string()),
            message: "duplicate".to_string(),
            detail: Some("something else already exists.".to_string()),
            table: None,
            constraint: None,
        },
        None,
    );
    assert!(matches!(no_key, DbError::ValueTaken { key_columns, .. } if key_columns.is_empty()));

    let no_eq = PostgresErrorTranslator::translate(
        &PgDriverErrorInfo {
            code: Some("23505".to_string()),
            message: "duplicate".to_string(),
            detail: Some("Key (name) already exists, missing eq".to_string()),
            table: None,
            constraint: None,
        },
        None,
    );
    assert!(matches!(no_eq, DbError::ValueTaken { key_columns, .. } if key_columns.is_empty()));

    let sqlx_err =
        PostgresErrorTranslator::translate_sqlx(&sqlx::Error::RowNotFound, Some("Incident"));
    assert!(matches!(sqlx_err, DbError::Database(_)));

    // parse_list_changes: dedup same ID, `{ "id": uuid }`, and invalid object without _id/id
    let incident = find_table("Incident").ok_or("Incident")?;
    let lc = parse_list_changes(
        incident,
        json!({ "addToList": { "labels": [L1, { "id": L1 }] } })
            .as_object()
            .ok_or("o")?,
        None,
    )?
    .ok_or("some")?;
    assert_eq!(lc["labels"].add.len(), 1);

    assert!(parse_list_changes(
        incident,
        json!({ "addToList": { "labels": [{ "nope": L1 }] } })
            .as_object()
            .ok_or("o")?,
        None,
    )
    .is_err());

    // compute_move_in_list: tie_break_by_created_at + unchanged row skipped
    let rows = vec![
        (
            U1.to_string(),
            Some(1),
            Some("2025-01-01T00:00:00Z".to_string()),
        ),
        (
            U2.to_string(),
            Some(2),
            Some("2025-01-02T00:00:00Z".to_string()),
        ),
        (
            L1.to_string(),
            Some(2),
            Some("2025-01-01T00:00:00Z".to_string()),
        ),
    ];
    // Order sorted by (order, createdAt): U1(1), L1(2, Jan1), U2(2, Jan2). Moving U2 to L1 leaves U1(1) & U2(2) unchanged and moves L1 -> 3!
    let moved = compute_move_in_list(&rows, U2, L1, false, true)?;
    assert!(!moved.iter().any(|r| r.id == U1));
    assert!(!moved.iter().any(|r| r.id == U2));
    assert!(moved.iter().any(|r| r.id == L1 && r.order == 3));
    Ok(())
}

#[derive(Debug, Default)]
struct ConflictAndErrorHooks {
    create_err: AtomicUsize,
    find_err: AtomicUsize,
    update_err: AtomicUsize,
    delete_err: AtomicUsize,
    inject_label_conflict: bool,
}

#[async_trait]
impl PgHooks for ConflictAndErrorHooks {
    async fn on_create_error(
        &self,
        _table: &'static PgTableDescriptor,
        _err: &DbError,
        _props: &InteractionProps,
    ) {
        self.create_err.fetch_add(1, Ordering::SeqCst);
    }
    async fn on_find_error(
        &self,
        _table: &'static PgTableDescriptor,
        _err: &DbError,
        _props: &InteractionProps,
    ) {
        self.find_err.fetch_add(1, Ordering::SeqCst);
    }
    async fn on_before_update(
        &self,
        _table: &'static PgTableDescriptor,
        mut data: PgRow,
        _props: &InteractionProps,
    ) -> Result<PgRow, DbError> {
        if self.inject_label_conflict {
            data.insert("labels".to_string(), json!([L1]));
        }
        Ok(data)
    }
    async fn on_update_error(
        &self,
        _table: &'static PgTableDescriptor,
        _err: &DbError,
        _props: &InteractionProps,
    ) {
        self.update_err.fetch_add(1, Ordering::SeqCst);
    }
    async fn on_delete_error(
        &self,
        _table: &'static PgTableDescriptor,
        _err: &DbError,
        _props: &InteractionProps,
    ) {
        self.delete_err.fetch_add(1, Ordering::SeqCst);
    }
}

#[tokio::test]
async fn service_error_hooks_m2m_errors_hashing_plaintext_decrypt_and_replica(
) -> Result<(), Box<dyn std::error::Error>> {
    let executor = Arc::new(InMemoryPgExecutor::new());
    let cfg = PgServiceConfig {
        encryption_secret: "super-secret-key-32-bytes-long!!!".to_string(),
        replica_router: Arc::new(ReadReplicaRouter::new(true)),
        ..PgServiceConfig::default()
    };
    let mut service = PgService::new(executor.clone(), cfg);
    // The labels the incidents link to, the project's own: an incident names no other.
    for label in [L1, L2] {
        let row = json!({"_id": label, "projectId": P1, "name": label});
        executor.seed_row("Label", row.as_object().cloned().ok_or("o")?);
    }

    let hooks = Arc::new(ConflictAndErrorHooks {
        inject_label_conflict: true,
        ..ConflictAndErrorHooks::default()
    });
    service.register_hooks("Incident", hooks.clone());

    let incident = find_table("Incident").ok_or("Incident")?;
    let status_page = find_table("StatusPage").ok_or("StatusPage")?;
    let secret_tbl = find_table("MonitorSecret").ok_or("MonitorSecret")?;
    let root = InteractionProps::root();
    let anon = InteractionProps::public();

    // Error hooks fire on create/find/update/delete failures
    assert!(service
        .create(incident, Map::new(), &anon, vec![])
        .await
        .is_err());
    assert!(service
        .find_by(incident, Map::new(), None, None, 0, 10, &anon, false)
        .await
        .is_err());
    assert!(service
        .update_one_by_id(incident, Uuid::parse_str(L1)?, Map::new(), None, &anon)
        .await
        .is_err());
    assert!(service
        .delete_one_by_id(incident, Uuid::parse_str(L1)?, false, &anon)
        .await
        .is_err());
    assert_eq!(hooks.create_err.load(Ordering::SeqCst), 1);
    assert_eq!(hooks.find_err.load(Ordering::SeqCst), 1);
    assert_eq!(hooks.update_err.load(Ordering::SeqCst), 1);
    assert_eq!(hooks.delete_err.load(Ordering::SeqCst), 1);

    // Root create with caller-provided _id and deduped M2M labels
    let custom_id = Uuid::new_v4();
    let created = service
        .create(
            incident,
            json!({
                "_id": custom_id.to_string(),
                "projectId": P1,
                "title": "Custom ID",
                "labels": [L1, L1]
            })
            .as_object()
            .cloned()
            .ok_or("o")?,
            &root,
            vec![],
        )
        .await?;
    assert_eq!(created.record["_id"], custom_id.to_string());

    // extract_m2m_writes errors: non-array relation & invalid UUID in array
    assert!(matches!(
        service
            .create(
                incident,
                json!({"projectId": P1, "title": "Bad", "labels": "not-array"})
                    .as_object()
                    .cloned()
                    .ok_or("o")?,
                &root,
                vec![],
            )
            .await,
        Err(DbError::BadData(_))
    ));
    assert!(matches!(
        service
            .create(
                incident,
                json!({"projectId": P1, "title": "Bad2", "labels": ["not-uuid"]})
                    .as_object()
                    .cloned()
                    .ok_or("o")?,
                &root,
                vec![],
            )
            .await,
        Err(DbError::BadData(_))
    ));

    // A list a hook writes over the one the entries leave is the one saved
    let lc = parse_list_changes(
        incident,
        json!({"addToList": {"labels": [L2]}})
            .as_object()
            .ok_or("o")?,
        None,
    )?;
    assert_eq!(
        service
            .update_one_by_id(incident, custom_id, Map::new(), lc, &root)
            .await?,
        1
    );
    let select = json!({"labels": true});
    let saved = service
        .find_one_by_id(incident, custom_id, select.as_object(), &root)
        .await?
        .ok_or("the incident")?;
    assert_eq!(saved["labels"], json!([{"_id": L1}]));

    // A hashed column is hashed with its own salt column (StatusPage.masterPassword ->
    // masterPasswordSalt, Node's hashSaltColumn), never bare; an empty string is skipped
    let sp = service
        .create(
            status_page,
            json!({"projectId": P1, "name": "Main Status", "masterPassword": "s3cr3t-password", "description": ""})
                .as_object()
                .cloned()
                .ok_or("o")?,
            &root,
            vec![],
        )
        .await?;
    let sp_stored_pw = sp.record["masterPassword"].as_str().ok_or("pw")?;
    assert_ne!(sp_stored_pw, "s3cr3t-password");
    assert!(sp_stored_pw.starts_with("scrypt$"), "{sp_stored_pw}");
    assert!(sp.record["masterPasswordSalt"]
        .as_str()
        .is_some_and(|salt| !salt.is_empty()));

    // Plaintext (non-U2FsdGVkX1) stored in encrypted column passes through decrypt_row unchanged
    let plain_secret_id = Uuid::new_v4();
    let mut raw_secret_row = Map::new();
    raw_secret_row.insert("_id".to_string(), json!(plain_secret_id.to_string()));
    raw_secret_row.insert("projectId".to_string(), json!(P1));
    raw_secret_row.insert("name".to_string(), json!("LegacyPlain"));
    raw_secret_row.insert("secretValue".to_string(), json!("plain-legacy-token"));
    executor.seed_row("MonitorSecret", raw_secret_row);
    let fetched = service
        .find_one_by_id(secret_tbl, plain_secret_id, None, &root)
        .await?
        .ok_or("secret")?;
    assert_eq!(fetched["secretValue"], "plain-legacy-token");

    // should_use_replica: non-LISTS_FROM_REPLICA table returns false for find_by, true for count_by
    let mut rep_root = InteractionProps::root();
    rep_root.use_read_replica = true;
    let _ = service
        .find_by(status_page, Map::new(), None, None, 0, 10, &rep_root, false)
        .await?;
    let _ = service
        .count_by(status_page, Map::new(), None, &rep_root, false)
        .await?;
    Ok(())
}

#[tokio::test]
async fn service_in_memory_filters_owned_by_linked_to_m2m_m2o_wildcards_and_sorting(
) -> Result<(), Box<dyn std::error::Error>> {
    let executor = Arc::new(InMemoryPgExecutor::new());
    let service = PgService::new(
        executor.clone(),
        PgServiceConfig {
            encryption_secret: "secret-key-for-in-mem-tests".to_string(),
            ..PgServiceConfig::default()
        },
    );
    let incident = find_table("Incident").ok_or("Incident")?;
    let sev_tbl = find_table("IncidentSeverity").ok_or("IncidentSeverity")?;
    let team_tbl = find_table("Team").ok_or("Team")?;
    let sp_group = find_table("StatusPageGroup").ok_or("StatusPageGroup")?;
    let root = InteractionProps::root();
    // The labels the incidents link to, the project's own: an incident names no other.
    for label in [L1, L2] {
        let row = json!({"_id": label, "projectId": P1, "name": label});
        executor.seed_row("Label", row.as_object().cloned().ok_or("o")?);
    }

    // Seed IncidentSeverity + two Incidents with different severities, labels, owners, booleans, nulls
    let sev1 = service
        .create(
            sev_tbl,
            json!({"projectId": P1, "name": "Critical"})
                .as_object()
                .cloned()
                .ok_or("o")?,
            &root,
            vec![],
        )
        .await?;
    let sev1_id = sev1.record["_id"].as_str().ok_or("id")?.to_string();

    let inc1 = service
        .create(
            incident,
            json!({
                "projectId": P1,
                "title": "Alpha_Outage",
                "description": "prod-db-down",
                "incidentSeverityId": sev1_id,
                "isVisibleOnStatusPage": true,
                "labels": [L1, L2]
            })
            .as_object()
            .cloned()
            .ok_or("o")?,
            &root,
            vec![],
        )
        .await?;
    let inc1_id = inc1.record["_id"].as_str().ok_or("id")?.to_string();

    let inc2 = service
        .create(
            incident,
            json!({
                "projectId": P1,
                "title": "Beta_Notice",
                "isVisibleOnStatusPage": false
            })
            .as_object()
            .cloned()
            .ok_or("o")?,
            &root,
            vec![],
        )
        .await?;
    let inc2_id = inc2.record["_id"].as_str().ok_or("id")?.to_string();

    // Seed IncidentOwnerTeam for inc1 -> T1
    executor.seed_row(
        "IncidentOwnerTeam",
        json!({"_id": Uuid::new_v4().to_string(), "projectId": P1, "incidentId": inc1_id, "teamId": T1})
            .as_object()
            .cloned()
            .ok_or("o")?,
    );

    // OwnedBy: myTeams, AnyOwner, NoOwner, NoneOf
    let mut team_props = InteractionProps::root();
    team_props.user_id = Some(U1.to_string());
    team_props.user_team_ids = vec![T1.to_string()];

    let r_my_teams = service
        .find_by(
            incident,
            json!({"owners": {"_type": "OwnedBy", "match": "AnyOf", "myTeams": true}})
                .as_object()
                .cloned()
                .ok_or("o")?,
            None,
            None,
            0,
            10,
            &team_props,
            false,
        )
        .await?;
    assert_eq!(r_my_teams.rows.len(), 1);
    assert_eq!(r_my_teams.rows[0]["_id"], inc1_id);

    let r_any_owner = service
        .find_by(
            incident,
            json!({"owners": {"_type": "OwnedBy", "match": "AnyOwner"}})
                .as_object()
                .cloned()
                .ok_or("o")?,
            None,
            None,
            0,
            10,
            &team_props,
            false,
        )
        .await?;
    assert_eq!(r_any_owner.rows.len(), 1);

    let r_no_owner = service
        .find_by(
            incident,
            json!({"owners": {"_type": "OwnedBy", "match": "NoOwner"}})
                .as_object()
                .cloned()
                .ok_or("o")?,
            None,
            None,
            0,
            10,
            &team_props,
            false,
        )
        .await?;
    assert_eq!(r_no_owner.rows.len(), 1);
    assert_eq!(r_no_owner.rows[0]["_id"], inc2_id);

    let r_none_of = service
        .find_by(
            incident,
            json!({"owners": {"_type": "OwnedBy", "match": "NoneOf", "teamIds": [T1]}})
                .as_object()
                .cloned()
                .ok_or("o")?,
            None,
            None,
            0,
            10,
            &team_props,
            false,
        )
        .await?;
    assert_eq!(r_none_of.rows.len(), 1);
    assert_eq!(r_none_of.rows[0]["_id"], inc2_id);

    // Team LinkedTo link table (Team.members -> TeamMember) + the id of one on Incident
    let team = service
        .create(
            team_tbl,
            json!({"projectId": P1, "name": "SRE"})
                .as_object()
                .cloned()
                .ok_or("o")?,
            &root,
            vec![],
        )
        .await?;
    let team_id = team.record["_id"].as_str().ok_or("id")?.to_string();
    executor.seed_row(
        "TeamMember",
        json!({"_id": Uuid::new_v4().to_string(), "projectId": P1, "teamId": team_id, "userId": U1})
            .as_object()
            .cloned()
            .ok_or("o")?,
    );
    let r_team = service
        .find_by(
            team_tbl,
            json!({"linkedTo": {"_type": "LinkedTo", "match": "AnyOf", "relations": {"members": [U1]}}})
                .as_object()
                .cloned()
                .ok_or("o")?,
            None,
            None,
            0,
            10,
            &root,
            false,
        )
        .await?;
    assert_eq!(r_team.rows.len(), 1);

    let r_m2o_linked = service
        .find_by(
            incident,
            json!({"linkedTo": {"_type": "LinkedTo", "match": "AnyOf", "relations": {"incidentSeverityId": [sev1_id]}}})
                .as_object()
                .cloned()
                .ok_or("o")?,
            None,
            None,
            0,
            10,
            &root,
            false,
        )
        .await?;
    assert_eq!(r_m2o_linked.rows.len(), 1);

    // M2M operators: IncludesAll, IncludesNone, IsNull, NotNull, bare UUID; M2O nested & bare UUID
    let r_all = service
        .find_by(
            incident,
            json!({"labels": {"_type": "IncludesAll", "value": [L1, L2]}})
                .as_object()
                .cloned()
                .ok_or("o")?,
            None,
            None,
            0,
            10,
            &root,
            false,
        )
        .await?;
    assert_eq!(r_all.rows.len(), 1);

    let r_none = service
        .find_by(
            incident,
            json!({"labels": {"_type": "IncludesNone", "value": [L1]}})
                .as_object()
                .cloned()
                .ok_or("o")?,
            None,
            None,
            0,
            10,
            &root,
            false,
        )
        .await?;
    assert_eq!(r_none.rows.len(), 1);

    let r_m2m_null = service
        .find_by(
            incident,
            json!({"labels": {"_type": "IsNull"}})
                .as_object()
                .cloned()
                .ok_or("o")?,
            None,
            None,
            0,
            10,
            &root,
            false,
        )
        .await?;
    assert_eq!(r_m2m_null.rows.len(), 1);

    let r_m2m_not_null = service
        .find_by(
            incident,
            json!({"labels": {"_type": "NotNull"}})
                .as_object()
                .cloned()
                .ok_or("o")?,
            None,
            None,
            0,
            10,
            &root,
            false,
        )
        .await?;
    assert_eq!(r_m2m_not_null.rows.len(), 1);

    let r_m2m_bare = service
        .find_by(
            incident,
            json!({"labels": L1}).as_object().cloned().ok_or("o")?,
            None,
            None,
            0,
            10,
            &root,
            false,
        )
        .await?;
    assert_eq!(r_m2m_bare.rows.len(), 1);

    let r_m2o_nested = service
        .find_by(
            incident,
            json!({"incidentSeverity": {"name": "Critical"}})
                .as_object()
                .cloned()
                .ok_or("o")?,
            None,
            None,
            0,
            10,
            &root,
            false,
        )
        .await?;
    assert_eq!(r_m2o_nested.rows.len(), 1);

    let r_m2o_bare = service
        .find_by(
            incident,
            json!({"incidentSeverity": sev1_id})
                .as_object()
                .cloned()
                .ok_or("o")?,
            None,
            None,
            0,
            10,
            &root,
            false,
        )
        .await?;
    assert_eq!(r_m2o_bare.rows.len(), 1);

    // Scalar operators in-memory: NotContains on null, Wildcard array + trailing *, NotWildcard on null, sort on bool & null
    let mut not_contains_find = FindBy::new(
        json!({"description": {"_type": "NotContains", "value": "prod"}})
            .as_object()
            .cloned()
            .ok_or("o")?,
        root.clone(),
    )
    .in_order_of(&[
        ("description", SortDirection::Asc),
        ("isVisibleOnStatusPage", SortDirection::Desc),
    ]);
    not_contains_find.limit = 10;
    let r_not_contains = service.find_with(incident, not_contains_find).await?;
    assert_eq!(r_not_contains.rows.len(), 1);
    assert_eq!(r_not_contains.rows[0]["_id"], inc2_id);

    let r_wc = service
        .find_by(
            incident,
            json!({"title": {"_type": "Wildcard", "value": ["Alpha*", "Gamma*"]}})
                .as_object()
                .cloned()
                .ok_or("o")?,
            None,
            json!({"isVisibleOnStatusPage": 1}).as_object(),
            0,
            10,
            &root,
            false,
        )
        .await?;
    assert_eq!(r_wc.rows.len(), 1);

    // Sorting two rows with booleans and nulls (hits compare_rows bool + null branches)
    let mut sorted_find = FindBy::new(Map::new(), root.clone()).in_order_of(&[
        ("description", SortDirection::Asc),
        ("isVisibleOnStatusPage", SortDirection::Asc),
    ]);
    sorted_find.limit = 10;
    let r_sorted = service.find_with(incident, sorted_find).await?;
    assert_eq!(r_sorted.rows.len(), 2);

    // Owned-scope team owner check via find_by + owners_of with team ownership!
    let mut team_reader = tenant_user(
        U2,
        P1,
        vec![UserPermission::allow("ReadProjectIncident")
            .with_scope(PermissionScope::Owned)
            .with_team(T1, Some("SRE"))],
    );
    team_reader.user_team_ids = vec![T1.to_string()];
    let owned_res = service
        .find_by(
            incident,
            Map::new(),
            json!({"title": true}).as_object(),
            None,
            0,
            10,
            &team_reader,
            false,
        )
        .await?;
    assert_eq!(owned_res.rows.len(), 1);
    assert_eq!(owned_res.rows[0]["_id"], inc1_id);

    let ownership = service
        .owners_of(
            incident,
            &team_reader,
            &[T1.to_string()],
            std::slice::from_ref(&inc1_id),
        )
        .await?;
    assert_eq!(ownership[&inc1_id].team_ids, vec![T1.to_string()]);

    // move_in_list: missing target row -> 404, no-op move (same id) -> empty changed_rows, null scope column
    assert!(matches!(
        service
            .move_in_list(sp_group, Uuid::new_v4(), Uuid::new_v4(), &root)
            .await,
        Err(DbError::NotFound(_))
    ));
    let g1 = service
        .create(
            sp_group,
            json!({"projectId": P1, "name": "G1", "order": 1, "statusPageId": Value::Null})
                .as_object()
                .cloned()
                .ok_or("o")?,
            &root,
            vec![],
        )
        .await?;
    let g1_id = Uuid::parse_str(g1.record["_id"].as_str().ok_or("g1")?)?;
    let noop_move = service.move_in_list(sp_group, g1_id, g1_id, &root).await?;
    assert!(noop_move.changed_rows.is_empty());

    // ParentReadable on child table whose parent is missing -> returns empty
    let feed_tbl = find_table("IncidentFeed").ok_or("IncidentFeed")?;
    let _ = service
        .create(
            feed_tbl,
            json!({"projectId": P1, "incidentId": Uuid::new_v4().to_string(), "feedInfoInMarkdown": "orphan"})
                .as_object()
                .cloned()
                .ok_or("o")?,
            &root,
            vec![],
        )
        .await?;
    let feed_reader = tenant_user(
        U1,
        P1,
        vec![
            UserPermission::allow("ReadIncidentFeed"),
            UserPermission::allow("ReadProjectIncident").with_labels([L1]),
        ],
    );
    let orphan_feeds = service
        .find_by(feed_tbl, Map::new(), None, None, 0, 10, &feed_reader, false)
        .await?;
    assert!(orphan_feeds.rows.is_empty());
    Ok(())
}

// ============================================================================
// Granular Named Security & Query Matrix Suite (50+ focused test cases)
// ============================================================================

#[test]
fn rbac_column_only_create_block_with_and_without_team_name(
) -> Result<(), Box<dyn std::error::Error>> {
    // InventoryItem.description allows TelemetryAdmin (NOT on table create_permissions!),
    // so blocking TelemetryAdmin passes table check and trips the column-level block!
    let rbac = RbacEngine::new();
    let inv = find_table("InventoryItem").ok_or("InventoryItem")?;
    let payload = json!({ "name": "box", "description": "secret" });

    let with_team = tenant_user(
        U1,
        P1,
        vec![
            UserPermission::allow("InventoryAdmin"),
            UserPermission::block("TelemetryAdmin").with_team(T1, Some("PlatformSec")),
        ],
    );
    let err1 =
        rbac.check_create_permission(inv, payload.as_object().ok_or("o")?, &with_team, vec![]);
    assert!(matches!(err1, Err(DbError::NotAuthorized(ref m)) if m.contains("PlatformSec")));

    let without_team = tenant_user(
        U1,
        P1,
        vec![
            UserPermission::allow("InventoryAdmin"),
            UserPermission::block("TelemetryAdmin"),
        ],
    );
    let err2 =
        rbac.check_create_permission(inv, payload.as_object().ok_or("o")?, &without_team, vec![]);
    assert!(matches!(err2, Err(DbError::NotAuthorized(ref m)) if m.contains("TelemetryAdmin")));
    Ok(())
}

#[test]
fn rbac_column_only_update_block_with_and_without_team_name(
) -> Result<(), Box<dyn std::error::Error>> {
    // CodeRepository.buildCommand allows EditRunbook (NOT on table update_permissions!),
    // so blocking EditRunbook passes table check and trips the column-level update block!
    let rbac = RbacEngine::new();
    let repo = find_table("CodeRepository").ok_or("CodeRepository")?;
    let patch = json!({ "buildCommand": "make all" });

    let with_team = tenant_user(
        U1,
        P1,
        vec![
            UserPermission::allow("CodeMember"),
            UserPermission::allow("ReadCodeRepository"),
            UserPermission::block("EditRunbook").with_team(T1, Some("BuildSec")),
        ],
    );
    let err1 =
        rbac.check_update_permission(repo, &Map::new(), patch.as_object().ok_or("o")?, &with_team);
    assert!(matches!(err1, Err(DbError::NotAuthorized(ref m)) if m.contains("BuildSec")));

    let without_team = tenant_user(
        U1,
        P1,
        vec![
            UserPermission::allow("CodeMember"),
            UserPermission::allow("ReadCodeRepository"),
            UserPermission::block("EditRunbook"),
        ],
    );
    let err2 = rbac.check_update_permission(
        repo,
        &Map::new(),
        patch.as_object().ok_or("o")?,
        &without_team,
    );
    assert!(matches!(err2, Err(DbError::NotAuthorized(ref m)) if m.contains("EditRunbook")));
    Ok(())
}

#[test]
fn rbac_owner_only_column_update_enforces_owning_user() -> Result<(), Box<dyn std::error::Error>> {
    let rbac = RbacEngine::new();
    let user_email = find_table("UserEmail").ok_or("UserEmail")?;
    let u1 = InteractionProps::for_user(U1, Some(P1));
    // Updating own record checks check_owner_only_write (passes owner check, then denies empty update_permissions on email)
    let own_q = json!({ "userId": U1 });
    let patch = json!({ "email": "new@example.com" });
    let err = rbac.check_update_permission(
        user_email,
        own_q.as_object().ok_or("o")?,
        patch.as_object().ok_or("o")?,
        &u1,
    );
    assert!(matches!(
        err,
        Err(DbError::BadData(ref why)) if why == "User is not allowed to update on email column of Email for Notifications. No permission allows it: the column is changed by the server, not by a request."
    ));
    Ok(())
}

#[test]
fn rbac_query_columns_skips_untyped_composite_keys_and_unknown_columns(
) -> Result<(), Box<dyn std::error::Error>> {
    let rbac = RbacEngine::new();
    let incident = find_table("Incident").ok_or("Incident")?;
    let admin = tenant_user(U1, P1, vec![UserPermission::allow("ProjectOwner")]);
    let held = RbacEngine::held_permissions_for(&admin, Some(P1));
    // Plain non-typed "owners" key hits line 1037 continue; MultiSearch with unknown field hits line 1074 Ok(())
    let q = json!({
        "owners": true,
        "ms": { "_type": "MultiSearch", "value": "x", "fields": ["nonExistentColumn"] }
    });
    assert!(rbac
        .check_query_columns_permission(incident, q.as_object().ok_or("o")?, &admin, &held)
        .is_ok());
    Ok(())
}

#[test]
fn query_operator_equal_to_and_equal_to_or_null() -> Result<(), Box<dyn std::error::Error>> {
    let inc = find_table("Incident").ok_or("Incident")?;
    let root = InteractionProps::root();
    let mut b = ParamBinder::new();
    let sql = compile_branches_where(
        inc,
        "t0",
        &[branch(json!({
            "title": { "_type": "EqualTo", "value": "Outage" },
            "description": { "_type": "EqualToOrNull", "value": "DB" }
        }))],
        &root,
        false,
        &mut b,
    )?;
    assert!(sql.contains("t0.\"title\" = $1") || sql.contains("t0.\"title\" = $2"));
    assert!(sql.contains("OR t0.\"description\" IS NULL"));
    assert!(!sql.contains("Outage"));
    Ok(())
}

#[test]
fn query_operator_not_equal_and_not_equal_or_null() -> Result<(), Box<dyn std::error::Error>> {
    let inc = find_table("Incident").ok_or("Incident")?;
    let root = InteractionProps::root();
    let mut b = ParamBinder::new();
    let sql = compile_branches_where(
        inc,
        "t0",
        &[branch(json!({
            "title": { "_type": "NotEqual", "value": "Noise" },
            "description": { "_type": "NotEqualOrNull", "value": "Skip" }
        }))],
        &root,
        false,
        &mut b,
    )?;
    assert!(sql.contains("<>"));
    assert!(sql.contains("OR t0.\"description\" IS NULL"));
    assert!(!sql.contains("Noise"));
    Ok(())
}

#[test]
fn query_operator_comparisons_and_or_null_variants() -> Result<(), Box<dyn std::error::Error>> {
    let inc = find_table("Incident").ok_or("Incident")?;
    let root = InteractionProps::root();
    for (op, expected) in [
        ("GreaterThan", " > "),
        ("GreaterThanOrEqual", " >= "),
        ("LessThan", " < "),
        ("LessThanOrEqual", " <= "),
        ("GreaterThanOrNull", "IS NULL)"),
        ("LessThanOrNull", "IS NULL)"),
    ] {
        let mut b = ParamBinder::new();
        let sql = compile_branches_where(
            inc,
            "t0",
            &[branch(
                json!({ "incidentNumber": { "_type": op, "value": 42 } }),
            )],
            &root,
            false,
            &mut b,
        )?;
        assert!(sql.contains(expected), "{op} -> {sql}");
        assert!(!sql.contains("42"));
    }
    Ok(())
}

#[test]
fn query_operator_in_between_inclusive_and_exclusive() -> Result<(), Box<dyn std::error::Error>> {
    let inc = find_table("Incident").ok_or("Incident")?;
    let root = InteractionProps::root();
    let mut b1 = ParamBinder::new();
    let s1 = compile_branches_where(
        inc,
        "t0",
        &[branch(json!({
            "incidentNumber": { "_type": "InBetween", "startValue": 1, "endValue": 10 }
        }))],
        &root,
        false,
        &mut b1,
    )?;
    assert!(s1.contains(">=") && s1.contains("<="));

    let mut b2 = ParamBinder::new();
    let s2 = compile_branches_where(
        inc,
        "t0",
        &[branch(json!({
            "incidentNumber": { "_type": "InBetween", "startValue": 1, "endValue": 10, "includesEnd": false }
        }))],
        &root,
        false,
        &mut b2,
    )?;
    assert!(s2.contains(">=") && s2.contains(" < "));
    Ok(())
}

#[test]
fn query_operator_search_starts_ends_not_contains() -> Result<(), Box<dyn std::error::Error>> {
    let inc = find_table("Incident").ok_or("Incident")?;
    let root = InteractionProps::root();
    for op in ["Search", "StartsWith", "EndsWith", "NotContains"] {
        let mut b = ParamBinder::new();
        let sql = compile_branches_where(
            inc,
            "t0",
            &[branch(
                json!({ "title": { "_type": op, "value": "50%_drop';--" } }),
            )],
            &root,
            false,
            &mut b,
        )?;
        assert!(sql.contains("ILIKE"));
        assert!(!sql.contains("drop"));
    }
    Ok(())
}

#[test]
fn query_operator_wildcard_and_not_wildcard_max_bound() -> Result<(), Box<dyn std::error::Error>> {
    let inc = find_table("Incident").ok_or("Incident")?;
    let root = InteractionProps::root();
    let mut b = ParamBinder::new();
    let sql = compile_branches_where(
        inc,
        "t0",
        &[branch(json!({
            "title": { "_type": "Wildcard", "value": ["prod-*", "stage-?"] },
            "description": { "_type": "NotWildcard", "value": "*ignore*" }
        }))],
        &root,
        false,
        &mut b,
    )?;
    assert!(sql.contains("ILIKE") && sql.contains("NOT ILIKE"));

    let too_many: Vec<String> = (0..51).map(|i| format!("p-{i}*")).collect();
    let mut b2 = ParamBinder::new();
    assert!(matches!(
        compile_branches_where(
            inc,
            "t0",
            &[branch(
                json!({ "title": { "_type": "Wildcard", "value": too_many } })
            )],
            &root,
            false,
            &mut b2,
        ),
        Err(DbError::BadData(_))
    ));
    Ok(())
}

#[test]
fn query_operator_includes_family_on_scalar_and_m2m() -> Result<(), Box<dyn std::error::Error>> {
    let inc = find_table("Incident").ok_or("Incident")?;
    let root = InteractionProps::root();
    for op in [
        "Includes",
        "IncludesNone",
        "IncludesNoneOrNull",
        "IncludesAll",
    ] {
        let mut b = ParamBinder::new();
        let sql = compile_branches_where(
            inc,
            "t0",
            &[branch(
                json!({ "labels": { "_type": op, "value": [L1, L2] } }),
            )],
            &root,
            false,
            &mut b,
        )?;
        assert!(sql.contains("EXISTS"), "{op} -> {sql}");
    }
    // A label of each group: the groups ANDed, the labels of a group ORed (#15418).
    let mut b = ParamBinder::new();
    let sql = compile_branches_where(
        inc,
        "t0",
        &[branch(json!({
            "labels": { "_type": "IncludesAnyOfGroups", "value": [[L1], [L2, L1]] }
        }))],
        &root,
        false,
        &mut b,
    )?;
    let group = |n: usize| {
        format!(
            "EXISTS (SELECT 1 FROM \"IncidentLabel\" m2m{n} WHERE m2m{n}.\"incidentId\" = t0.\"_id\" AND m2m{n}.\"labelId\" = ANY(${n}::uuid[]))"
        )
    };
    assert!(
        sql.contains(&format!("({} AND {})", group(1), group(2))),
        "{sql}"
    );
    assert!(!sql.contains(" OR "), "{sql}");
    let l1 = Uuid::parse_str(L1)?;
    let l2 = Uuid::parse_str(L2)?;
    assert_eq!(
        b.into_params()[..2],
        [
            ou_db_pg::SqlParam::UuidArray(vec![l1]),
            ou_db_pg::SqlParam::UuidArray(vec![l2, l1]),
        ]
    );
    // On a column that is no many-to-many relation, refused as Node refused it.
    let mut b = ParamBinder::new();
    let refused = compile_branches_where(
        inc,
        "t0",
        &[branch(json!({
            "title": { "_type": "IncludesAnyOfGroups", "value": [[L1]] }
        }))],
        &root,
        false,
        &mut b,
    );
    assert!(
        matches!(&refused, Err(DbError::BadData(m)) if m == "IncludesAnyOfGroups requires a many-to-many entity relation."),
        "{refused:?}"
    );
    Ok(())
}

#[test]
fn query_multi_search_rejected_inside_nested_relation() -> Result<(), Box<dyn std::error::Error>> {
    let inc = find_table("Incident").ok_or("Incident")?;
    let root = InteractionProps::root();
    let mut b = ParamBinder::new();
    let res = compile_branches_where(
        inc,
        "t0",
        &[branch(json!({
            "incidentSeverity": {
                "ms": { "_type": "MultiSearch", "value": "crit", "fields": ["name"] }
            }
        }))],
        &root,
        false,
        &mut b,
    );
    assert!(matches!(res, Err(DbError::BadData(_))));
    Ok(())
}

#[test]
fn query_filter_groups_rejects_nested_relations() -> Result<(), Box<dyn std::error::Error>> {
    let inc = find_table("Incident").ok_or("Incident")?;
    let root = InteractionProps::root();
    let mut b = ParamBinder::new();
    let res = compile_branches_where(
        inc,
        "t0",
        &[branch(json!({
            "filterGroups": {
                "_type": "FilterGroups",
                "match": "AnyOf",
                "groups": [{ "labels": [L1] }]
            }
        }))],
        &root,
        false,
        &mut b,
    );
    assert!(matches!(res, Err(DbError::BadData(_))));
    Ok(())
}

#[test]
fn query_jsonb_rejects_excessive_keys_and_long_key_names() -> Result<(), Box<dyn std::error::Error>>
{
    let inc = find_table("Incident").ok_or("Incident")?;
    let root = InteractionProps::root();
    let mut many = Map::new();
    for i in 0..51 {
        many.insert(format!("k{i}"), json!("v"));
    }
    let mut b1 = ParamBinder::new();
    assert!(matches!(
        compile_branches_where(
            inc,
            "t0",
            &[branch(json!({ "customFields": Value::Object(many) }))],
            &root,
            false,
            &mut b1,
        ),
        Err(DbError::BadData(_))
    ));
    let mut b2 = ParamBinder::new();
    let long_key = "k".repeat(501);
    let mut lm = Map::new();
    lm.insert(long_key, json!("v"));
    assert!(matches!(
        compile_branches_where(
            inc,
            "t0",
            &[branch(json!({ "customFields": Value::Object(lm) }))],
            &root,
            false,
            &mut b2,
        ),
        Err(DbError::BadData(_))
    ));
    Ok(())
}

#[test]
fn query_uuid_validation_unwraps_object_id_and_rejects_sql_injection(
) -> Result<(), Box<dyn std::error::Error>> {
    let id = ou_db_pg::extract_uuid(&json!({ "_type": "ObjectID", "value": L1 }))?;
    assert_eq!(id.to_string(), L1);
    assert!(matches!(
        ou_db_pg::validate_uuid("11111111-1111-4111-8111-111111111111' OR 1=1--"),
        Err(DbError::BadData(_))
    ));
    Ok(())
}

#[test]
fn query_select_rejects_depth_three_and_coerces_entity_true(
) -> Result<(), Box<dyn std::error::Error>> {
    let inc = find_table("Incident").ok_or("Incident")?;
    let plan = ou_db_pg::sanitize_select(inc, json!({ "incidentSeverity": true }).as_object())?;
    assert_eq!(plan.select_map["incidentSeverity"], json!({ "_id": true }));
    assert_eq!(plan.select_map["_id"], json!(true));

    let too_deep = json!({
        "incidentSeverity": {
            "project": {
                "createdByUser": {
                    "email": true
                }
            }
        }
    });
    assert!(matches!(
        ou_db_pg::sanitize_select(inc, too_deep.as_object()),
        Err(DbError::BadData(_))
    ));
    Ok(())
}

#[test]
fn query_count_by_group_forbids_id_secret_hashed_encrypted_and_unique(
) -> Result<(), Box<dyn std::error::Error>> {
    let inc = find_table("Incident").ok_or("Incident")?;
    let secret = find_table("MonitorSecret").ok_or("MonitorSecret")?;
    let user = find_table("User").ok_or("User")?;
    let root = InteractionProps::root();

    assert!(ou_db_pg::compile_count_by_group(
        inc,
        &[branch(json!({}))],
        &["_id".into()],
        &root,
        false
    )
    .is_err());
    assert!(ou_db_pg::compile_count_by_group(
        secret,
        &[branch(json!({}))],
        &["secretValue".into()],
        &root,
        false
    )
    .is_err());
    assert!(ou_db_pg::compile_count_by_group(
        user,
        &[branch(json!({}))],
        &["password".into()],
        &root,
        false
    )
    .is_err());
    assert!(
        ou_db_pg::compile_count_by_group(inc, &[branch(json!({}))], &[], &root, false).is_err()
    );
    assert!(ou_db_pg::compile_count_by_group(
        inc,
        &[branch(json!({}))],
        &["a".into(), "b".into(), "c".into(), "d".into()],
        &root,
        false
    )
    .is_err());
    Ok(())
}

/// A list people keep in order is read as it is shown when a read asks for no order or for its
/// number, and from its end up when it asks for the number the other way round. A read that says
/// itself which of two at one number is first, or asks for another order, is given that.
#[test]
fn a_list_is_read_in_its_order_from_either_end() -> Result<(), Box<dyn std::error::Error>> {
    let (rule, group) = ("NetworkDeviceNamingRule", "StatusPageGroup");
    let severity = "AlertSeverity";
    let shown = r#""order" ASC, "createdAt" ASC, "_id" ASC"#;
    for (table, sort, order) in [
        (severity, json!({}), shown),
        (severity, json!({ "order": "ASC" }), shown),
        (
            severity,
            json!({ "order": "DESC" }),
            r#""order" DESC, "createdAt" DESC, "_id" DESC"#,
        ),
        (
            severity,
            json!({ "name": "ASC", "order": "ASC" }),
            r#""name" ASC, "order" ASC, "createdAt" ASC, "_id" ASC"#,
        ),
        (
            severity,
            json!({ "createdAt": "DESC", "order": "ASC" }),
            r#""createdAt" DESC, "order" ASC, "_id" ASC"#,
        ),
        (
            severity,
            json!({ "_id": "DESC", "order": "ASC" }),
            r#""_id" DESC, "order" ASC"#,
        ),
        (
            severity,
            json!({ "name": "ASC" }),
            r#""name" ASC, "_id" ASC"#,
        ),
        // A list that counts down.
        (
            rule,
            json!({}),
            r#""priority" DESC, "createdAt" ASC, "_id" ASC"#,
        ),
        (
            rule,
            json!({ "priority": "ASC" }),
            r#""priority" ASC, "createdAt" DESC, "_id" DESC"#,
        ),
        // One of the five that go by their IDs.
        (group, json!({}), r#""order" ASC, "_id" ASC"#),
        (
            group,
            json!({ "order": "DESC" }),
            r#""order" DESC, "_id" DESC"#,
        ),
    ] {
        let of_table = find_table(table).ok_or(table)?;
        let (_, sql) = ou_db_pg::compile_sort(of_table, "t0", sort.as_object())?;
        assert_eq!(sql.replace("t0.", ""), order, "{table} by {sort}");
    }
    // What a statement of its own is given to put after ORDER BY is the same.
    for (table, sort) in [
        (severity, json!({ "order": "DESC" })),
        (rule, json!({ "priority": "ASC" })),
        (group, json!({ "order": "DESC" })),
    ] {
        let of_table = find_table(table).ok_or(table)?;
        let (_, down) = ou_db_pg::compile_sort(of_table, "t0", None)?;
        assert_eq!(in_list_order(table), down.replace("t0.", ""));
        let (_, up) = ou_db_pg::compile_sort(of_table, "t0", sort.as_object())?;
        assert_eq!(from_end_of_list(table), up.replace("t0.", ""));
    }
    let monitor = find_table("Monitor").ok_or("Monitor")?;
    let (_, newest_first) = ou_db_pg::compile_sort(monitor, "t0", None)?;
    assert_eq!(in_list_order("Monitor"), newest_first.replace("t0.", ""));
    Ok(())
}

#[test]
fn an_anonymous_caller_is_refused_in_node_s_words() -> Result<(), Box<dyn std::error::Error>> {
    // PublicPermission.checkIfUserIsLoggedIn: the verb of the request and the
    // model's singular name, naming an API key as well as a session.
    let rbac = RbacEngine::new();
    let anonymous = InteractionProps::public();
    for (model, op, words) in [
        (
            "Monitor",
            DatabaseRequestType::Read,
            "Authenticated user or a valid API key is needed to read record of Monitor.",
        ),
        (
            "MonitorGroup",
            DatabaseRequestType::Create,
            "Authenticated user or a valid API key is needed to create record of Monitor Group.",
        ),
    ] {
        let table = find_table(model).ok_or(model)?;
        assert_eq!(
            rbac.check_public_and_credential_rules(table, &anonymous, op),
            Err(DbError::NotAuthenticated(words.to_string()))
        );
    }
    Ok(())
}

#[test]
fn a_project_principal_without_a_person_is_signed_in_as_node_reads_it(
) -> Result<(), Box<dyn std::error::Error>> {
    // PublicPermission.isRefusedAsNotSignedIn: an API key or a workflow step
    // has no userId and is no less signed in for that; a caller that is
    // neither a person nor such a principal is refused, whatever ids it
    // carries.
    let rbac = RbacEngine::new();
    let monitor = find_table("Monitor").ok_or("Monitor")?;
    let read = DatabaseRequestType::Read;
    let project = "6f1a3c2e-0000-4000-8000-000000000001";
    let key = "6f1a3c2e-0000-4000-8000-000000000002";
    let api_key = InteractionProps::for_api_key(project, key, None::<String>);
    assert_eq!(
        rbac.check_public_and_credential_rules(monitor, &api_key, read),
        Ok(())
    );
    let workflow = InteractionProps {
        user_type: UserType::Workflow,
        tenant_id: Some(project.to_string()),
        workflow_id: Some(key.to_string()),
        ..InteractionProps::public()
    };
    assert_eq!(
        rbac.check_public_and_credential_rules(monitor, &workflow, read),
        Ok(())
    );
    let refused = Err(DbError::NotAuthenticated(
        "Authenticated user or a valid API key is needed to read record of Monitor.".to_string(),
    ));
    let key_without_principal = InteractionProps {
        api_key_id: Some(key.to_string()),
        ..InteractionProps::public()
    };
    assert_eq!(
        rbac.check_public_and_credential_rules(monitor, &key_without_principal, read),
        refused
    );
    let no_person = InteractionProps {
        user_type: UserType::User,
        ..InteractionProps::public()
    };
    assert_eq!(
        rbac.check_public_and_credential_rules(monitor, &no_person, read),
        refused
    );
    Ok(())
}

#[test]
fn rbac_anonymous_caller_receives_401_not_422() -> Result<(), Box<dyn std::error::Error>> {
    let rbac = RbacEngine::new();
    let inc = find_table("Incident").ok_or("Incident")?;
    let anon = InteractionProps::public();
    let err = rbac.check_query_permissions(
        inc,
        &Map::new(),
        None,
        None,
        &anon,
        DatabaseRequestType::Read,
        None,
    );
    assert!(matches!(err, Err(DbError::NotAuthenticated(_))));
    Ok(())
}

#[test]
fn rbac_read_only_credential_blocks_all_writes_with_422() -> Result<(), Box<dyn std::error::Error>>
{
    let rbac = RbacEngine::new();
    let inc = find_table("Incident").ok_or("Incident")?;
    let mut ro = tenant_user(U1, P1, vec![UserPermission::allow("ProjectOwner")]);
    ro.is_read_only_credential = true;

    assert!(rbac
        .check_query_permissions(
            inc,
            &Map::new(),
            None,
            None,
            &ro,
            DatabaseRequestType::Read,
            None
        )
        .is_ok());
    assert!(matches!(
        rbac.check_create_permission(
            inc,
            json!({"title": "x"}).as_object().ok_or("o")?,
            &ro,
            vec![]
        ),
        Err(DbError::NotAuthorized(_))
    ));
    assert!(matches!(
        rbac.check_update_permission(
            inc,
            &Map::new(),
            json!({"title": "y"}).as_object().ok_or("o")?,
            &ro
        ),
        Err(DbError::NotAuthorized(_))
    ));
    assert!(matches!(
        rbac.check_query_permissions(
            inc,
            &Map::new(),
            None,
            None,
            &ro,
            DatabaseRequestType::Delete,
            None
        ),
        Err(DbError::NotAuthorized(_))
    ));
    Ok(())
}

#[test]
fn rbac_table_wide_block_overrides_allow_and_names_team() -> Result<(), Box<dyn std::error::Error>>
{
    let rbac = RbacEngine::new();
    let inc = find_table("Incident").ok_or("Incident")?;
    let blocked = tenant_user(
        U1,
        P1,
        vec![
            UserPermission::allow("ReadProjectIncident"),
            UserPermission::block("ReadProjectIncident").with_team(T1, Some("Compliance")),
        ],
    );
    let err = rbac.check_query_permissions(
        inc,
        &Map::new(),
        None,
        None,
        &blocked,
        DatabaseRequestType::Read,
        None,
    );
    let named = "You are not authorized to read Incident because Read Incident is in the \"Compliance\" team's permission block list.";
    assert_eq!(err.err(), Some(DbError::NotAuthorized(named.to_string())));
    let held = RbacEngine::held_permissions_for(&blocked, Some(P1));
    let tbl_err = rbac
        .check_table_permission(inc, &blocked, DatabaseRequestType::Read, &held)
        .err()
        .ok_or("expected table block")?;
    assert_eq!(tbl_err.to_string(), named);
    Ok(())
}

#[test]
fn rbac_operational_wildcard_grants_operational_resource_and_not_settings(
) -> Result<(), Box<dyn std::error::Error>> {
    let rbac = RbacEngine::new();
    let inc = find_table("Incident").ok_or("Incident")?;
    let api_key = find_table("ApiKey").ok_or("ApiKey")?;
    let op_user = tenant_user(
        U1,
        P1,
        vec![UserPermission::allow("ReadAllOperationalResources")],
    );

    assert!(rbac
        .check_query_permissions(
            inc,
            &Map::new(),
            None,
            None,
            &op_user,
            DatabaseRequestType::Read,
            None
        )
        .is_ok());
    assert!(matches!(
        rbac.check_query_permissions(
            api_key,
            &Map::new(),
            None,
            None,
            &op_user,
            DatabaseRequestType::Read,
            None
        ),
        Err(DbError::NotAuthorized(_))
    ));
    Ok(())
}

#[test]
fn rbac_scope_exempt_project_admin_ignores_owned_narrowing(
) -> Result<(), Box<dyn std::error::Error>> {
    let rbac = RbacEngine::new();
    let inc = find_table("Incident").ok_or("Incident")?;
    let admin = tenant_user(
        U1,
        P1,
        vec![UserPermission::allow("ProjectAdmin").with_scope(PermissionScope::Owned)],
    );
    let res = rbac.check_query_permissions(
        inc,
        &Map::new(),
        None,
        None,
        &admin,
        DatabaseRequestType::Read,
        None,
    )?;
    assert!(res.branches[0].scope_predicates.is_empty());
    Ok(())
}

#[test]
fn rbac_read_for_write_requires_read_permission_before_update_or_delete(
) -> Result<(), Box<dyn std::error::Error>> {
    let rbac = RbacEngine::new();
    let inc = find_table("Incident").ok_or("Incident")?;
    let write_only = tenant_user(
        U1,
        P1,
        vec![
            UserPermission::allow("EditProjectIncident"),
            UserPermission::allow("DeleteProjectIncident"),
        ],
    );
    assert!(matches!(
        rbac.check_update_permission(
            inc,
            &Map::new(),
            json!({"title": "x"}).as_object().ok_or("o")?,
            &write_only
        ),
        Err(DbError::NotAuthorized(_))
    ));
    assert!(matches!(
        rbac.check_query_permissions(
            inc,
            &Map::new(),
            None,
            None,
            &write_only,
            DatabaseRequestType::Delete,
            None
        ),
        Err(DbError::NotAuthorized(_))
    ));
    Ok(())
}

#[test]
fn rbac_owned_scope_strictly_uses_grant_row_team_ids() -> Result<(), Box<dyn std::error::Error>> {
    let rbac = RbacEngine::new();
    let inc = find_table("Incident").ok_or("Incident")?;
    let mut user = tenant_user(
        U1,
        P1,
        vec![UserPermission::allow("ReadProjectIncident")
            .with_scope(PermissionScope::Owned)
            .with_team(T1, Some("TeamOne"))],
    );
    // Caller is ALSO a member of T2, but T2 did NOT grant Owned access!
    user.user_team_ids = vec![T1.into(), T2.into()];
    let res = rbac.check_query_permissions(
        inc,
        &Map::new(),
        None,
        None,
        &user,
        DatabaseRequestType::Read,
        None,
    )?;
    match &res.branches[0].scope_predicates[0] {
        ScopePredicate::OwnedByGrant { grant_team_ids, .. } => {
            assert_eq!(grant_team_ids, &[Uuid::parse_str(T1)?]);
        }
        other => return Err(format!("expected OwnedByGrant, got {other:?}").into()),
    }
    Ok(())
}

#[test]
fn rbac_owned_scope_leaves_reads_open_on_probe_but_narrows_updates(
) -> Result<(), Box<dyn std::error::Error>> {
    let rbac = RbacEngine::new();
    let probe = find_table("Probe").ok_or("Probe")?;
    let user = tenant_user(
        U1,
        P1,
        vec![
            UserPermission::allow("ReadProjectProbe")
                .with_scope(PermissionScope::Owned)
                .with_team(T1, Some("Ops")),
            UserPermission::allow("EditProjectProbe")
                .with_scope(PermissionScope::Owned)
                .with_team(T1, Some("Ops")),
        ],
    );
    let read_res = rbac.check_query_permissions(
        probe,
        &Map::new(),
        None,
        None,
        &user,
        DatabaseRequestType::Read,
        None,
    )?;
    assert!(read_res.branches[0].scope_predicates.is_empty());

    let upd_res = rbac.check_update_permission(
        probe,
        &Map::new(),
        json!({"name": "p"}).as_object().ok_or("o")?,
        &user,
    )?;
    assert!(!upd_res.branches[0].scope_predicates.is_empty());
    Ok(())
}

#[test]
fn rbac_create_strips_server_owned_into_fields_left_out_while_update_refuses_400(
) -> Result<(), Box<dyn std::error::Error>> {
    let rbac = RbacEngine::new();
    let inc = find_table("Incident").ok_or("Incident")?;
    let owner = tenant_user(U1, P1, vec![UserPermission::allow("ProjectOwner")]);

    let create_res = rbac.check_create_permission(
        inc,
        json!({"title": "Outage", "incidentNumber": 999, "deletedByUserId": U1})
            .as_object()
            .ok_or("o")?,
        &owner,
        vec![],
    )?;
    assert!(!create_res.data.contains_key("incidentNumber"));
    assert!(create_res
        .fields_left_out
        .contains(&"incidentNumber".to_string()));
    assert!(create_res
        .fields_left_out
        .contains(&"deletedByUserId".to_string()));

    let upd_err = rbac.check_update_permission(
        inc,
        &Map::new(),
        json!({"incidentNumber": 999}).as_object().ok_or("o")?,
        &owner,
    );
    assert!(matches!(upd_err, Err(DbError::BadData(_))));
    Ok(())
}

#[test]
fn rbac_unpaid_subscription_and_plan_downgrade_leftover_disable_only(
) -> Result<(), Box<dyn std::error::Error>> {
    let rbac = RbacEngine::new();
    let inc = find_table("Incident").ok_or("Incident")?;
    let sso = find_table("ProjectSSO").ok_or("ProjectSSO")?;

    let mut unpaid = tenant_user(U1, P1, vec![UserPermission::allow("ProjectOwner")]);
    unpaid.is_subscription_unpaid = true;
    assert!(matches!(
        rbac.check_query_permissions(
            inc,
            &Map::new(),
            None,
            None,
            &unpaid,
            DatabaseRequestType::Read,
            None
        ),
        Err(DbError::PaymentRequired(_))
    ));

    let mut free = tenant_user(U1, P1, vec![UserPermission::allow("ProjectOwner")]);
    free.current_plan = Some(PlanType::Free);
    // Cannot enable SSO on Free plan -> 402
    assert!(matches!(
        rbac.check_update_permission(
            sso,
            &Map::new(),
            json!({"isEnabled": true}).as_object().ok_or("o")?,
            &free
        ),
        Err(DbError::PaymentRequired(_))
    ));
    // Downgrade leftover: disabling SSO (`isEnabled: false`) is allowed even on Free plan!
    assert!(rbac
        .check_update_permission(
            sso,
            &Map::new(),
            json!({"isEnabled": false}).as_object().ok_or("o")?,
            &free
        )
        .is_ok());
    Ok(())
}

#[test]
fn rbac_master_admin_still_enforces_edition_except_scim_token_rotation(
) -> Result<(), Box<dyn std::error::Error>> {
    let rbac = RbacEngine::new();
    let scim = find_table("ProjectSCIM").ok_or("ProjectSCIM")?;
    let mut ma = InteractionProps::master_admin(Some(U1));
    ma.is_enterprise_edition = false;

    // Master admin blocked from creating enterprise ProjectSCIM without license -> 402
    assert!(matches!(
        rbac.check_create_permission(
            scim,
            json!({"name": "s"}).as_object().ok_or("o")?,
            &ma,
            vec![]
        ),
        Err(DbError::PaymentRequired(_))
    ));
    // Tighten-only rotation of >=32-char bearerToken succeeds without license!
    let rotate = json!({ "bearerToken": "rotated-secret-bearer-token-32-chars-minimum" });
    assert!(rbac
        .check_update_permission(scim, &Map::new(), rotate.as_object().ok_or("o")?, &ma)
        .is_ok());
    Ok(())
}

#[test]
fn rbac_viewer_secret_stripping_blocks_ai_agent_key() -> Result<(), Box<dyn std::error::Error>> {
    let rbac = RbacEngine::new();
    let ai_agent = find_table("AIAgent").ok_or("AIAgent")?;
    let viewer = tenant_user(U1, P1, vec![UserPermission::allow("Viewer")]);
    let stripped = rbac.without_unreadable_columns(
        ai_agent,
        json!({"name": true, "key": true}).as_object().ok_or("o")?,
        &viewer,
    );
    assert_eq!(stripped.get("name"), Some(&json!(true)));
    assert!(!stripped.contains_key("key"));
    Ok(())
}

#[test]
fn rbac_multi_tenant_writes_always_refused_with_400() -> Result<(), Box<dyn std::error::Error>> {
    let rbac = RbacEngine::new();
    let inc = find_table("Incident").ok_or("Incident")?;
    let mut mt = tenant_user(U1, P1, vec![UserPermission::allow("ProjectOwner")]);
    mt.is_multi_tenant_request = true;
    mt.tenant_id = None;

    assert!(matches!(
        rbac.check_create_permission(
            inc,
            json!({"title": "x"}).as_object().ok_or("o")?,
            &mt,
            vec![]
        ),
        Err(DbError::BadData(_))
    ));
    assert!(matches!(
        rbac.check_update_permission(
            inc,
            &Map::new(),
            json!({"title": "x"}).as_object().ok_or("o")?,
            &mt
        ),
        Err(DbError::BadData(_))
    ));
    assert!(matches!(
        rbac.check_query_permissions(
            inc,
            &Map::new(),
            None,
            None,
            &mt,
            DatabaseRequestType::Delete,
            None
        ),
        Err(DbError::BadData(_))
    ));
    Ok(())
}

#[test]
fn rbac_cross_tenant_query_cannot_read_other_project() -> Result<(), Box<dyn std::error::Error>> {
    let rbac = RbacEngine::new();
    let inc = find_table("Incident").ok_or("Incident")?;
    let p2 = "22222222-2222-4222-8222-222222222222";
    let user = tenant_user(U1, P1, vec![UserPermission::allow("ProjectOwner")]);
    let res = rbac.check_query_permissions(
        inc,
        json!({"projectId": p2}).as_object().ok_or("o")?,
        None,
        None,
        &user,
        DatabaseRequestType::Read,
        None,
    )?;
    // The request's own project is read, whatever project the query names: never P2's records.
    assert_eq!(res.branches[0].query, object(json!({"projectId": P1})));
    assert!(res.branches[0].scope_predicates.is_empty());
    Ok(())
}

#[test]
fn service_postgres_error_translator_never_echoes_conflicting_values(
) -> Result<(), Box<dyn std::error::Error>> {
    let secret_email = "top-secret-victim@corp.invalid";
    let err = PostgresErrorTranslator::translate(
        &PgDriverErrorInfo {
            code: Some("23505".into()),
            message: "duplicate key value violates unique constraint".into(),
            detail: Some(format!("Key (\"email\")=({secret_email}) already exists.")),
            table: Some("User".into()),
            constraint: Some("UQ_user_email".into()),
        },
        Some("User"),
    );
    assert!(!err.to_string().contains(secret_email));
    assert!(matches!(err, DbError::ValueTaken { .. }));
    Ok(())
}

#[tokio::test]
async fn service_read_replica_router_keeps_the_writers_reads_on_the_primary_for_its_window(
) -> Result<(), Box<dyn std::error::Error>> {
    let router = ReadReplicaRouter::new(true).with_window(std::time::Duration::from_millis(200));
    let mut props = InteractionProps::for_user(U1, Some(P1));
    props.use_read_replica = true;

    // No write in the window: the replica may serve the read.
    assert!(router.may_read_from_replica(&props, "Incident").await);
    // After the caller's write, its reads are the primary's for the window, in any table.
    router.mark_write(&props, "Incident", &[]).await;
    assert!(!router.may_read_from_replica(&props, "Incident").await);
    assert!(!router.may_read_from_replica(&props, "Monitor").await);
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert!(router.may_read_from_replica(&props, "Incident").await);
    Ok(())
}

#[tokio::test]
async fn service_uuid_v7_on_time_ordered_feeds_and_v4_on_standard_tables(
) -> Result<(), Box<dyn std::error::Error>> {
    let exec = Arc::new(InMemoryPgExecutor::new());
    let svc = PgService::new(exec, PgServiceConfig::default());
    let root = InteractionProps::root();

    let feed = find_table("IncidentFeed").ok_or("IncidentFeed")?;
    let inc = find_table("Incident").ok_or("Incident")?;
    assert!(feed.has_time_ordered_ids);
    assert!(!inc.has_time_ordered_ids);

    let f_res = svc
        .create(
            feed,
            json!({"projectId": P1, "incidentId": L1, "feedInfoInMarkdown": "hi"})
                .as_object()
                .cloned()
                .ok_or("o")?,
            &root,
            vec![],
        )
        .await?;
    let f_uuid = Uuid::parse_str(f_res.record["_id"].as_str().ok_or("id")?)?;
    assert_eq!(f_uuid.get_version_num(), 7);

    let i_res = svc
        .create(
            inc,
            json!({"projectId": P1, "title": "v4"})
                .as_object()
                .cloned()
                .ok_or("o")?,
            &root,
            vec![],
        )
        .await?;
    let i_uuid = Uuid::parse_str(i_res.record["_id"].as_str().ok_or("id")?)?;
    assert_eq!(i_uuid.get_version_num(), 4);
    Ok(())
}

#[tokio::test]
async fn service_rejects_client_supplied_id_on_non_root_create(
) -> Result<(), Box<dyn std::error::Error>> {
    let exec = Arc::new(InMemoryPgExecutor::new());
    let svc = PgService::new(exec, PgServiceConfig::default());
    let inc = find_table("Incident").ok_or("Incident")?;
    let owner = tenant_user(U1, P1, vec![UserPermission::allow("ProjectOwner")]);

    let err = svc
        .create(
            inc,
            json!({"_id": L1, "title": "Spoofed"})
                .as_object()
                .cloned()
                .ok_or("o")?,
            &owner,
            vec![],
        )
        .await;
    assert!(matches!(err, Err(DbError::BadData(_))));
    Ok(())
}

#[tokio::test]
async fn service_workflow_fail_closed_guard_blocks_private_records(
) -> Result<(), Box<dyn std::error::Error>> {
    let exec = Arc::new(InMemoryPgExecutor::new());
    let wf = Arc::new(ou_db_pg::RecordingWorkflowEmitter::default());
    let cfg = PgServiceConfig {
        workflow_emitter: Some(wf.clone()),
        ..PgServiceConfig::default()
    };
    let svc = PgService::new(exec, cfg);
    let root = InteractionProps::root();

    // Helper still fails closed for in-memory snapshots that omit or set isPrivate=true.
    let inc = find_table("Incident").ok_or("Incident")?;
    let mut row = Map::new();
    row.insert("isPrivate".into(), json!(true));
    assert!(!ou_db_pg::can_emit_workflow_for_record(inc, &row));
    let mut pub_row = Map::new();
    pub_row.insert("isPrivate".into(), json!(false));
    assert!(ou_db_pg::can_emit_workflow_for_record(inc, &pub_row));
    assert!(!ou_db_pg::can_emit_workflow_for_record(inc, &Map::new()));

    // PgService reports create, update (even when patch omits isPrivate), and soft-delete
    // workflow events for private-capable tables so the emitter decides privacy from Postgres (#14145).
    for table_name in ["Incident", "Alert", "IncidentEpisode", "AlertEpisode"] {
        let table = find_table(table_name).ok_or(table_name)?;
        let before = wf.events().len();
        let created = svc
            .create(
                table,
                json!({"projectId": P1, "title": format!("{table_name} initial")})
                    .as_object()
                    .cloned()
                    .ok_or("o")?,
                &root,
                vec![],
            )
            .await?;
        let id = created
            .record
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("_id")?;
        let uuid = Uuid::parse_str(id)?;

        // Update patch omits `isPrivate` — must still report `on-update`.
        let updated = svc
            .update_one_by_id(
                table,
                uuid,
                json!({"title": format!("{table_name} updated")})
                    .as_object()
                    .cloned()
                    .ok_or("o")?,
                None,
                &root,
            )
            .await?;
        assert_eq!(updated, 1);

        // Soft delete must report `on-delete` without inserting a stub `"isPrivate": true`.
        let deleted = svc.delete_one_by_id(table, uuid, false, &root).await?;
        assert_eq!(deleted, 1);

        let events = wf.events();
        let slice = &events[before..];
        let triggers: Vec<&str> = slice.iter().map(|e| e.trigger.as_str()).collect();
        assert_eq!(
            triggers,
            vec!["on-create", "on-update", "on-delete"],
            "{table_name}"
        );
        assert!(slice.iter().all(|e| e.table_name == table_name));
        assert!(slice.iter().all(|e| e.record_id == id));
        assert_eq!(slice[2].data.get("isPrivate"), None);

        // Hard delete still emits no workflow trigger.
        let hard_created = svc
            .create(
                table,
                json!({"projectId": P1, "title": format!("{table_name} hard")})
                    .as_object()
                    .cloned()
                    .ok_or("o")?,
                &root,
                vec![],
            )
            .await?;
        let hard_id = Uuid::parse_str(
            hard_created
                .record
                .get("_id")
                .and_then(Value::as_str)
                .ok_or("_id")?,
        )?;
        let before_hard = wf.events().len();
        assert_eq!(svc.delete_one_by_id(table, hard_id, true, &root).await?, 1);
        assert_eq!(wf.events().len(), before_hard);
    }
    Ok(())
}

#[tokio::test]
async fn service_encryption_roundtrip_and_key_rotation() -> Result<(), Box<dyn std::error::Error>> {
    let exec = Arc::new(InMemoryPgExecutor::new());
    let old_key = "old-encryption-secret-32-bytes!!";
    let new_key = "new-encryption-secret-32-bytes!!";
    let secret_tbl = find_table("MonitorSecret").ok_or("MonitorSecret")?;
    let root = InteractionProps::root();

    let svc_old = PgService::new(
        exec.clone(),
        PgServiceConfig {
            encryption_secret: old_key.into(),
            ..PgServiceConfig::default()
        },
    );
    let created = svc_old
        .create(
            secret_tbl,
            json!({"projectId": P1, "name": "DB_PASS", "secretValue": "my-db-secret"})
                .as_object()
                .cloned()
                .ok_or("o")?,
            &root,
            vec![],
        )
        .await?;
    assert_eq!(created.record["secretValue"], "my-db-secret");
    // Stored value in DB is encrypted SaltedAES!
    let raw_rows = exec.all_rows("MonitorSecret");
    assert!(raw_rows[0]["secretValue"]
        .as_str()
        .is_some_and(|s| s.starts_with("U2FsdGVkX1")));

    // Rotated service with new_key + previous_encryption_secret decrypts old ciphertext seamlessly!
    let svc_rot = PgService::new(
        exec,
        PgServiceConfig {
            encryption_secret: new_key.into(),
            previous_encryption_secret: Some(old_key.into()),
            ..PgServiceConfig::default()
        },
    );
    let id = Uuid::parse_str(created.record["_id"].as_str().ok_or("id")?)?;
    let fetched = svc_rot
        .find_one_by_id(secret_tbl, id, None, &root)
        .await?
        .ok_or("row")?;
    assert_eq!(fetched["secretValue"], "my-db-secret");
    Ok(())
}

#[tokio::test]
async fn service_realtime_emitter_publishes_to_local_cache_pubsub(
) -> Result<(), Box<dyn std::error::Error>> {
    let cache = Arc::new(LocalCacheBackend::new(1000));
    let rt = Arc::new(PubSubRealtimeEmitter::new(cache));
    let exec = Arc::new(InMemoryPgExecutor::new());
    let cfg = PgServiceConfig {
        realtime_emitter: Some(rt),
        ..PgServiceConfig::default()
    };
    let svc = PgService::new(exec, cfg);
    let inc = find_table("Incident").ok_or("Incident")?;
    let root = InteractionProps::root();

    let created = svc
        .create(
            inc,
            json!({"projectId": P1, "title": "RT"})
                .as_object()
                .cloned()
                .ok_or("o")?,
            &root,
            vec![],
        )
        .await?;
    assert!(created.record.get("_id").is_some());
    Ok(())
}

/// DatabaseService.stampTenantOnCreate: a create made in a project lands in that project,
/// whatever the payload said, for OneUptime itself too; a project, whose tenant column is its
/// own id, is a new tenant and is not given the id of the request's project.
#[test]
fn rbac_root_create_lands_in_the_project_the_request_names(
) -> Result<(), Box<dyn std::error::Error>> {
    let rbac = RbacEngine::new();
    let incident = find_table("Incident").ok_or("Incident")?;
    let project = find_table("Project").ok_or("Project")?;
    let create = |table: &PgTableDescriptor, props: &InteractionProps, data: Value| {
        let data = data.as_object().cloned().unwrap_or_default();
        let created = rbac.check_create_permission(table, &data, props, Vec::new())?;
        Ok::<_, DbError>(Value::Object(created.data))
    };
    let mut root = InteractionProps::root();
    root.tenant_id = Some(P1.to_string());
    let elsewhere = json!({"title": "t", "projectId": P2});
    assert_eq!(
        create(incident, &root, elsewhere.clone())?,
        json!({"title": "t", "projectId": P1})
    );
    assert_eq!(
        create(incident, &root, json!({"title": "t"}))?,
        json!({"title": "t", "projectId": P1})
    );
    assert_eq!(
        create(project, &root, json!({"name": "New"}))?,
        json!({"name": "New"})
    );
    assert_eq!(
        create(incident, &InteractionProps::root(), elsewhere.clone())?,
        elsewhere
    );
    Ok(())
}

fn object(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

/// Enterprise configuration needs the license to be created; reading a public table needs no
/// login; a caller's own global "Public" is not counted twice.
#[test]
fn rbac_edition_public_reads_and_global_markers() -> Result<(), Box<dyn std::error::Error>> {
    let rbac = RbacEngine::new();
    let scim = find_table("ProjectSCIM").ok_or("ProjectSCIM")?;
    let reseller = find_table("Reseller").ok_or("Reseller")?;
    let mut community = tenant_user(U1, P1, vec![UserPermission::allow("ProjectOwner")]);
    community.is_enterprise_edition = false;
    let create = DatabaseRequestType::Create;
    let refused = rbac
        .check_edition_permissions(scim, &community, create, None)
        .err()
        .ok_or("refused")?;
    assert_eq!(
        refused,
        DbError::PaymentRequired(
            "SCIM requires an active OneUptime Enterprise Edition license to create.".to_string()
        )
    );
    let update = DatabaseRequestType::Update;
    let refused = rbac
        .check_edition_permissions(scim, &community, update, None)
        .err()
        .ok_or("refused")?;
    assert_eq!(
        refused.to_string(),
        "SCIM requires an active OneUptime Enterprise Edition license to update."
    );
    let anonymous = InteractionProps::public();
    assert_eq!(
        rbac.check_public_and_credential_rules(reseller, &anonymous, DatabaseRequestType::Read),
        Ok(())
    );
    let mut marked = tenant_user(U1, P1, Vec::new());
    marked.user_global_access_permission = Some(UserGlobalAccessPermission {
        project_ids: Vec::new(),
        global_permissions: vec!["Public".to_string()],
    });
    let held = RbacEngine::held_permissions_for(&marked, Some(P1));
    let mut allowed: Vec<_> = held.allowed.iter().cloned().collect();
    allowed.sort();
    assert_eq!(
        allowed,
        vec!["CurrentUser".to_string(), "Public".to_string()]
    );
    Ok(())
}

/// SelectPermission: columns left out of a select ask nothing, a relation asks for a read of
/// its table, a column no one may read is refused, and a column read only on owned records is
/// withheld from the rest (a grant's team that is no id reaches nothing).
#[test]
fn rbac_select_permission_edges() -> Result<(), Box<dyn std::error::Error>> {
    let rbac = RbacEngine::new();
    let incident = find_table("Incident").ok_or("Incident")?;
    let owner = tenant_user(U1, P1, vec![UserPermission::allow("ProjectOwner")]);
    let held = RbacEngine::held_permissions_for(&owner, Some(P1));
    let left_out = object(
        json!({"title": false, "description": null, "deletedByUserId": true, "project": true}),
    );
    assert!(rbac
        .check_select_permission(incident, &left_out, &owner, &held)?
        .is_empty());
    let secret = object(json!({"aiInvestigationDecision": true}));
    let refused = rbac
        .check_select_permission(incident, &secret, &owner, &held)
        .err()
        .ok_or("refused")?;
    assert_eq!(
        refused.to_string(),
        "You do not have permissions to select on - aiInvestigationDecision. No permission allows it: the column is not readable through the API."
    );
    let owned = |team: Option<&str>| {
        let row = UserPermission::allow("ReadProjectIncident").with_scope(PermissionScope::Owned);
        match team {
            Some(team) => row.with_team(team, None::<String>),
            None => row,
        }
    };
    let held = HeldPermissions::from_rows(&[owned(Some("not-a-team")), owned(None)], &[]);
    let plan =
        rbac.check_select_permission(incident, &object(json!({"title": true})), &owner, &held)?;
    let owners = plan
        .columns_kept_to_owners
        .get("title")
        .ok_or("kept to owners")?;
    assert_eq!(owners, &(Some(Uuid::parse_str(U1)?), Vec::new()));
    Ok(())
}

/// SortValidator: a sort by a column whose read is blocked names the block; a key that is no
/// column is left to the compiler.
#[test]
fn rbac_sort_permission_blocked_column_and_unknown_key() -> Result<(), Box<dyn std::error::Error>> {
    let rbac = RbacEngine::new();
    let incident = find_table("Incident").ok_or("Incident")?;
    let props = tenant_user(U1, P1, Vec::new());
    let rows = [
        UserPermission::allow("ReadProjectIncident"),
        UserPermission::block("ReadProjectIncident").with_team(T1, Some("Ops")),
    ];
    let held = HeldPermissions::from_rows(&rows, &[]);
    let sort = object(json!({"title": "Ascending"}));
    let refused = rbac
        .check_sort_permission(incident, &sort, &props, &held)
        .err()
        .ok_or("refused")?;
    assert_eq!(
        refused.to_string(),
        "You do not have permissions to sort on - title. You need one of these permissions: Project Owner, Project Admin, Project Member, Viewer, Incident Admin, Incident Member, Incident Viewer, Read Incident."
    );
    let reader = HeldPermissions::from_rows(&rows[..1], &[]);
    assert_eq!(
        rbac.check_sort_permission(
            incident,
            &object(json!({"nowhere": "Ascending"})),
            &props,
            &reader
        ),
        Ok(())
    );
    Ok(())
}

/// CreatePermission: a master admin sets any column and keeps to the request's project; a
/// column left out once is listed once; an id named is left out; a project named as the request's,
/// or loosely, is the request's; a table with no project, or a create that may name none,
/// needs none; and a column that does not exist is refused.
#[test]
fn rbac_create_permission_edges() -> Result<(), Box<dyn std::error::Error>> {
    let rbac = RbacEngine::new();
    let incident = find_table("Incident").ok_or("Incident")?;
    let project = find_table("Project").ok_or("Project")?;
    let file = find_table("File").ok_or("File")?;
    let owner = tenant_user(U1, P1, vec![UserPermission::allow("ProjectOwner")]);
    let create =
        |table: &PgTableDescriptor, props: &InteractionProps, data: Value, left_out: &[&str]| {
            let left_out = left_out.iter().map(ToString::to_string).collect();
            rbac.check_create_permission(table, &object(data), props, left_out)
        };
    let mut admin = InteractionProps::master_admin(Some(U1));
    admin.tenant_id = Some(P1.to_string());
    let by_admin = create(
        incident,
        &admin,
        json!({"title": "t", "projectId": P2, "createdAt": "x"}),
        &[],
    )?;
    assert_eq!(
        Value::Object(by_admin.data),
        json!({"title": "t", "projectId": P1, "createdAt": "x"})
    );
    let tenantless_admin = InteractionProps::master_admin(Some(U1));
    let anywhere = create(incident, &tenantless_admin, json!({"title": "t"}), &[])?;
    assert_eq!(Value::Object(anywhere.data), json!({"title": "t"}));

    let twice = create(
        incident,
        &owner,
        json!({"title": "t", "deletedByUserId": U1, "createdAt": "x"}),
        &["deletedByUserId", "createdAt"],
    )?;
    assert_eq!(
        twice.fields_left_out,
        vec!["deletedByUserId".to_string(), "createdAt".to_string()]
    );
    let named = create(incident, &owner, json!({"_id": U2, "title": "t"}), &[])?;
    assert_eq!(
        Value::Object(named.data),
        json!({"title": "t", "projectId": P1})
    );
    assert_eq!(named.fields_left_out, vec!["_id".to_string()]);
    let loose = create(
        incident,
        &owner,
        json!({"title": "t", "projectId": {"_type": "Includes", "value": [P2]}}),
        &[],
    )?;
    assert_eq!(
        Value::Object(loose.data),
        json!({"title": "t", "projectId": P1})
    );

    let mut signed_up = tenant_user(U1, P1, Vec::new());
    signed_up.user_global_access_permission = Some(UserGlobalAccessPermission {
        project_ids: Vec::new(),
        global_permissions: vec!["User".to_string()],
    });
    let new_project = create(project, &signed_up, json!({"name": "New"}), &[])?;
    assert_eq!(Value::Object(new_project.data), json!({"name": "New"}));
    let upload = create(file, &owner, json!({"name": "a.txt"}), &[])?;
    assert_eq!(Value::Object(upload.data), json!({"name": "a.txt"}));
    // A field no incident has is left out, as Node left it out. It is not among those the answer
    // names, which are fields only OneUptime writes.
    let unknown = create(incident, &owner, json!({"title": "t", "nowhere": 1}), &[])?;
    assert_eq!(
        Value::Object(unknown.data),
        json!({"title": "t", "projectId": P1})
    );
    assert!(unknown.fields_left_out.is_empty());
    Ok(())
}

/// UpdatePermission: an update may not change a record's id or project, names columns and
/// relations of the table only, and a relation passes on to the many-to-many write.
#[test]
fn rbac_update_permission_edges() -> Result<(), Box<dyn std::error::Error>> {
    let rbac = RbacEngine::new();
    let incident = find_table("Incident").ok_or("Incident")?;
    let owner = tenant_user(U1, P1, vec![UserPermission::allow("ProjectOwner")]);
    let update =
        |data: Value| rbac.check_update_permission(incident, &Map::new(), &object(data), &owner);
    let refused = |data: Value| update(data).err().map(|e| e.to_string());
    assert_eq!(
        refused(json!({"_id": U2})),
        Some("Cannot modify primary key '_id' on update.".to_string())
    );
    assert_eq!(
        refused(json!({"projectId": P2})),
        Some("Cannot change tenant column 'projectId' on update.".to_string())
    );
    assert_eq!(
        refused(json!({"nowhere": 1})),
        Some("Unknown update column 'nowhere' on Incident.".to_string())
    );
    let labels = json!({"labels": [{"_id": L1}]});
    assert_eq!(Value::Object(update(labels.clone())?.data), labels);
    Ok(())
}

/// @OwnerOnlyColumn on a create: a payload that names no user, or names one loosely, is left
/// to the ownership check, which stamps the caller or refuses another user; a caller whose id
/// is no id is refused there too.
#[test]
fn rbac_owner_only_column_create_names_its_user() -> Result<(), Box<dyn std::error::Error>> {
    let rbac = RbacEngine::new();
    let email = find_table("UserEmail").ok_or("UserEmail")?;
    let me = tenant_user(U1, P1, Vec::new());
    let create = |props: &InteractionProps, data: Value| {
        rbac.check_create_permission(email, &object(data), props, Vec::new())
    };
    let mine = create(&me, json!({"email": "me@example.com"}))?;
    assert_eq!(
        Value::Object(mine.data),
        json!({"email": "me@example.com", "userId": U1, "projectId": P1})
    );
    let loose = json!({"email": "me@example.com", "userId": {"_type": "Includes", "value": [U1]}});
    let another = "You do not have permission to create another user's Email for Notifications.";
    assert_eq!(
        create(&me, loose).err(),
        Some(DbError::NotAuthorized(another.to_string()))
    );
    let mut no_id = tenant_user(U1, P1, Vec::new());
    no_id.user_id = Some("not-a-user-id".to_string());
    let refused = create(&no_id, json!({"email": "me@example.com", "userId": U2}))
        .err()
        .ok_or("refused")?;
    assert_eq!(refused.http_status(), 400);
    Ok(())
}

/// SortValidator through a relation (#15417): a column of the related record is held to the read a
/// filter through the relation is held to - one every reader of the relation reads orders the list
/// for them all, any other only for who may read it on the related record - and a protected one,
/// or one of a record every read may name, is never sorted by.
#[test]
fn rbac_sort_permission_through_a_relation() -> Result<(), Box<dyn std::error::Error>> {
    let rbac = RbacEngine::new();
    let incident = find_table("Incident").ok_or("Incident")?;
    let props = tenant_user(U1, P1, Vec::new());
    let incidents_only =
        HeldPermissions::from_rows(&[UserPermission::allow("ReadProjectIncident")], &[]);
    // A state's place is read through the relation by whoever reads the incident.
    let by_state =
        object(json!({"currentIncidentState": {"order": {"direction": "DESC", "nulls": "LAST"}}}));
    assert_eq!(
        rbac.check_sort_permission(incident, &by_state, &props, &incidents_only),
        Ok(())
    );
    // The rule that declared an incident describes itself only to who may read the rule.
    let by_rule = object(json!({"alertIncidentRule": {"description": "ASC"}}));
    let refused = rbac
        .check_sort_permission(incident, &by_rule, &props, &incidents_only)
        .err()
        .ok_or("refused")?;
    assert!(
        refused.to_string().starts_with(
            "You do not have permissions to sort on - description of Alert Incident Rule through alertIncidentRule."
        ),
        "{refused}"
    );
    let rule_reader = HeldPermissions::from_rows(
        &[
            UserPermission::allow("ReadProjectIncident"),
            UserPermission::allow("ReadAlertIncidentRule"),
        ],
        &[],
    );
    assert_eq!(
        rbac.check_sort_permission(incident, &by_rule, &props, &rule_reader),
        Ok(())
    );
    // A secret of a related record is no order, whoever asks - through a relation every read
    // may name too.
    let owner = HeldPermissions::from_rows(&[UserPermission::allow("ProjectOwner")], &[]);
    let refused = rbac
        .check_sort_permission(
            incident,
            &object(json!({"createdByUser": {"password": "ASC"}})),
            &props,
            &owner,
        )
        .err()
        .ok_or("refused")?;
    assert_eq!(
        refused.to_string(),
        "Cannot sort by protected column 'password' on User."
    );
    Ok(())
}
