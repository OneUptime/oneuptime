//! A Valkey that starts empty, that an update turns off, or that is turned on again: the server
//! goes on with what may not be lost, and with what was counted (#18704).

use std::collections::{HashMap, HashSet, VecDeque};

use chrono::{TimeDelta, Utc};
use ou_admin::fleet_processes::{process_seen_now, FLEET_PROCESSES_KEY};
use ou_app::datastores::Datastores;
use ou_app::ingest::IncomingRequestStores;
use ou_app::kept_keys::copied_keys_start;
use ou_app::left_in_valkey::Approvals;
use ou_app::valkey_copy::copied_keys_in;
use ou_cache::{CacheBackend, CacheStructures, CopiedKey, CopiedValue, WholeValue};
use ou_db_pg::copied_values::COPIED_FROM_KEY;
use ou_db_pg::node_takeover::{left_in_valkey, NODE_QUEUES_READ};
use ou_domain_incidents::policy_runs::in_flight::cache_key;
use ou_mcp::AGENT_WEBHOOK_STORE_NAMESPACE;
use ou_monitor::incoming_request_stores::IncomingRequestPendingStore;
use ou_runtime::StartupGate;
use ou_telemetry::openstack_log_defaults::remembered_key;
use ou_telemetry_jobs::rum::tombstone::{read_erased_session_ids, write_erasure_tombstones};
use ou_workers::executors::data_migration_markers::record_marker;
use ou_workflow::approval_storage::{list_key, request_key};
use ou_workflow::ApprovalStorage;
use serde_json::json;
use uuid::Uuid;

use crate::kept_beside_valkey::{
    database_of_its_own, made_by_an_older_release, server, valkey_itself, A_WHILE,
};
use crate::support::{on_a_stack_of_its_own, Services, TestResult, LIMIT};
use crate::workers::way_to_valkey;

/// A key of each kind of count.
fn counts() -> Vec<String> {
    copied_keys_start()
        .map(|start| format!("{start}-1"))
        .collect()
}

async fn set_all(cache: &dyn CacheBackend, keys: &[String], value: &str) -> TestResult {
    for key in keys {
        cache.set(key, value.to_string(), A_WHILE).await?;
    }
    Ok(())
}

#[test]
fn what_is_counted_in_a_valkey_is_known_when_it_starts_empty_is_turned_off_and_on_again(
) -> TestResult {
    on_a_stack_of_its_own(|| async {
        let Some(services) = Services::start().await? else {
            return Ok(());
        };
        let number = database_of_its_own().await?;
        let valkey = valkey_itself(number).await?;
        let keys = counts();
        let [counted_on, deleted, ..] = &keys[..] else {
            return Err("there are few kinds of counts".into());
        };
        let first = server(&services, Some(number)).await?;
        let copy = first.datastores.valkey_copy(&first.env).ok_or("no copy")?;
        copy.take_back().await;
        set_all(&valkey, &keys, "1").await?;
        copy.write().await?;

        // It starts empty.
        for key in keys.iter().map(String::as_str).chain([COPIED_FROM_KEY]) {
            valkey.delete(key).await?;
        }
        copy.write().await?;
        assert_eq!(copied_keys_in(&valkey).await?.len(), keys.len());
        for key in &keys {
            assert_eq!(valkey.get(key).await?.as_deref(), Some("1"), "{key}");
        }

        // It is turned off.
        valkey.set(counted_on, "2".to_string(), A_WHILE).await?;
        valkey.delete(deleted).await?;
        copy.write_the_last().await;
        drop(first);
        let without = server(&services, None).await?;
        let own = without.datastores.cache_copy(&without.env);
        let own = own.ok_or("no copy")?;
        own.take_back().await;
        let cache = without.datastores.cache_backend();
        for key in &keys {
            let expected = if key == counted_on {
                Some("2")
            } else {
                (key != deleted).then_some("1")
            };
            assert_eq!(cache.get(key).await?.as_deref(), expected, "{key}");
        }
        cache.set(counted_on, "3".to_string(), A_WHILE).await?;
        own.write_the_last().await;
        // What this Valkey holds is older now.
        copy.write().await?;
        drop(without);

        // It is turned on again.
        let again = server(&services, Some(number)).await?;
        let copy = again.datastores.valkey_copy(&again.env).ok_or("no copy")?;
        copy.take_back().await;
        let cache = again.datastores.cache_backend();
        assert_eq!(cache.get(counted_on).await?.as_deref(), Some("3"));
        // What is counted there now stays with the next start.
        cache.set(counted_on, "4".to_string(), A_WHILE).await?;
        copy.take_back().await;
        assert_eq!(cache.get(counted_on).await?.as_deref(), Some("4"));

        for key in keys.iter().map(String::as_str).chain([COPIED_FROM_KEY]) {
            valkey.delete(key).await?;
        }
        Ok(())
    })
}

