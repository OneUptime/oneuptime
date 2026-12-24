//! What the security pages and jobs write round the database's own pipeline is in the project's
//! audit log all the same (#17283): who approved or refused a playbook's step, who made or revoked
//! the secret a firewall reads its blocklist with, and that a block ended by itself.

use crate::common::{self, send_json, TestResult};
use axum::http::{Method, StatusCode};
use axum::Router;
use ou_cache::LocalCacheBackend;
use ou_db_pg::testing::store_record;
use ou_db_pg::{AuditUpdate, PgService, PgServiceConfig, RecordingAuditEmitter, SqlxPgExecutor};
use ou_domain_platform::pg_store::PgPlatformStore;
use ou_domain_platform::security_playbook_blocklist::expire_security_blocks;
use ou_domain_platform::state::{
    InMemoryDataSourceExecutor, InMemoryHealthProbe, InMemoryOAuthProvider, PlatformConfig,
    PlatformDomainState,
};
use ou_http_kit::ssrf::SsrfPolicy;
use ou_jobs::PgJobQueue;
use ou_workers::ExecutorDeps;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

/// A project, somebody who runs its security, and the audit log the server tells.
struct World {
    _database: ou_testkit::TestPgDatabase,
    pool: PgPool,
    service: Arc<PgService>,
    router: Router,
    audit: Arc<RecordingAuditEmitter>,
    project: String,
    ada: String,
}

impl World {
    async fn start() -> TestResult<Option<Self>> {
        let Some((database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(None);
        };
        PgJobQueue::new(pool.clone()).ensure_schema().await?;
        let audit = Arc::new(RecordingAuditEmitter::default());
        let service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig {
                audit_emitter: Some(audit.clone()),
                ..PgServiceConfig::default()
            },
        ));
        let config = PlatformConfig::default();
        let store = PgPlatformStore::new(pool.clone(), &config);
        let state = PlatformDomainState::with_components(
            config,
            Arc::new(store),
            Arc::new(InMemoryDataSourceExecutor::default()),
            Arc::new(InMemoryOAuthProvider),
            Arc::new(InMemoryHealthProbe::default()),
        )
        .with_hooked_service(service.clone());
        let world = Self {
            _database: database,
            pool,
            service,
            router: common::router(Arc::new(state)),
            audit,
            project: Uuid::new_v4().to_string(),
            ada: Uuid::new_v4().to_string(),
        };
        let project = json!({ "_id": world.project, "name": "Shop", "slug": "shop" });
        world.store("Project", project).await?;
        let ada = json!({
            "_id": world.ada, "name": "Ada", "email": "ada@example.com", "slug": "ada",
        });
        world.store("User", ada).await?;
        Ok(Some(world))
    }

    async fn store(&self, table: &str, row: Value) -> TestResult {
        let mut row = row.as_object().cloned().ok_or("not a row")?;
        row.insert("version".to_string(), json!(1));
        Ok(store_record(&self.pool, table, &row).await?)
    }

    /// What `POST /api/{path}` answers Ada.
    async fn post(&self, path: &str) -> TestResult<Value> {
        let ada = common::member_headers(&self.ada, &self.project, "SecurityAdmin");
        let uri = format!("/api/{path}");
        let answer = send_json(&self.router, Method::POST, &uri, &ada, &json!({})).await?;
        assert_eq!(answer.status, StatusCode::OK, "{uri}: {}", answer.text()?);
        answer.json()
    }

    /// The last change of the record `id` of `table` the audit log was told of, once each change
    /// asked for so far, `count` of them, has its entry.
    fn told(&self, (table, id): (&str, &str), count: usize) -> TestResult<AuditUpdate> {
        let mut told = self.audit.updates();
        told.retain(|update| update.event.table_name == table && update.event.record_id == id);
        assert_eq!(told.len(), count, "{told:?}");
        let last = told.pop().ok_or("no entry")?;
        assert_eq!(last.event.tenant_id.as_ref(), Some(&self.project));
        Ok(last)
    }
}

