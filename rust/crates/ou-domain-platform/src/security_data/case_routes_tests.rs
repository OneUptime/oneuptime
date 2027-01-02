use super::*;
use crate::pg_store::PgPlatformStore;
use crate::security_case_ai_response::AiActionError;
use crate::state::{
    CallerPrincipal, CredentialKind, InMemoryDataSourceExecutor, InMemoryOAuthProvider,
    PlatformConfig, PlatformDomainState, PlatformStore, SecurityCaseRecord,
};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::IntoResponse;
use ou_db_pg::testing::fresh_pool;
use ou_db_pg::{InteractionProps, UserPermission, UserTenantAccessPermission};
use ou_wire::ExceptionCode;
use std::collections::{BTreeMap, HashSet};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

fn build_headers(
    project_id: Uuid,
    user_id: Uuid,
    perms: Vec<UserPermission>,
    is_master_admin: bool,
) -> RequestHeaders {
    let project_str = project_id.to_string();
    let mut props = InteractionProps::for_user(user_id.to_string(), Some(&project_str));
    props.user_tenant_access_permission.insert(
        project_str.to_ascii_lowercase(),
        UserTenantAccessPermission {
            permissions: perms.clone(),
            is_sso_sign_in_awaited: false,
        },
    );
    let perm_names: HashSet<String> = perms.iter().map(|p| p.permission.clone()).collect();
    let project_wide: HashSet<String> = perms
        .iter()
        .filter(|p| p.label_ids.is_empty())
        .map(|p| p.permission.clone())
        .collect();
    let principal = CallerPrincipal {
        kind: CredentialKind::HumanSession,
        user_id: Some(user_id.to_string()),
        user_name: Some("Tester".to_string()),
        project_id: Some(project_str.clone()),
        permissions: perm_names,
        project_wide_permissions: project_wide,
        blocked_permissions: HashSet::new(),
        label_blocked_permissions: HashSet::new(),
        is_project_member: true,
        is_master_admin,
        is_read_only: false,
    };
    let mut hdrs = HeaderMap::new();
    if let Ok(v) = HeaderValue::from_str(&project_str) {
        hdrs.insert("tenantid", v);
    }
    RequestHeaders::for_test(hdrs, Some(principal), props)
}

fn pg_state(pool: &PgPool) -> Arc<PlatformDomainState> {
    let config = PlatformConfig::default();
    let store = PgPlatformStore::new(pool.clone(), &config);
    Arc::new(PlatformDomainState::with_components(
        config,
        Arc::new(store) as Arc<dyn PlatformStore>,
        Arc::new(InMemoryDataSourceExecutor::default()),
        Arc::new(InMemoryOAuthProvider),
    ))
}

#[test]
fn policy_id_parser_and_error_mappers_cover_all_variants() {
    assert_eq!(parse_optional_policy_ids(&json!({})).ok(), Some(Vec::new()));
    assert_eq!(
        parse_optional_policy_ids(&json!({ "onCallDutyPolicies": null })).ok(),
        Some(Vec::new())
    );
    assert!(matches!(
        parse_optional_policy_ids(&json!({ "onCallDutyPolicies": "not-array" })),
        Err(PlatformError::BadData(_))
    ));
    assert!(matches!(
        parse_optional_policy_ids(&json!({ "onCallDutyPolicies": ["bad-uuid"] })),
        Err(PlatformError::BadData(_))
    ));
    let id = Uuid::new_v4();
    assert_eq!(
        parse_optional_policy_ids(&json!({ "onCallDutyPolicies": [id.to_string()] })).ok(),
        Some(vec![id])
    );

    assert!(matches!(
        map_declare_incident_error(DeclareIncidentError::BadData("b".into())),
        PlatformError::BadData(_)
    ));
    assert!(matches!(
        map_declare_incident_error(DeclareIncidentError::NotAuthorized("n".into())),
        PlatformError::NotAuthorized(_)
    ));
    assert!(matches!(
        map_declare_incident_error(DeclareIncidentError::Internal("i".into())),
        PlatformError::Internal(_)
    ));
    assert!(matches!(
        map_declare_incident_error(DeclareIncidentError::Failed(
            ExceptionCode::QueryTimeoutException,
            "t".into()
        )),
        PlatformError::Refused {
            code: ExceptionCode::QueryTimeoutException,
            ..
        }
    ));

    assert!(matches!(
        map_ai_action_error(AiActionError::NotFound("nf".into())),
        PlatformError::NotFound(_)
    ));
    assert!(matches!(
        map_ai_action_error(AiActionError::BadData("bd".into())),
        PlatformError::BadData(_)
    ));
    assert!(matches!(
        map_ai_action_error(AiActionError::NotAuthorized("na".into())),
        PlatformError::NotAuthorized(_)
    ));
    assert!(matches!(
        map_ai_action_error(AiActionError::Internal("in".into())),
        PlatformError::Internal(_)
    ));
}

