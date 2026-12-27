//! Giving a project's API key a new secret (`/api-key/{id}/reset-key`, Node's `ApiKeyAPI`).

use super::*;
use crate::shown_image_access::enrich_props_for_project;
use ou_db_pg::{find_table, DatabaseRequestType, PgHookRegistry, PlanType, RbacEngine};
use ou_model_hooks::api_key::{ApiKeyHooks, API_KEY_CACHE_GENERATION_NAMESPACE};
use std::time::Duration;

/// Duration for the bumped API key cache generation token in Valkey (matches `DEFAULT_GENERATION_TTL`).
const API_KEY_GENERATION_TTL: Duration = Duration::from_secs(24 * 60 * 60);

fn pg_service_for_api_key(state: &CoreDomainState, pool: &PgPool) -> Arc<PgService> {
    if let Some(svc) = state.records.as_ref() {
        return Arc::clone(svc);
    }
    let mut registry = PgHookRegistry::new();
    let hooks = ApiKeyHooks::new(None);
    if let Err(err) = registry.register("ApiKey", Arc::new(hooks)) {
        tracing::warn!(error = %err, "failed to register fallback ApiKeyHooks");
    }
    let cfg = PgServiceConfig {
        hooks: registry,
        rbac: RbacEngine::new().with_billing_enabled(state.config.billing_enabled),
        encryption_secret: state.config.encryption_secret.clone(),
        ..PgServiceConfig::without_key()
    };
    Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        cfg,
    ))
}

async fn bump_api_key_cache_generation(state: &CoreDomainState) {
    let Some(cache) = state.cache.as_ref() else {
        return;
    };
    let key = format!("{API_KEY_CACHE_GENERATION_NAMESPACE}-all");
    if let Err(err) = cache
        .set(&key, Uuid::new_v4().to_string(), API_KEY_GENERATION_TTL)
        .await
    {
        tracing::warn!(
            key,
            error = %err,
            "failed to bump api-key cache generation after reset"
        );
    }
}

// ============================================================================
// ApiKeyAPI's own route: a key made over (hash-only storage, the new secret
// answered once with Cache-Control: no-store). Making a key is BaseAPI's
// create, which the app's table routes answer, as Node's do.
// ============================================================================