#[tokio::test]
async fn a_playbooks_step_is_approved_or_refused_by_name() -> TestResult {
    let Some(world) = World::start().await? else {
        return Ok(());
    };
    let case = Uuid::new_v4().to_string();
    let row = json!({
        "_id": case, "projectId": world.project, "caseNumber": 1, "caseNumberWithPrefix": "SEC-1",
        "title": "Sign-ins from nowhere", "source": "Detection",
        "securityCaseStatusId": Uuid::new_v4().to_string(),
        "securityCasePriorityId": Uuid::new_v4().to_string(),
    });
    world.store("SecurityCase", row).await?;
    for (answer, status, decision) in [
        ("approve", "Queued", "Approved"),
        ("reject", "Cancelled", "Rejected"),
    ] {
        let run = Uuid::new_v4().to_string();
        let row = json!({
            "_id": run, "projectId": world.project, "securityCaseId": case,
            "playbookName": "Contain", "trigger": "Manual", "status": "Waiting for Approval",
            "currentStepIndex": 0,
            "steps": [{
                "id": "step-1", "action": "Block Address", "requiresApproval": true, "config": {},
            }],
            "stepResults": [{
                "stepId": "step-1", "action": "Block Address", "status": "Waiting for Approval",
                "targets": [{ "type": "IP Address", "value": "198.51.100.44", "state": "Proposed" }],
            }],
        });
        world.store("SecurityPlaybookRun", row).await?;
        let path = format!("security-playbook-run/{run}/{answer}");
        world.post(&path).await?;

        let told = world.told(("SecurityPlaybookRun", &run), 1)?;
        assert_eq!(told.event.user_id.as_ref(), Some(&world.ada), "{answer}");
        assert_eq!(
            told.after.keys().collect::<Vec<_>>(),
            ["status", "stepResults"]
        );
        assert_eq!(told.before["status"], "Waiting for Approval");
        assert_eq!(told.after["status"], status);
        let approval = &told.after["stepResults"][0]["approval"];
        assert_eq!(told.before["stepResults"][0]["approval"], Value::Null);
        assert_eq!(approval["decision"], decision);
        assert_eq!(approval["decidedByUserId"], world.ada.as_str());
    }
    Ok(())
}

#[tokio::test]
async fn a_blocklist_feeds_secret_is_made_and_revoked_by_name_and_never_told() -> TestResult {
    let Some(world) = World::start().await? else {
        return Ok(());
    };
    let feed = Uuid::new_v4().to_string();
    let row = json!({
        "_id": feed, "projectId": world.project, "name": "Edge", "firewall": "Nftables",
        "family": "Both",
    });
    world.store("SecurityBlocklistFeed", row).await?;
    let record = ("SecurityBlocklistFeed", feed.as_str());

    let path = |action: &str| format!("security-blocklist-feed/{feed}/{action}-secret");
    let made = world.post(&path("rotate")).await?;
    let secret = made["secret"].as_str().ok_or("no secret")?;
    let told = world.told(record, 1)?;
    assert_eq!(told.event.user_id.as_ref(), Some(&world.ada));
    assert_eq!(
        told.after.keys().collect::<Vec<_>>(),
        ["secret", "secretHint", "secretMadeAt"]
    );
    assert_eq!(told.before["secretHint"], Value::Null);
    assert_eq!(told.after["secretHint"], made["secretHint"]);
    // Only the secret's hash is handed over, and the log leaves out what nobody may read.
    assert!(!format!("{told:?}").contains(secret), "{told:?}");
    assert!(told.include_columns.is_empty(), "{told:?}");

    // Another one: the old one goes on for a while, and the entry says until when.
    world.post(&path("rotate")).await?;
    let told = world.told(record, 2)?;
    assert_eq!(told.before["previousSecretExpiresAt"], Value::Null);
    assert!(told.after["previousSecretExpiresAt"].is_string());

    world.post(&path("revoke")).await?;
    let told = world.told(record, 3)?;
    assert_eq!(told.event.user_id.as_ref(), Some(&world.ada));
    assert_eq!(told.before["revokedAt"], Value::Null);
    assert!(told.after["revokedAt"].is_string(), "{told:?}");
    assert_eq!(told.after["secretHint"], Value::Null);
    Ok(())
}

#[tokio::test]
async fn a_block_that_ends_by_itself_is_oneuptimes_own_change() -> TestResult {
    let Some(world) = World::start().await? else {
        return Ok(());
    };
    let (ended, lasting) = (Uuid::new_v4().to_string(), Uuid::new_v4().to_string());
    for (id, address, until) in [
        (&ended, "198.51.100.44", "2026-01-01T00:00:00Z"),
        (&lasting, "198.51.100.45", "2126-01-01T00:00:00Z"),
    ] {
        let row = json!({
            "_id": id, "projectId": world.project, "indicatorType": "IpAddress",
            "value": address, "action": "Block", "state": "Active", "expiresAt": until,
        });
        world.store("SecurityBlock", row).await?;
    }
    let deps = ExecutorDeps::new(
        world.pool.clone(),
        world.service.clone(),
        Arc::new(LocalCacheBackend::new(64)),
    );
    assert_eq!(
        expire_security_blocks(&deps, &SsrfPolicy::default()).await?,
        1
    );

    let told = world.told(("SecurityBlock", &ended), 1)?;
    assert_eq!(told.event.actor_type, "System");
    assert_eq!(json!(told.before), json!({ "state": "Active" }));
    assert_eq!(json!(told.after), json!({ "state": "Expired" }));
    assert_eq!(world.audit.updates().len(), 1);
    Ok(())
}
