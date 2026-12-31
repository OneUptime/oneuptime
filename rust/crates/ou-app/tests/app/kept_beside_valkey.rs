//! What may not be lost is in PostgreSQL beside a Valkey too, so one that is emptied, away or
//! taken out of the settings takes none of it along (#18722).

use std::collections::HashSet;
use std::time::Duration;

use chrono::{TimeDelta, Utc};
use ou_admin::fleet_processes::{process_seen_now, FLEET_PROCESSES_KEY};
use ou_app::features::Composition;
use ou_app::kept_keys::KEPT_IN_POSTGRES;
use ou_app::left_in_valkey::Approvals;
use ou_cache::{AtomicCacheBackend, CacheBackend, CacheStructures, ValkeyCacheBackend};
use ou_domain_incidents::policy_runs::in_flight::{cache_key, LEVELS_IN_FLIGHT_NAMESPACE};
use ou_mcp::AGENT_WEBHOOK_STORE_NAMESPACE;
use ou_telemetry::openstack_log_defaults::remembered_key;
use ou_telemetry_jobs::rum::tombstone::{
    erased_sessions_key, read_erased_session_ids, write_erasure_tombstones,
};
use ou_testkit::service_url;
use ou_workflow::approval_storage::{list_key, request_key};
use ou_workflow::ApprovalStorage;
use serde_json::json;
use sqlx::PgPool;
use url::Url;
use uuid::Uuid;

use crate::support::{composition, on_a_stack_of_its_own, Services, TestResult, LIMIT};

const ENCRYPTION_SECRET: &str = concat!("kept-beside-valkey-", "0123456789");
pub const A_WHILE: Duration = Duration::from_secs(10 * 60);

/// A connection to database `number` of the test's Valkey that reads and writes there whatever the
/// key.
pub async fn valkey_itself(number: u8) -> TestResult<ValkeyCacheBackend> {
    let url = service_url("OU_TEST_VALKEY_URL")?.ok_or("no Valkey")?;
    let mut url = Url::parse(&url)?;
    url.set_path(&number.to_string());
    Ok(ValkeyCacheBackend::connect(url.as_str()).await?)
}

/// The number of a database of the test's Valkey that no other run of these tests has now. It is
/// empty: a run that failed leaves there what it wrote, the mark of its copy too, with which the
/// next one would take that Valkey for an older one and nothing of it over.
pub async fn database_of_its_own() -> TestResult<u8> {
    for number in 4..=8 {
        let valkey = valkey_itself(number).await?;
        let taken = "a-test-of-the-app-has-this-database";
        let is_free = valkey.set_if_absent(taken, "1".to_string(), LIMIT * 4);
        if is_free.await? {
            for key in valkey.keys_starting_with("").await? {
                if key != taken {
                    valkey.delete(&key).await?;
                }
            }
            return Ok(number);
        }
    }
    Err("other tests have every database".into())
}

/// A server on the test's datastores, with the Valkey database `number` or without a Valkey.
pub async fn server(services: &Services, number: Option<u8>) -> TestResult<Composition> {
    let database = number.unwrap_or_default().to_string();
    let mut settings = vec![
        ("ENCRYPTION_SECRET", ENCRYPTION_SECRET),
        ("VALKEY_DB", database.as_str()),
    ];
    if number.is_none() {
        settings.push(("VALKEY_HOST", ""));
    }
    let server = composition(services, &settings).await?;
    assert_eq!(server.datastores.cache.is_some(), number.is_some());
    Ok(server)
}

/// Waits until `server` has moved what an older release left.
async fn moved(server: &Composition) -> TestResult {
    let left = server.datastores.left_in_valkey.clone();
    let left = left.ok_or("this server has no Valkey")?;
    tokio::time::timeout(LIMIT, left.finish(server.gate.clone())).await?;
    Ok(())
}