pub(super) async fn reset_api_key(
    State(state): State<Arc<CoreDomainState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Response, DomainError> {
    let key_id = parse_uuid(&id, "Invalid API key ID.")?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    let project_id = assert_tenant_scoped(&props)?;

    if let Some(pool) = state.store.pg_pool() {
        let key_uuid = Uuid::parse_str(&key_id)
            .map_err(|_| DomainError::BadData("Invalid API key ID.".to_string()))?;
        let api_key_table = find_table("ApiKey").ok_or_else(|| {
            DomainError::Internal("ApiKey table missing from schema.".to_string())
        })?;
        let caller_props = enrich_props_for_project(pool, &props, &project_id).await?;
        let service = pg_service_for_api_key(&state, pool);

        let new_plaintext = generate_random_secret_uuid();
        let new_hash = crate::api_key_hash(&new_plaintext, &state.config.encryption_secret);
        let new_hint = secret_hint(&new_plaintext);
        let update_data = Map::from_iter([
            ("apiKey".to_string(), Value::String(new_hash)),
            ("apiKeyHint".to_string(), Value::String(new_hint.clone())),
        ]);
        let id_query = Map::from_iter([("_id".to_string(), Value::String(key_id.clone()))]);

        // Run the full PgService update access check (TableBillingAccessControl PlanType::Growth,
        // unpaid-subscription lockout, read-only credential refusal, Read-for-Write ReadProjectApiKey,
        // table update permission, and column update permissions on apiKey/apiKeyHint).
        service.rbac().check_update_permission(
            api_key_table,
            &id_query,
            &update_data,
            &caller_props,
        )?;

        let select = Map::from_iter([
            ("_id".to_string(), Value::Bool(true)),
            ("name".to_string(), Value::Bool(true)),
            ("projectId".to_string(), Value::Bool(true)),
        ]);
        let Some(row) = service
            .find_one_updatable_by_id(api_key_table, key_uuid, &select, &caller_props)
            .await?
        else {
            return Err(service
                .get_unwritten_by_id_error(
                    api_key_table,
                    key_uuid,
                    &caller_props,
                    DatabaseRequestType::Update,
                )
                .await
                .into());
        };

        // The key's new value hands its taker everything the key may do: it goes only to who could
        // give the key each permission it allows, at its labels (Node's
        // `ApiKeyService.onUpdatePermitted`, `ApiKeyPermissionService.assertCallerCanTakeKey`).
        if !caller_props.is_root && !caller_props.is_master_admin {
            let key_name = row
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            let allows = state.store.api_key_allow_rows(&key_id, &project_id).await?;
            if let Some(permission) = ou_db_pg::grant_ceiling::first_api_key_permission_not_givable(
                &caller_props,
                &project_id,
                &allows,
            ) {
                return Err(DomainError::NotAuthorized(
                    ou_db_pg::grant_ceiling::api_key_take_refused_message(&key_name, permission),
                ));
            }
        }

        // Write through PgService with is_root=true (preserving caller actor attribution for
        // lastModifiedBy* and Enterprise AuditLog) so ApiKeyHooks accepts the hashed secret write
        // and runs on_update_success cache invalidation (including api-key-cache-generation-all).
        let mut write_props = caller_props.clone();
        write_props.is_root = true;
        let updated = service
            .update_one_by_id(api_key_table, key_uuid, update_data, None, &write_props)
            .await?;
        if updated == 0 {
            return Err(service
                .get_unwritten_by_id_error(
                    api_key_table,
                    key_uuid,
                    &caller_props,
                    DatabaseRequestType::Update,
                )
                .await
                .into());
        }
        // Ensure the shared cache generation is bumped so PgAuthResolver drops the old key at once
        // even when state.records was wired without HookCache or is not set.
        bump_api_key_cache_generation(&state).await;

        return Ok(no_store_json(
            StatusCode::OK,
            json!({
                "apiKey": new_plaintext,
                "apiKeyHint": new_hint,
            }),
        ));
    }

    assert_credential_can_write(&props)?;
    if state.config.billing_enabled && !props.is_root && !props.is_master_admin {
        if props.is_subscription_unpaid {
            return Err(DomainError::PaymentRequired(
                "Your subscription is unpaid. Please update your payment method to continue."
                    .to_string(),
            ));
        }
        let plan_ok = props
            .current_plan
            .is_some_and(|plan| plan.satisfies(PlanType::Growth));
        if !plan_ok {
            return Err(DomainError::PaymentRequired(
                "This feature requires the Growth plan or higher.".to_string(),
            ));
        }
    }
    assert_permitted_in_project(
        &props,
        &project_id,
        &["ProjectOwner", "ProjectAdmin", "EditProjectApiKey"],
        "You do not have permission to reset project API keys.",
    )?;
    let mut existing = state
        .store
        .get_api_key(&key_id)
        .await?
        .filter(|k| k.project_id.eq_ignore_ascii_case(&project_id))
        .ok_or_else(|| DomainError::NotFound("API key not found.".to_string()))?;
    // The key's new value hands its taker everything the key may do: it goes only to who could
    // give the key each permission it allows, at its labels (Node's
    // `ApiKeyService.onUpdatePermitted`, `ApiKeyPermissionService.assertCallerCanTakeKey`). A key
    // resetting itself holds all of its own; OneUptime and a master admin are not held to it.
    if !props.is_root && !props.is_master_admin {
        let allows = state
            .store
            .api_key_allow_rows(&existing.id, &project_id)
            .await?;
        if let Some(permission) = ou_db_pg::grant_ceiling::first_api_key_permission_not_givable(
            &props,
            &project_id,
            &allows,
        ) {
            return Err(DomainError::NotAuthorized(
                ou_db_pg::grant_ceiling::api_key_take_refused_message(&existing.name, permission),
            ));
        }
    }

    let new_plaintext = generate_random_secret_uuid();
    let new_hash = crate::api_key_hash(&new_plaintext, &state.config.encryption_secret);
    let new_hint = secret_hint(&new_plaintext);
    existing.key_hash = new_hash;
    existing.api_key_hint = new_hint.clone();
    state.store.upsert_api_key(existing).await?;
    bump_api_key_cache_generation(&state).await;

    Ok(no_store_json(
        StatusCode::OK,
        json!({
            "apiKey": new_plaintext,
            "apiKeyHint": new_hint,
        }),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{
        ApiKeyRecord, CoreDomainConfig, CoreStore, InMemoryCoreStore, ProjectRecord,
    };
    use ou_base_api::{AuthResolver, InMemoryAuthResolver, ProjectAuthState, UserSessionClaims};
    use ou_db_pg::{UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission};

    #[tokio::test]
    async fn a_key_of_the_project_is_given_a_new_secret() -> Result<(), Box<dyn std::error::Error>>
    {
        let store = Arc::new(InMemoryCoreStore::new());
        let auth = Arc::new(InMemoryAuthResolver::new("api-keys-test-secret"));
        let project = Uuid::new_v4().to_string();
        let owner = Uuid::new_v4().to_string();
        let key = Uuid::new_v4().to_string();
        store.insert_project(ProjectRecord::new(&project, "Acme"));
        store.insert_api_key(ApiKeyRecord {
            id: key.clone(),
            project_id: project.clone(),
            name: "Deploys".into(),
            key_hash: "old-hash".into(),
            api_key_hint: "old".into(),
            expires_at_ms: None,
        });
        auth.add_project(ProjectAuthState {
            project_id: project.clone(),
            is_blocked: false,
            current_plan: Some(PlanType::Growth),
            is_subscription_unpaid: false,
            requires_sso: false,
        });
        auth.set_user_global_permissions(
            &owner,
            UserGlobalAccessPermission {
                project_ids: vec![project.clone()],
                global_permissions: vec!["CurrentUser".into(), "User".into()],
            },
        );
        auth.set_user_tenant_permissions(
            &owner,
            &project,
            UserTenantAccessPermission {
                permissions: vec![UserPermission::allow("ProjectOwner")],
                is_sso_sign_in_awaited: false,
            },
            Vec::new(),
        );
        let session = auth.sign_user_jwt(&UserSessionClaims {
            user_id: owner,
            session_id: Some("session".into()),
            is_master_admin: false,
            exp: None,
        })?;
        let state = Arc::new(CoreDomainState::with_in_memory_providers(
            CoreDomainConfig::default(),
            auth as Arc<dyn AuthResolver>,
            Arc::clone(&store) as Arc<dyn CoreStore>,
        ));
        let mut headers = HeaderMap::new();
        headers.insert("authorization", format!("Bearer {session}").parse()?);
        headers.insert("tenantid", project.parse()?);

        let reset = |id: String| {
            reset_api_key(
                State(Arc::clone(&state)),
                Path(id),
                headers.clone(),
                Query(HashMap::new()),
            )
        };
        assert_eq!(reset(key.clone()).await?.status(), StatusCode::OK);
        let kept = state.store.get_api_key(&key).await?.ok_or("the key")?;
        assert_ne!(kept.key_hash, "old-hash");
        assert!(reset(Uuid::new_v4().to_string()).await.is_err());
        Ok(())
    }

    #[tokio::test]
    async fn reset_api_key_pg_fallback_without_records_service(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let project = Uuid::new_v4();
        let owner = Uuid::new_v4();
        let key_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "version")
               VALUES ($1, 'Acme Key Reset', $2, 1)"#,
        )
        .bind(project)
        .bind(format!("acme-key-{}", &project.to_string()[..8]))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "email", "name", "slug", "password", "isEmailVerified",
               "isMasterAdmin", "isBlocked", "enableTwoFactorAuth", "version")
               VALUES ($1, 'keyowner@acme.test', 'Key Owner', $2, 'hash', true, false, false, false, 1)"#,
        )
        .bind(owner)
        .bind(format!("keyowner-{}", &owner.to_string()[..8]))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "ApiKey" ("_id", "projectId", "name", "slug", "apiKey", "apiKeyHint", "expiresAt", "version")
               VALUES ($1, $2, 'CI Key', $3, 'old-secret-hash', 'old1', now() + interval '30 days', 1)"#,
        )
        .bind(key_id)
        .bind(project)
        .bind(format!("ci-key-{}", &key_id.to_string()[..8]))
        .execute(&pool)
        .await?;

        let auth = Arc::new(InMemoryAuthResolver::new("api-keys-pg-fallback-secret"));
        auth.add_project(ProjectAuthState {
            project_id: project.to_string(),
            is_blocked: false,
            current_plan: Some(PlanType::Growth),
            is_subscription_unpaid: false,
            requires_sso: false,
        });
        auth.set_user_global_permissions(
            owner.to_string(),
            UserGlobalAccessPermission {
                project_ids: vec![project.to_string()],
                global_permissions: vec!["CurrentUser".into(), "User".into()],
            },
        );
        auth.set_user_tenant_permissions(
            owner.to_string(),
            project.to_string(),
            UserTenantAccessPermission {
                permissions: vec![UserPermission::allow("ProjectOwner")],
                is_sso_sign_in_awaited: false,
            },
            Vec::new(),
        );
        let session = auth.sign_user_jwt(&UserSessionClaims {
            user_id: owner.to_string(),
            session_id: Some("sess-pg".into()),
            is_master_admin: false,
            exp: None,
        })?;
        // Deliberately leave state.records = None to exercise pg_service_for_api_key fallback.
        let store: Arc<dyn CoreStore> = Arc::new(crate::PgCoreStore::new(pool.clone()));
        let state = Arc::new(CoreDomainState::with_in_memory_providers(
            CoreDomainConfig::default(),
            auth as Arc<dyn AuthResolver>,
            store,
        ));
        let mut headers = HeaderMap::new();
        headers.insert("authorization", format!("Bearer {session}").parse()?);
        headers.insert("tenantid", project.to_string().parse()?);

        let resp = reset_api_key(
            State(state),
            Path(key_id.to_string()),
            headers,
            Query(HashMap::new()),
        )
        .await?;
        assert_eq!(resp.status(), StatusCode::OK);
        let stored_hash: String =
            sqlx::query_scalar(r#"SELECT "apiKey" FROM "ApiKey" WHERE "_id" = $1"#)
                .bind(key_id)
                .fetch_one(&pool)
                .await?;
        assert_ne!(stored_hash, "old-secret-hash");
        Ok(())
    }
}