/// With Docker Compose the update from a release up to 18.7 leaves the settings of the new server
/// without a Valkey, and the old one running. All that only this one holds is taken over, and then
/// nobody misses it.
#[test]
fn the_valkey_of_the_release_before_is_taken_over_before_it_is_removed() -> TestResult {
    on_a_stack_of_its_own(|| async {
        let Some(services) = Services::start().await? else {
            return Ok(());
        };
        let pool = services.db.connect().await?;
        assert_eq!(left_in_valkey(&pool).await?, [""; 0], "a new installation");
        made_by_an_older_release(&pool).await?;
        assert_eq!(left_in_valkey(&pool).await?, ["values", "queues"]);
        let number = database_of_its_own().await?;
        let valkey = valkey_itself(number).await?;
        let database = number.to_string();
        let beside = async |port: &str| -> TestResult<Datastores> {
            let env = services.env(&[
                ("ENCRYPTION_SECRET", "a-valkey-that-is-turned-off"),
                ("VALKEY_HOST", ""),
                ("VALKEY_PORT", port),
                ("VALKEY_DB", database.as_str()),
            ]);
            let datastores = Datastores::connect_beside(&env, LIMIT, &["127.0.0.1"]).await?;
            assert!(datastores.cache.is_none());
            if let Some(left_running) = datastores.valkey_copy(&env) {
                left_running.write_for_a_server_without_it().await;
            }
            let own = datastores.cache_copy(&env).ok_or("no copy")?;
            own.take_back().await;
            Ok(datastores)
        };

        // Somebody registered a webhook, deleted OpenStack's log filters, erased a session replay
        // and was asked for an approval. An Incoming Request monitor got a request.
        let project = Uuid::new_v4().to_string();
        let webhooks = cache_key(AGENT_WEBHOOK_STORE_NAMESPACE, &project);
        let filters = remembered_key(&project);
        write_erasure_tombstones(&valkey, &project, &["erased".to_string()]).await?;
        let now = Utc::now();
        let approval = "run-1:approve";
        let request = json!({
            "approvalId": approval, "projectId": project, "workflowId": "workflow-1",
            "workflowLogId": "run-1", "nodeId": "approve", "title": "Deploy", "summary": "Deploy",
            "riskLevel": "High", "status": "Pending", "requiredApprovals": 1,
            "receivedApprovals": 0, "approverUserIds": [], "enforceSeparationOfDuties": false,
            "planFingerprint": "0123456789abcdef", "createdAt": now,
            "expiresAt": now + TimeDelta::minutes(10), "revision": 1,
        });
        for (key, value) in [
            (webhooks.clone(), "a webhook".to_string()),
            (filters.clone(), "1".to_string()),
            (request_key(&project, approval), request.to_string()),
            (list_key(&project), json!([approval]).to_string()),
        ] {
            valkey.set(&key, value, A_WHILE).await?;
        }
        set_all(&valkey, &counts(), "1").await?;
        let monitor = IncomingRequestPendingStore::get_secret_key_hash(&project);
        let id = "request-1".to_string();
        let request = json!({ "secretKey": project }).to_string();
        for (kind, value) in [
            ("pending", WholeValue::List(VecDeque::from([id.clone()]))),
            (
                "pending-requests",
                WholeValue::Hash(HashMap::from([(id, request)])),
            ),
        ] {
            let key = format!("incoming-request:{kind}:{monitor}");
            let text = serde_json::to_string(&value)?;
            let value = Some(CopiedValue {
                text,
                left: A_WHILE,
            });
            valkey.take_over(vec![CopiedKey { key, value }]).await?;
        }
        let check = async |server: &Datastores| -> TestResult {
            let cache = server.cache_backend();
            assert_eq!(cache.get(&webhooks).await?.as_deref(), Some("a webhook"));
            assert_eq!(cache.get(&filters).await?.as_deref(), Some("1"));
            let erased = read_erased_session_ids(&*cache, &project).await?;
            assert_eq!(erased, HashSet::from(["erased".to_string()]));
            for key in counts() {
                assert_eq!(cache.get(&key).await?.as_deref(), Some("1"), "{key}");
            }
            Ok(())
        };

        // A Valkey that goes before anything is moved holds nobody up.
        let running = process_seen_now("app", "web-1", Some("18.7.6"), None, None, now);
        let running = running.ok_or("no process")?;
        let entry = serde_json::to_string(&running)?;
        valkey
            .hash_set_with_expiry(FLEET_PROCESSES_KEY, &running.field(), &entry, A_WHILE)
            .await?;
        let (port, is_open) = way_to_valkey(&services).await?;
        let early = beside(&port).await?;
        let cache = early.cache_backend();
        assert_eq!(cache.get(&webhooks).await?.as_deref(), Some("a webhook"));
        is_open.send(false)?;
        cache.set("a-key", "1".to_string(), A_WHILE).await?;
        assert_eq!(cache.get(&webhooks).await?, None);
        drop(early);
        valkey.delete(FLEET_PROCESSES_KEY).await?;

        let (port, is_open) = way_to_valkey(&services).await?;
        let server = beside(&port).await?;
        check(&server).await?;
        let requests = IncomingRequestStores::for_datastores(&server).pending;
        assert!(!requests.has_pending(&monitor).await?);
        let left = server.left_in_valkey.clone().ok_or("it was not found")?;
        assert!(left.found_running().is_some(), "its jobs are taken over");
        let gate = StartupGate::new("OneUptime", "the routes");
        tokio::time::timeout(LIMIT, left.clone().finish(gate)).await?;
        assert_eq!(left_in_valkey(&pool).await?, ["queues"]);
        assert!(requests.has_pending(&monitor).await?);
        record_marker(&pool, NODE_QUEUES_READ, Utc::now()).await?;
        assert_eq!(left_in_valkey(&pool).await?, [""; 0]);

        // It is removed, under the server that runs and before the next one starts.
        is_open.send(false)?;
        check(&server).await?;
        let approvals = Approvals::new(left);
        assert_eq!(approvals.get_pending_ids(&project).await?, [approval]);
        let own = services.env(&[("ENCRYPTION_SECRET", "a-valkey-that-is-turned-off")]);
        let copy = server.cache_copy(&own).ok_or("no copy")?;
        copy.write_the_last().await;
        drop(server);
        let next = beside(&port).await?;
        assert!(next.left_in_valkey.is_none(), "it is gone");
        check(&next).await?;

        for key in valkey.keys_starting_with("").await? {
            if key != "a-test-of-the-app-has-this-database" {
                valkey.delete(&key).await?;
            }
        }
        pool.close().await;
        Ok(())
    })
}