/// Makes the database one that a release of a year ago made, and this one has just taken over.
pub async fn made_by_an_older_release(pool: &PgPool) -> TestResult {
    sqlx::raw_sql(
        r#"UPDATE "GlobalConfig" SET "createdAt" = NOW() - INTERVAL '1 year';
           INSERT INTO "ou_schema_migrations" ("name", "timestamp", "appliedAt")
           VALUES ('First1', 1, NOW())
           ON CONFLICT ("name") DO UPDATE SET "appliedAt" = EXCLUDED."appliedAt""#,
    )
    .execute(pool)
    .await?;
    Ok(())
}

#[test]
fn a_valkey_that_loses_all_it_holds_takes_nothing_along_that_must_be_kept() -> TestResult {
    on_a_stack_of_its_own(|| async {
        let Some(services) = Services::start().await? else {
            return Ok(());
        };
        let run = Uuid::new_v4().to_string();
        let keys = Vec::from_iter(
            KEPT_IN_POSTGRES
                .iter()
                .map(|namespace| cache_key(namespace, &run)),
        );
        let first = server(&services, Some(0)).await?;
        let cache = first.datastores.cache_backend();
        for key in &keys {
            cache.set(key, run.clone(), A_WHILE).await?;
        }
        write_erasure_tombstones(&*cache, &run, std::slice::from_ref(&run)).await?;
        drop(first);

        let valkey = valkey_itself(0).await?;
        let there = valkey.get_many(&keys).await?;
        assert_eq!(
            there,
            vec![None; keys.len()],
            "Valkey holds some of {keys:?}"
        );
        let there = valkey.set_members(&erased_sessions_key(&run)).await?;
        assert!(there.is_empty(), "Valkey holds {there:?}");

        for number in [Some(0), None] {
            let next = server(&services, number).await?;
            let cache = next.datastores.cache_backend();
            for key in &keys {
                assert_eq!(cache.get(key).await?.as_ref(), Some(&run), "{key}");
            }
            let erased = read_erased_session_ids(&*cache, &run).await?;
            assert_eq!(erased, HashSet::from([run.clone()]));
        }
        Ok(())
    })
}

