//! `ResourceRules:ApplyToNewResource` run as the worker runs it: a new resource whose maker did not
//! get to its project's label and owner rules takes them from the job that was written with it
//! (#18851).

use super::fixtures::{deps, run_waiting_jobs, TestResult};
use ou_jobs::PgJobQueue;
use ou_model_hooks::resource_rules::testing::{ruled, rules_for_every_new, seed, took};
use ou_model_hooks::resource_rules::{queue_rules_of_discovered_resource, APPLY_RULES_JOB};
use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;

const PROJECT: &str = "11111111-1111-4111-8111-111111111111";

/// The host `id`, whose maker went no further than to write it with its job.
async fn queue(pool: &PgPool, id: &str) -> Result<(), sqlx::Error> {
    let mut transaction = pool.begin().await?;
    queue_rules_of_discovered_resource(&mut transaction, "Host", PROJECT, id).await?;
    transaction.commit().await
}

/// The job is tried again while the rules cannot be read, and is done once they are applied, or
/// where the resource is gone.
#[tokio::test]
async fn a_new_resource_takes_its_projects_rules_from_its_job() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (deps, _cache) = deps(&pool, Vec::new());
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    let project = json!({ "_id": PROJECT, "name": "Acme", "slug": "acme" });
    seed(&pool, PROJECT, "Project", project).await?;
    let rules = rules_for_every_new(&pool, PROJECT, "Host").await?;
    let host = json!({ "name": "web-1", "hostIdentifier": "web-1" });
    let host = seed(&pool, PROJECT, "Host", host).await?;
    queue(&pool, &host).await?;

    sqlx::raw_sql(r#"ALTER TABLE "HostOwnerRule" RENAME TO "Away""#)
        .execute(&pool)
        .await?;
    let (went_well, failed) = run_waiting_jobs(&deps, APPLY_RULES_JOB).await?;
    assert_eq!((went_well, failed.len()), (0, 1), "{failed:?}");
    sqlx::raw_sql(r#"ALTER TABLE "Away" RENAME TO "HostOwnerRule""#)
        .execute(&pool)
        .await?;
    let (went_well, failed) = run_waiting_jobs(&deps, APPLY_RULES_JOB).await?;
    assert_eq!((went_well, failed.len()), (1, 0), "{failed:?}");
    assert_eq!(ruled(&pool, "Host", &host).await?, took(&rules));

    queue(&pool, &Uuid::new_v4().to_string()).await?;
    let (went_well, failed) = run_waiting_jobs(&deps, APPLY_RULES_JOB).await?;
    assert_eq!((went_well, failed.len()), (1, 0), "{failed:?}");
    Ok(())
}
