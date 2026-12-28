use std::collections::HashSet;
use std::sync::Arc;

use ou_base_api::InMemoryAuthResolver;
use ou_code_host::declared_code::DeclaredCodeKind;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use uuid::Uuid;

use super::{find_git_ops_candidates, git_ops_declared_code};
use crate::auto_remediation::git_ops::{CommandGitOps, GitOpsController, RevertWatch};
use crate::billing::{AiBilling, RechargeGuard};
use crate::code_task::CodeTaskApiState;
use crate::daily_usage::AiDailyUsageCounter;
use crate::store::memory::InMemoryAiStore;
use crate::usage::AiUsage;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[test]
fn git_ops_declared_code_covers_none_and_every_controller() {
    let none = git_ops_declared_code(None);
    assert_eq!(none.kind, DeclaredCodeKind::GitOps);
    assert_eq!(none.name, "GitOps");
    assert_eq!(none.stack_name, None);

    let mk = |controller: GitOpsController, owner_kind: &str, owner_name: &str| CommandGitOps {
        controller,
        owner_kind: owner_kind.to_string(),
        owner_name: owner_name.to_string(),
        owner_namespace: Some("prod".to_string()),
        evidence: "annotation".to_string(),
        repository_hint: Some("acme/infra".to_string()),
        object_kind: "Deployment".to_string(),
        object_name: "api".to_string(),
        object_namespace: "payments".to_string(),
        puts_back: true,
        reconciles_on_its_own: true,
        summary: "reconciled".to_string(),
    };

    assert_eq!(
        git_ops_declared_code(Some(&mk(
            GitOpsController::ArgoCd,
            "Application",
            "api-app"
        )))
        .name,
        "Argo CD"
    );
    assert_eq!(
        git_ops_declared_code(Some(&mk(GitOpsController::Flux, "HelmRelease", "api-hr"))).name,
        "Flux HelmRelease"
    );
    assert_eq!(
        git_ops_declared_code(Some(&mk(GitOpsController::Flux, "Kustomization", "api-ks"))).name,
        "Flux"
    );
    let helm = git_ops_declared_code(Some(&mk(GitOpsController::Helm, "Release", "")));
    assert_eq!(helm.name, "Helm");
    assert_eq!(helm.stack_name, None);
}

#[tokio::test]
async fn find_git_ops_candidates_handles_hints_namespaces_and_watch_fallback() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = Uuid::new_v4();
    let suffix = project_id.simple().to_string();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'GO Proj', $2)"#,
    )
    .bind(project_id)
    .bind(format!("go-proj-{suffix}"))
    .execute(&pool)
    .await?;

    let db = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let store = Arc::new(InMemoryAiStore::new());
    let usage = AiUsage::new(
        store.clone(),
        store.clone(),
        store.clone(),
        AiDailyUsageCounter::without_valkey(),
        false,
    );
    let billing = AiBilling::new(store.clone(), RechargeGuard::without_valkey(), false, None);
    let state = CodeTaskApiState::new(
        Arc::new(InMemoryAuthResolver::new("test-secret")),
        db,
        pool.clone(),
        store.clone(),
        store,
        usage,
        billing,
    );

    let git_ops = CommandGitOps {
        controller: GitOpsController::ArgoCd,
        owner_kind: "Application".to_string(),
        owner_name: "checkout-prod".to_string(),
        owner_namespace: Some("argocd".to_string()),
        evidence: "label".to_string(),
        repository_hint: Some("acme/k8s-gitops".to_string()),
        object_kind: "Deployment".to_string(),
        object_name: "checkout".to_string(),
        object_namespace: "payments".to_string(),
        puts_back: true,
        reconciles_on_its_own: true,
        summary: "argocd".to_string(),
    };
    let watch = RevertWatch {
        kind: "Deployment".to_string(),
        name: "checkout-worker".to_string(),
        namespace: "payments".to_string(),
        deleted: false,
        fields: Vec::new(),
        more_fields: false,
        captured_at: "2026-06-01T00:00:00Z".to_string(),
        last_checked_at: None,
        put_back_at: None,
        put_back_fields: Vec::new(),
    };
    let allowed = HashSet::new();
    let candidates = find_git_ops_candidates(
        &state,
        project_id,
        Some(&git_ops),
        Some(&watch),
        Some(&allowed),
    )
    .await?;
    assert!(candidates.is_empty());

    // Fallback to watch name/namespace when git_ops is None
    let candidates2 = find_git_ops_candidates(&state, project_id, None, Some(&watch), None).await?;
    assert!(candidates2.is_empty());

    sqlx::query(r#"DELETE FROM "Project" WHERE "_id" = $1"#)
        .bind(project_id)
        .execute(&pool)
        .await?;
    Ok(())
}