/// An older release kept all this in Valkey alone. While one of its servers runs beside a new one,
/// what one claims the other knows. Then it is moved, once.
#[test]
fn what_an_older_release_kept_in_valkey_alone_is_moved_when_none_of_its_servers_runs() -> TestResult
{
    on_a_stack_of_its_own(|| async {
        let Some(services) = Services::start().await? else {
            return Ok(());
        };
        let pool = services.db.connect().await?;
        made_by_an_older_release(&pool).await?;
        let number = database_of_its_own().await?;
        let valkey = valkey_itself(number).await?;

        let project = Uuid::new_v4().to_string();
        let page = cache_key(LEVELS_IN_FLIGHT_NAMESPACE, &project);
        let other_page = cache_key(LEVELS_IN_FLIGHT_NAMESPACE, &Uuid::new_v4().to_string());
        let webhooks = cache_key(AGENT_WEBHOOK_STORE_NAMESPACE, &project);
        let filters = remembered_key(&project);
        let signed_with = concat!("whsec-", "of-a-test");
        for (key, value) in [
            (&page, "under way"),
            (&webhooks, signed_with),
            (&filters, "1"),
        ] {
            valkey.set(key, value.to_string(), A_WHILE).await?;
        }
        write_erasure_tombstones(&valkey, &project, &["erased".to_string()]).await?;
        let now = Utc::now();
        let request = json!({
            "approvalId": "run-1:approve", "projectId": project, "workflowId": "workflow-1",
            "workflowLogId": "run-1", "nodeId": "approve", "title": "Deploy", "summary": "Deploy",
            "riskLevel": "High", "status": "Pending", "requiredApprovals": 1,
            "receivedApprovals": 0, "approverUserIds": [], "enforceSeparationOfDuties": false,
            "planFingerprint": "0123456789abcdef", "createdAt": now,
            "expiresAt": now + TimeDelta::minutes(10), "revision": 1,
        });
        let approval = "run-1:approve";
        let listed = json!([approval]).to_string();
        for (key, value) in [
            (request_key(&project, approval), request.to_string()),
            (list_key(&project), listed),
        ] {
            valkey.set(&key, value, A_WHILE).await?;
        }

        // One of its servers still runs, and one of its probes, which may do so for years.
        let running = |role: &str| {
            process_seen_now(role, "web-1", Some("18.7.6"), None, None, now).ok_or("no process")
        };
        let (older, probe) = (running("app")?, running("probe")?);
        for process in [&older, &probe] {
            let entry = serde_json::to_string(process)?;
            valkey
                .hash_set_with_expiry(FLEET_PROCESSES_KEY, &process.field(), &entry, A_WHILE)
                .await?;
        }
        let first = server(&services, Some(number)).await?;
        let second = server(&services, Some(number)).await?;
        for server in [&first, &second] {
            let cache = server.datastores.atomic_cache();
            let claimed = cache.set_if_absent(&page, "again".to_string(), A_WHILE);
            assert!(!claimed.await?, "it is under way on the older server");
        }
        let cache = first.datastores.cache_backend();
        cache.set(&other_page, "new".to_string(), A_WHILE).await?;
        let seen = valkey.get(&other_page).await?;
        assert_eq!(seen.as_deref(), Some("new"), "the older server knows it");
        // A recording that either of them erased comes back on neither.
        write_erasure_tombstones(&*cache, &project, &["erased here".to_string()]).await?;
        let erased = HashSet::from(["erased", "erased here"].map(str::to_string));
        assert_eq!(read_erased_session_ids(&valkey, &project).await?, erased);
        assert_eq!(read_erased_session_ids(&*cache, &project).await?, erased);
        let sessions = erased_sessions_key(&project);
        assert!(cache.set_contains(&sessions, "erased").await?);

        // It stops, and the first to find that moves all. The other knows it at once.
        valkey
            .hash_delete(FLEET_PROCESSES_KEY, &[older.field()])
            .await?;
        moved(&first).await?;
        for (key, value) in [
            (&page, "under way"),
            (&other_page, "new"),
            (&webhooks, signed_with),
        ] {
            assert_eq!(valkey.get(key).await?, None, "{key} is still in Valkey");
            for server in [&first, &second] {
                let kept = server.datastores.cache_backend().get(key).await?;
                assert_eq!(kept.as_deref(), Some(value), "{key}");
            }
        }
        let written: String =
            sqlx::query_scalar(r#"SELECT "value" FROM "ou_kept_values" WHERE "key" = $1"#)
                .bind(&webhooks)
                .fetch_one(&pool)
                .await?;
        assert!(!written.contains(signed_with), "a secret is not sealed");
        let left = first.datastores.left_in_valkey.clone().ok_or("no Valkey")?;
        let approvals = Approvals::new(left);
        assert_eq!(approvals.get_pending_ids(&project).await?, [approval]);
        assert!(approvals.get_entry(&project, approval).await?.is_some());

        // What an older release would do wrong without, should it come back, is there for it too.
        assert!(valkey.get(&filters).await?.is_some());
        assert_eq!(read_erased_session_ids(&valkey, &project).await?, erased);

        // Nothing that was used up since comes back with the next start, and what a release that
        // did come back wrote is moved as well.
        first.datastores.atomic_cache().take(&page).await?;
        let last_page = cache_key(LEVELS_IN_FLIGHT_NAMESPACE, &Uuid::new_v4().to_string());
        valkey.set(&last_page, "later".to_string(), A_WHILE).await?;
        drop((first, second));
        let next = server(&services, Some(number)).await?;
        moved(&next).await?;
        drop(next);

        let without = server(&services, None).await?;
        let cache = without.datastores.cache_backend();
        for (key, value) in [
            (&page, None),
            (&other_page, Some("new")),
            (&last_page, Some("later")),
            (&webhooks, Some(signed_with)),
            (&filters, Some("1")),
        ] {
            assert_eq!(cache.get(key).await?.as_deref(), value, "{key}");
        }
        assert_eq!(read_erased_session_ids(&*cache, &project).await?, erased);
        let stay = [filters, erased_sessions_key(&project)];
        for key in stay.iter().map(String::as_str).chain([FLEET_PROCESSES_KEY]) {
            valkey.delete(key).await?;
        }
        pool.close().await;
        Ok(())
    })
}