#[tokio::test]
async fn declare_incident_evidence_file_and_ai_decision_edge_branches_pg_and_inmem() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let state = pg_state(&pool);

    let project_id = Uuid::new_v4();
    let other_project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    for (pid, name, slug) in [
        (
            project_id,
            "Routes Test",
            format!("rt-{}", project_id.simple()),
        ),
        (
            other_project_id,
            "Other Project",
            format!("op-{}", other_project_id.simple()),
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "version", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, 1, NOW(), NOW())"#,
        )
        .bind(pid)
        .bind(name)
        .bind(slug)
        .execute(&pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug", "createdAt", "updatedAt")
           VALUES ($1, 1, 'owner@routes.test', 'Owner', $2, NOW(), NOW())"#,
    )
    .bind(user_id)
    .bind(format!("ow-{}", user_id.simple()))
    .execute(&pool)
    .await?;

    let owner_hdrs = || {
        build_headers(
            project_id,
            user_id,
            vec![UserPermission::allow("ProjectOwner")],
            false,
        )
    };

    // Seed statuses, priorities, severities (active + archived), SecurityCase, Label
    let status_id = Uuid::new_v4();
    let prio_id = Uuid::new_v4();
    let active_sev_id = Uuid::new_v4();
    let archived_sev_id = Uuid::new_v4();
    let inc_state_id = Uuid::new_v4();
    let case_id = Uuid::new_v4();
    let other_case_id = Uuid::new_v4();
    let label_prod = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "Label" ("_id", "projectId", "name", "slug", "color", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'Prod', $3, '#ff0000', 1, NOW(), NOW())"#,
    )
    .bind(label_prod)
    .bind(project_id)
    .bind(format!("lbl-{}", label_prod.simple()))
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "SecurityCaseStatus" ("_id", "version", "projectId", "name", "slug", "color", "isNewStatus", "order", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'New', $3, '#ef4444', TRUE, 1, NOW(), NOW())"#,
    )
    .bind(status_id)
    .bind(project_id)
    .bind(format!("st-{}", status_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "SecurityCasePriority" ("_id", "version", "projectId", "name", "slug", "color", "isHighPriority", "order", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'High', $3, '#ea580c', TRUE, 1, NOW(), NOW())"#,
    )
    .bind(prio_id)
    .bind(project_id)
    .bind(format!("pr-{}", prio_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", "projectId", "name", "slug", "color", "order", "isCreatedState", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'Investigating', $3, '#ef4444', 1, TRUE, 1, NOW(), NOW())"#,
    )
    .bind(inc_state_id)
    .bind(project_id)
    .bind(format!("is-{}", inc_state_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "projectId", "name", "slug", "color", "order", "isArchived", "version", "createdAt", "updatedAt")
           VALUES
           ($1, $3, 'SEV1', $4, '#dc2626', 1, FALSE, 1, NOW(), NOW()),
           ($2, $3, 'Old SEV', $5, '#6b7280', 2, TRUE, 1, NOW(), NOW())"#,
    )
    .bind(active_sev_id)
    .bind(archived_sev_id)
    .bind(project_id)
    .bind(format!("s1-{}", active_sev_id.simple()))
    .bind(format!("s2-{}", archived_sev_id.simple()))
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "SecurityCase" ("_id", "version", "projectId", "title", "securityCaseStatusId", "securityCasePriorityId", "createdAt", "updatedAt")
           VALUES
           ($1, 1, $3, 'Route Case', $5, $6, NOW(), NOW()),
           ($2, 1, $4, 'Other Project Case', $5, $6, NOW(), NOW())"#,
    )
    .bind(case_id)
    .bind(other_case_id)
    .bind(project_id)
    .bind(other_project_id)
    .bind(status_id)
    .bind(prio_id)
    .execute(&pool)
    .await?;
    sqlx::query(r#"INSERT INTO "SecurityCaseLabel" ("securityCaseId", "labelId") VALUES ($1, $2)"#)
        .bind(case_id)
        .bind(label_prod)
        .execute(&pool)
        .await?;

    // 1. declare_incident validation errors: non-existent severity, archived severity, wrong project case (404)
    let missing_sev = security_case_declare_incident(
        State(Arc::clone(&state)),
        owner_hdrs(),
        Path(case_id.to_string()),
        Some(Json(
            json!({ "incidentSeverityId": Uuid::new_v4().to_string() }),
        )),
    )
    .await;
    assert!(matches!(missing_sev, Err(PlatformError::BadData(_))));

    let archived_sev = security_case_declare_incident(
        State(Arc::clone(&state)),
        owner_hdrs(),
        Path(case_id.to_string()),
        Some(Json(
            json!({ "incidentSeverityId": archived_sev_id.to_string() }),
        )),
    )
    .await;
    assert!(matches!(archived_sev, Err(PlatformError::BadData(_))));

    // assert_case_updatable_by_caller: case in other project -> 404; readable-only caller -> 403
    let svc = dashboard_pg_service(&pool, &state);
    assert!(matches!(
        assert_case_updatable_by_caller(&svc, &owner_hdrs(), project_id, other_case_id).await,
        Err(PlatformError::NotFound(_))
    ));
    let viewer_hdrs = build_headers(
        project_id,
        user_id,
        vec![UserPermission::allow("SecurityViewer")],
        false,
    );
    assert!(matches!(
        assert_case_updatable_by_caller(&svc, &viewer_hdrs, project_id, case_id).await,
        Err(PlatformError::NotAuthorized(_))
    ));

    // 2. security_case_ai_response_decide on unreadable case (missing UUID) -> 404
    let decide_missing = security_case_ai_response_approve(
        State(Arc::clone(&state)),
        owner_hdrs(),
        Path((Uuid::new_v4().to_string(), Uuid::new_v4().to_string())),
    )
    .await;
    assert!(matches!(decide_missing, Err(PlatformError::NotFound(_))));

    // 3. security_case_evidence_file edge branches:
    //    - unauthorized caller -> 404
    //    - malformed UUID -> 404
    //    - non-File evidence kind -> 404
    //    - File evidence pointing to missing File row -> 404
    //    - File evidence with NULL file bytes -> 404
    //    - File evidence with empty File.name/fileType falling back to evidence.fileName/name/fileType -> 200!
    //    - File evidence whose parent SecurityCase is hidden by label scope -> 404!
    let nobody_hdrs = build_headers(project_id, user_id, Vec::new(), false);
    assert!(matches!(
        security_case_evidence_file(
            State(Arc::clone(&state)),
            nobody_hdrs,
            Path((project_id.to_string(), Uuid::new_v4().to_string())),
        )
        .await,
        Err(PlatformError::NotFound(_))
    ));
    assert!(matches!(
        security_case_evidence_file(
            State(Arc::clone(&state)),
            owner_hdrs(),
            Path((project_id.to_string(), "not-a-uuid".to_string())),
        )
        .await,
        Err(PlatformError::NotFound(_))
    ));

    let ev_note = Uuid::new_v4();
    let ev_missing_file = Uuid::new_v4();
    let ev_fallback = Uuid::new_v4();
    let file_deleted = Uuid::new_v4();
    let file_fallback = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "File" ("_id", "version", "projectId", "name", "slug", "fileType", "file", "isPublic", "deletedAt", "createdAt", "updatedAt")
           VALUES
           ($1, 1, $3, 'deleted.bin', $4, 'application/octet-stream', $6, FALSE, NOW(), NOW(), NOW()),
           ($2, 1, $3, '', $5, '', $6, FALSE, NULL, NOW(), NOW())"#,
    )
    .bind(file_deleted)
    .bind(file_fallback)
    .bind(project_id)
    .bind(format!("f1-{}", file_deleted.simple()))
    .bind(format!("f2-{}", file_fallback.simple()))
    .bind(b"hello evidence".as_slice())
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "SecurityCaseEvidence" ("_id", "version", "projectId", "securityCaseId", "kind", "name", "fileId", "fileName", "fileType", "createdAt", "updatedAt")
           VALUES
           ($1, 1, $4, $5, 'Event', 'Event Ev', NULL, NULL, NULL, NOW(), NOW()),
           ($2, 1, $4, $5, 'File', 'Missing File', $6, NULL, NULL, NOW(), NOW()),
           ($3, 1, $4, $5, 'File', 'Fallback Ev Name', $7, '', '', NOW(), NOW())"#,
    )
    .bind(ev_note)
    .bind(ev_missing_file)
    .bind(ev_fallback)
    .bind(project_id)
    .bind(case_id)
    .bind(file_deleted)
    .bind(file_fallback)
    .execute(&pool)
    .await?;

    for bad_ev in [ev_note, ev_missing_file] {
        assert!(matches!(
            security_case_evidence_file(
                State(Arc::clone(&state)),
                owner_hdrs(),
                Path((project_id.to_string(), bad_ev.to_string())),
            )
            .await,
            Err(PlatformError::NotFound(_))
        ));
    }

    // Wrong project path -> 404
    assert!(matches!(
        security_case_evidence_file(
            State(Arc::clone(&state)),
            build_headers(
                other_project_id,
                user_id,
                vec![UserPermission::allow("ProjectOwner")],
                false,
            ),
            Path((other_project_id.to_string(), ev_fallback.to_string())),
        )
        .await,
        Err(PlatformError::NotFound(_))
    ));

    // Parent SecurityCase unreadable (caller has ReadSecurityCaseEvidence ONLY, no SecurityCase read ->
    // parent case_visible = false -> 404!)
    let scoped_hdrs = build_headers(
        project_id,
        user_id,
        vec![UserPermission::allow("ReadSecurityCaseEvidence")],
        false,
    );
    assert!(matches!(
        security_case_evidence_file(
            State(Arc::clone(&state)),
            scoped_hdrs,
            Path((project_id.to_string(), ev_fallback.to_string())),
        )
        .await,
        Err(PlatformError::NotFound(_))
    ));

    // Happy path fallback: empty File.name + empty evidence.fileName falls back to evidence.name ("Fallback Ev Name")
    // and empty File.fileType + empty evidence.fileType falls back to "application/octet-stream"!
    let ok_resp = security_case_evidence_file(
        State(Arc::clone(&state)),
        owner_hdrs(),
        Path((project_id.to_string(), ev_fallback.to_string())),
    )
    .await?;
    assert_eq!(ok_resp.status(), StatusCode::OK);

    // 4. reads_security_case error branch (closed pool -> PlatformError::ThrownInternal)
    let (_pg2, dead_pool) = ou_testkit::or_skip!(fresh_pool().await?);
    dead_pool.close().await;
    let dead_state = pg_state(&dead_pool);
    assert!(matches!(
        reads_security_case(&dead_state, &owner_hdrs(), &project_id.to_string(), case_id).await,
        Err(PlatformError::ThrownInternal(_))
    ));

    // 5. In-memory fallback paths for declare_incident (happy + duplicate) and evidence_file
    let mem_state = Arc::new(PlatformDomainState::in_memory());
    let mem_case_id = Uuid::new_v4().to_string();
    let mut files = BTreeMap::new();
    files.insert(
        "ev-1".to_string(),
        ("dump.txt".to_string(), b"abc".to_vec()),
    );
    mem_state
        .store
        .upsert_security_case(SecurityCaseRecord {
            id: mem_case_id.clone(),
            project_id: project_id.to_string(),
            title: "Mem Case".to_string(),
            severity: "High".to_string(),
            status: "New".to_string(),
            declared_incident_id: None,
            ai_triage_status: "NotStarted".to_string(),
            ai_response_status: "NotStarted".to_string(),
            ai_response_actions: BTreeMap::new(),
            attached_events: Vec::new(),
            evidence_files: files,
        })
        .await?;
    let mem_decl = security_case_declare_incident(
        State(Arc::clone(&mem_state)),
        owner_hdrs(),
        Path(mem_case_id.clone()),
        Some(Json(
            json!({ "incidentSeverityId": Uuid::new_v4().to_string() }),
        )),
    )
    .await?;
    assert!(mem_decl.0.get("incidentId").is_some());
    // Duplicate declare refused!
    let mut declared = mem_state
        .store
        .get_security_case(&project_id.to_string(), &mem_case_id)
        .await?
        .ok_or("the case")?;
    declared.declared_incident_id = Some(Uuid::new_v4().to_string());
    mem_state.store.upsert_security_case(declared).await?;
    assert!(matches!(
        security_case_declare_incident(
            State(Arc::clone(&mem_state)),
            owner_hdrs(),
            Path(mem_case_id.clone()),
            Some(Json(
                json!({ "incidentSeverityId": Uuid::new_v4().to_string() })
            )),
        )
        .await,
        Err(PlatformError::BadData(_))
    ));
    let mem_file = security_case_evidence_file(
        State(Arc::clone(&mem_state)),
        owner_hdrs(),
        Path((project_id.to_string(), "ev-1".to_string())),
    )
    .await?;
    assert_eq!(mem_file.into_response().status(), StatusCode::OK);
    assert!(matches!(
        security_case_evidence_file(
            State(Arc::clone(&mem_state)),
            owner_hdrs(),
            Path((project_id.to_string(), "ev-missing".to_string())),
        )
        .await,
        Err(PlatformError::NotFound(_))
    ));

    Ok(())
}
