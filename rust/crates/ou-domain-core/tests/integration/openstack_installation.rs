//! A server with a project and an OpenStack cloud in it, for the tests of the cloud's pages.

use axum::body::Body;
use axum::http::{Method, Request};
use axum::Router;
use http_body_util::BodyExt;
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims, HEADER_PROJECT_ID};
use ou_db_pg::{PlanType, UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission};
use ou_domain_core::pg_store::PgCoreStore;
use ou_domain_core::{build_router, CoreDomainConfig, CoreDomainState, CoreStore};
use ou_security::rate_limit::ManualClock;
use serde_json::Value;
use sqlx::{AssertSqlSafe, PgPool};
use std::collections::BTreeSet;
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

pub(super) type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

pub(super) const PROJECT: Uuid = Uuid::from_u128(0x10000000_0000_4000_8000_000000000001);
pub(super) const CLOUD: Uuid = Uuid::from_u128(0x20000000_0000_4000_8000_000000000001);
pub(super) const OWNER: &str = "11000000-0000-4000-8000-000000000001";
/// Somebody who may read the clouds of the project, and nothing else of it.
pub(super) const OPERATOR: &str = "11000000-0000-4000-8000-000000000002";
/// Noon of 1 December 2026, when the pages are asked.
const ASKED_AT: &str = "2026-12-01T12:00:00Z";
const ASKED_AT_MS: u64 = 1_796_126_400_000;

/// A server with one project and a cloud in it.
pub(super) struct Installation {
    app: Router,
    pub(super) pool: PgPool,
    resolver: Arc<InMemoryAuthResolver>,
}

