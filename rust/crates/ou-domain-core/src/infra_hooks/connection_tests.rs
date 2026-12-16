//! What every "Test connection" of an infrastructure kind does once it is saved, as Node's
//! `<Kind>ConnectionTestService`s do: a few tests at a time per project, its probe woken so the
//! test runs within seconds rather than at the probe's fallback poll, and the answer never
//! holding a secret the test carries for the probe.

use crate::probe_pending_work::{self, feature};
use async_trait::async_trait;
use ou_cache::CacheBackend;
use ou_db_pg::relation_id;
use ou_db_pg::{CreateBy, DbError, HookContext, InteractionProps, ModelHooks, OnCreate, PgRow};
use serde_json::{json, Value};
use std::sync::Arc;

/// One kind of connection test.
#[derive(Debug, Clone, Copy)]
pub struct ConnectionTestKind {
    /// Its table.
    pub table: &'static str,
    /// The probe's feature its tests are claimed by.
    pub feature: &'static str,
    /// How many of its tests may wait or run at once in a project.
    pub max_active_per_project: u64,
    /// What a create past that is told.
    pub too_many_message: &'static str,
    /// The secrets a test carries for its probe, which no answer holds.
    pub secret_columns: &'static [&'static str],
    /// Whether the test is stamped Pending once its create passed every check (a status no
    /// caller may write, `onCreatePermitted`).
    pub stamps_pending: bool,
}

const SEVERAL_RUNNING: &str = "Several connection tests are still running in this project. Wait for them to finish, then test again.";

/// The kinds whose tests these hooks cap, wake and keep secrets out of the answers of.
pub const CONNECTION_TEST_KINDS: &[ConnectionTestKind] = &[
    ConnectionTestKind {
        table: "HostConnectionTest",
        feature: feature::HOST_COLLECTION,
        max_active_per_project: 10,
        too_many_message: "At most 10 host connection tests may run at once per project. Wait for an active test to finish and try again.",
        secret_columns: &[
            "password",
            "sshPrivateKey",
            "sshPassphrase",
            "snmpCommunity",
            "snmpV3AuthKey",
            "snmpV3PrivKey",
        ],
        stamps_pending: true,
    },
    ConnectionTestKind {
        table: "OpenStackCloudConnectionTest",
        feature: feature::OPENSTACK_WORK,
        max_active_per_project: 5,
        too_many_message: SEVERAL_RUNNING,
        secret_columns: &["credentialSecret"],
        stamps_pending: false,
    },
    ConnectionTestKind {
        table: "StorageArrayConnectionTest",
        feature: feature::STORAGE_ARRAY,
        max_active_per_project: 5,
        too_many_message: SEVERAL_RUNNING,
        secret_columns: &["password"],
        stamps_pending: false,
    },
    ConnectionTestKind {
        table: "XcpNgConnectionTest",
        feature: feature::XCP_NG,
        max_active_per_project: 5,
        too_many_message: SEVERAL_RUNNING,
        secret_columns: &["openMetricsSecret", "apiToken", "password"],
        stamps_pending: false,
    },
];

fn root_no_hooks() -> InteractionProps {
    let mut props = InteractionProps::root();
    props.ignore_hooks = true;
    props
}

/// How many of the project's tests of the table wait or run.
pub async fn active_tests(ctx: HookContext<'_>, project: &str, cap: u64) -> Result<u64, DbError> {
    let query = json!({ "projectId": project, "status": { "_type": "Includes", "value": ["Pending", "Running"] } });
    let counted = ctx
        .service
        .count_by(
            ctx.table,
            query.as_object().cloned().unwrap_or_default(),
            Some(cap),
            &root_no_hooks(),
            false,
        )
        .await?;
    Ok(counted.count)
}

/// The hooks one kind of connection test shares.
#[derive(Clone)]
pub struct ConnectionTestHooks {
    kind: ConnectionTestKind,
    cache: Option<Arc<dyn CacheBackend>>,
}

impl std::fmt::Debug for ConnectionTestHooks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ConnectionTestHooks")
            .field("table", &self.kind.table)
            .field("cache", &self.cache.is_some())
            .finish()
    }
}

impl ConnectionTestHooks {
    /// The hooks of `kind`, waking probes through `cache` when there is one.
    pub fn new(kind: ConnectionTestKind, cache: Option<Arc<dyn CacheBackend>>) -> Self {
        Self { kind, cache }
    }
}

#[async_trait]
impl ModelHooks for ConnectionTestHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let project = create_by
            .data
            .get("projectId")
            .and_then(relation_id::read)
            .or_else(|| create_by.props.normalized_tenant_id())
            .ok_or_else(|| DbError::BadData("The test's project is missing.".to_string()))?;
        let cap = self.kind.max_active_per_project;
        if active_tests(ctx, &project, cap).await? >= cap {
            return Err(DbError::BadData(self.kind.too_many_message.to_string()));
        }
        Ok(OnCreate::new(create_by))
    }

    async fn on_create_permitted(
        &self,
        _ctx: HookContext<'_>,
        on_create: &mut OnCreate,
    ) -> Result<(), DbError> {
        if self.kind.stamps_pending {
            on_create
                .create_by
                .data
                .insert("status".to_string(), Value::String("Pending".to_string()));
        }
        Ok(())
    }

    async fn on_create_success(
        &self,
        _ctx: HookContext<'_>,
        _on_create: &mut OnCreate,
        mut created: PgRow,
    ) -> Result<PgRow, DbError> {
        if let (Some(cache), Some(probe)) = (
            &self.cache,
            created.get("probeId").and_then(relation_id::read),
        ) {
            probe_pending_work::mark_pending(cache.as_ref(), &probe, self.kind.feature).await;
        }
        for column in self.kind.secret_columns {
            created.remove(*column);
        }
        Ok(created)
    }
}