impl Installation {
    pub(super) async fn new(pool: PgPool) -> TestResult<Self> {
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", version, name, slug) VALUES ($1, 1, 'Example', 'example')"#,
        )
        .bind(PROJECT)
        .execute(&pool)
        .await?;
        let resolver = Arc::new(InMemoryAuthResolver::new("openstack-pages-secret"));
        resolver.add_project(ProjectAuthState {
            project_id: PROJECT.to_string(),
            is_blocked: false,
            current_plan: Some(PlanType::Enterprise),
            is_subscription_unpaid: false,
            requires_sso: false,
        });
        let store = Arc::new(PgCoreStore::new(pool.clone())) as Arc<dyn CoreStore>;
        let mut state = CoreDomainState::with_in_memory_providers(
            CoreDomainConfig::default(),
            Arc::clone(&resolver) as Arc<dyn ou_base_api::AuthResolver>,
            store,
        );
        state.set_clock(Arc::new(ManualClock::new(ASKED_AT_MS)));
        let here = Self {
            app: build_router(Arc::new(state)),
            pool,
            resolver,
        };
        here.add_person(OWNER, &["ProjectOwner"]);
        here.add_person(OPERATOR, &["ReadOpenStackCloud", "ReadOpenStackResource"]);
        here.add_cloud(CLOUD, "Example Cloud").await?;
        Ok(here)
    }

    /// Somebody of the project who has these permissions in it.
    pub(super) fn add_person(&self, person: &str, permissions: &[&str]) {
        self.resolver.set_user_global_permissions(
            person,
            UserGlobalAccessPermission {
                project_ids: vec![PROJECT.to_string()],
                global_permissions: vec!["CurrentUser".to_string()],
            },
        );
        self.resolver.set_user_tenant_permissions(
            person,
            PROJECT.to_string(),
            UserTenantAccessPermission {
                permissions: permissions
                    .iter()
                    .map(|name| UserPermission::allow(*name))
                    .collect(),
                is_sso_sign_in_awaited: false,
            },
            Vec::new(),
        );
    }

    pub(super) async fn add_cloud(&self, id: Uuid, name: &str) -> TestResult {
        sqlx::query(
            r#"INSERT INTO "OpenStackCloud" ("_id", version, "projectId", name, slug)
               VALUES ($1, 1, $2, $3, $1::text)"#,
        )
        .bind(id)
        .bind(PROJECT)
        .bind(name)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Puts rows into a table of the project: objects of its columns.
    pub(super) async fn add_rows(&self, table: &str, rows: Value) -> TestResult {
        let columns: BTreeSet<String> = rows
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_object)
            .flat_map(|row| row.keys().map(|column| format!("\"{column}\"")))
            .collect();
        let columns = Vec::from_iter(columns).join(", ");
        sqlx::query(AssertSqlSafe(format!(
            r#"INSERT INTO "{table}" (version, "projectId", {columns})
               SELECT 1, $1, {columns} FROM jsonb_populate_recordset(NULL::"{table}", $2)"#
        )))
        .bind(PROJECT)
        .bind(rows)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Puts parts into the inventory of a cloud: the columns of their rows, and how many minutes
    /// ago their status `changed` and they were `seen`.
    pub(super) async fn add_parts(&self, cloud: Uuid, parts: &Value) -> TestResult {
        sqlx::query(
            r#"INSERT INTO "OpenStackResource" ("_id", version, "projectId", "openStackCloudId",
                 "kind", "externalId", "name", "regionName", "availabilityZone", "hypervisorName",
                 "openStackProjectId", "status", "adminState", "disabledReason", "vcpuCapacity",
                 "vcpuAllocated", "memoryCapacityBytes", "memoryAllocatedBytes",
                 "diskCapacityBytes", "diskAllocatedBytes", "instanceCount", "facts",
                 "stateChangedAt", "lastSeenAt")
               SELECT md5($2::text || part."kind" || part."externalId")::uuid, 1, $1, $2,
                 part."kind", part."externalId", part."name", part."regionName",
                 part."availabilityZone", part."hypervisorName", part."openStackProjectId",
                 part."status", part."adminState", part."disabledReason", part."vcpuCapacity",
                 part."vcpuAllocated", part."memoryCapacityBytes", part."memoryAllocatedBytes",
                 part."diskCapacityBytes", part."diskAllocatedBytes", part."instanceCount",
                 part."facts", $4::timestamptz - make_interval(mins => part."changed"),
                 $4::timestamptz - make_interval(mins => COALESCE(part."seen", 1))
               FROM jsonb_to_recordset($3) AS part("kind" text, "externalId" text, "name" text,
                 "regionName" text, "availabilityZone" text, "hypervisorName" text,
                 "openStackProjectId" text, "status" text, "adminState" text,
                 "disabledReason" text, "vcpuCapacity" int, "vcpuAllocated" int,
                 "memoryCapacityBytes" bigint, "memoryAllocatedBytes" bigint,
                 "diskCapacityBytes" bigint, "diskAllocatedBytes" bigint, "instanceCount" int,
                 "facts" jsonb, "changed" int, "seen" int)"#,
        )
        .bind(PROJECT)
        .bind(cloud)
        .bind(parts)
        .bind(ASKED_AT.parse::<chrono::DateTime<chrono::Utc>>()?)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Asks as `person` about what `path` names: the status and what is answered.
    pub(super) async fn ask_of(
        &self,
        person: &str,
        path: &str,
        body: Value,
    ) -> TestResult<(u16, Value)> {
        let token = self.resolver.sign_user_jwt(&UserSessionClaims {
            user_id: person.to_string(),
            is_master_admin: false,
            session_id: None,
            exp: None,
        })?;
        let request = Request::builder()
            .method(Method::POST)
            .uri(format!("/api/openstack-resource/{path}"))
            .header("authorization", format!("Bearer {token}"))
            .header(HEADER_PROJECT_ID, PROJECT.to_string())
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))?;
        let response = self.app.clone().oneshot(request).await?;
        let status = response.status().as_u16();
        let bytes = response.into_body().collect().await?.to_bytes();
        Ok((status, serde_json::from_slice(&bytes)?))
    }

    /// Asks a page of the cloud as `person`: the status and what is answered.
    pub(super) async fn ask_as(
        &self,
        person: &str,
        route: &str,
        body: Value,
    ) -> TestResult<(u16, Value)> {
        self.ask_of(person, &format!("{route}/{CLOUD}"), body).await
    }

    /// Asks a page of the cloud as the project's owner, who may read all of it.
    pub(super) async fn ask(&self, route: &str, body: Value) -> TestResult<Value> {
        let (status, answer) = self.ask_as(OWNER, route, body.clone()).await?;
        if status != 200 {
            return Err(format!("{route} {body}: {status} {answer}").into());
        }
        Ok(answer)
    }
}

/// The parts in `rows`, each as its kind and its ID.
pub(super) fn parts_of(rows: &Value) -> BTreeSet<(String, String)> {
    let text = |row: &Value, name: &str| row[name].as_str().unwrap_or_default().to_string();
    rows.as_array()
        .into_iter()
        .flatten()
        .map(|row| (text(row, "kind"), text(row, "externalId")))
        .collect()
}
