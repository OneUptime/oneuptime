//! Node's `OpenStackEventEntries.test.ts`: what an event becomes, read by the real reading
//! of a notification.

use super::*;
use crate::inventory::openstack::notifications::{read_notification, LineContext};
use chrono::TimeZone;
use serde_json::Map;

const INSTANCE: &str = "1cd8b1e6-41ab-4e40-a4c6-b8b1a7d1f9f0";
const USER: &str = "0123456789abcdef0123456789abcdef";
const CLOUD_ID: &str = "7b1f8a52-1d55-4c39-9a0e-6d1b0f2f6a11";

/// What a server without Valkey keeps a copy of is named by how the keys start (#17582).
#[test]
fn a_copy_is_kept_of_all_that_is_remembered_of_events() {
    for namespace in [
        FEED_NAMESPACE,
        PENDING_NAMESPACE,
        NOTIFIED_NAMESPACE,
        PROBE_ACTION_NAMESPACE,
        VERSIONED_NAMESPACE,
    ] {
        assert!(namespace.starts_with(EVENT_KEYS_START), "{namespace}");
    }
}

fn at(minute: u32) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 10, 30, 10, minute, 0)
        .single()
        .unwrap_or_default()
}

fn recorded_of(event_type: &str, fields: Value, more: Value) -> Result<RecordedEvent, String> {
    let mut message = json!({
        "event_type": event_type,
        "message_id": "m-1",
        "publisher_id": "nova-compute:compute-01",
        "priority": "INFO",
        "timestamp": "2026-10-30 10:00:00.000000",
        "payload": { "nova_object.data": fields },
    });
    if let (Some(message), Some(more)) = (message.as_object_mut(), more.as_object()) {
        for (key, value) in more {
            message.insert(key.clone(), value.clone());
        }
    }
    let event = read_notification(&message, &LineContext::default())
        .ok_or_else(|| format!("{message} is a notification"))?;
    Ok(RecordedEvent {
        event,
        time: at(0),
        region: "RegionOne".to_string(),
        service: "nova-compute".to_string(),
        host: "compute-01".to_string(),
    })
}

fn instance_fields() -> Value {
    json!({
        "uuid": INSTANCE,
        "display_name": "web-1",
        "host": "compute-01",
        "node": "compute-01.example.internal",
        "action_initiator_user": USER,
        "action_initiator_project": "project-id",
        "request_id": "req-1",
    })
}

fn entry_of(recorded: &RecordedEvent) -> ParsedChangeEventEntry {
    change_entry(recorded, CLOUD_ID, "production")
}

fn says(entry: &ParsedChangeEventEntry, key: &str) -> String {
    entry.attributes.get(key).cloned().unwrap_or_default()
}

/// A request may bring hundreds of thousands of notifications, each with a copy of the names in
/// its resource's attributes, and they are kept until all of its logs are stored.
#[test]
fn little_is_kept_of_a_batchs_notifications() -> Result<(), String> {
    let event = recorded_of("instance.create.end", instance_fields(), json!({}))?.event;
    let attributes: BTreeMap<String, String> = [
        CLOUD_LOG_ATTRIBUTE,
        "resource.openstack.region.name",
        EVENT_SERVICE_ATTRIBUTE,
        EVENT_HOST_ATTRIBUTE,
    ]
    .map(|key| (key.to_string(), "n".repeat(100_000)))
    .into();
    let mut buffer = EventBuffer::new();
    for _ in 0..10_010 {
        buffer.push(CLOUD_ID, &attributes, event.clone(), at(0));
    }
    let (_, entry) = buffer.into_entries().next().ok_or("no cloud")?;
    assert_eq!(entry.events.len(), 10_000);
    let kept = &entry.events[0];
    for name in [&entry.cloud_name, &kept.region, &kept.service, &kept.host] {
        assert_eq!(name.len(), 512);
    }
    Ok(())
}

#[test]
fn an_event_as_a_change_event() -> Result<(), String> {
    let entry = entry_of(&recorded_of(
        "instance.live_migration_post.end",
        instance_fields(),
        json!({}),
    )?);
    assert_eq!(entry.event_type, "openstack-event");
    assert_eq!(entry.time, Some(at(0)));
    assert_eq!(entry.title, "Instance web-1: live migrated");
    // About the cloud, so an incident linked to the cloud sees it.
    assert_eq!(says(&entry, "oneuptime.resource.type"), "OpenStackCloud");
    assert_eq!(says(&entry, "oneuptime.resource.id"), CLOUD_ID);
    assert_eq!(says(&entry, "oneuptime.change.source"), "openstack");
    // Read apart from a project's deploys.
    assert_eq!(says(&entry, "cloud.provider"), "openstack");
    // The part, by the labels its charts are filtered by.
    assert_eq!(says(&entry, "cloud.resource_id"), INSTANCE);
    assert_eq!(says(&entry, "id"), INSTANCE);
    assert_eq!(says(&entry, "hostname"), "compute-01.example.internal");
    assert_eq!(says(&entry, "openstack.event.part_kind"), "Instance");
    assert_eq!(says(&entry, "oneuptime.cloud.resource_name"), "web-1");
    // The cloud both ways a chart of it can be filtered.
    assert_eq!(says(&entry, "openstack.cloud.name"), "production");
    assert_eq!(says(&entry, "resource.openstack.cloud.name"), "production");
    assert_eq!(says(&entry, "cloud.region"), "RegionOne");
    // Who, and in which request.
    assert_eq!(says(&entry, "oneuptime.cloud.actor"), USER);
    assert_eq!(says(&entry, "openstack.request_id"), "req-1");
    assert_eq!(says(&entry, "openstack.instance_id"), INSTANCE);
    assert_eq!(says(&entry, "oneuptime.cloud.event_id"), "m-1");
    // The machine by its short name, for its Feed tab.
    assert_eq!(says(&entry, "openstack.host"), "compute-01");
    assert_eq!(says(&entry, "oneuptime.change.status"), "succeeded");
    Ok(())
}

#[test]
fn what_failed_says_so_and_why() -> Result<(), String> {
    let mut fields = instance_fields();
    if let Some(fields) = fields.as_object_mut() {
        fields.insert(
            "fault".to_string(),
            json!({ "nova_object.data": {
                "exception": "BuildAbortException",
                "exception_message": "Build aborted",
            } }),
        );
    }
    let failed = entry_of(&recorded_of(
        "instance.create.error",
        fields,
        json!({ "priority": "ERROR" }),
    )?);
    assert_eq!(says(&failed, "oneuptime.change.status"), "failed");
    assert_eq!(failed.description, "Build aborted");
    assert_eq!(
        says(&failed, "openstack.event.exception"),
        "BuildAbortException"
    );
    Ok(())
}

#[test]
fn a_compute_service_s_says_which_on_which_machine() -> Result<(), String> {
    let service = entry_of(&recorded_of(
        "service.update",
        json!({ "binary": "nova-compute", "host": "compute-01", "disabled": true }),
        json!({}),
    )?);
    assert_eq!(says(&service, "openstack.service"), "nova-compute");
    assert_eq!(says(&service, "openstack.host"), "compute-01");
    assert_eq!(says(&service, "hostname"), "compute-01");
    Ok(())
}

#[test]
fn an_empty_value_is_left_out_and_the_record_s_machine_stands_in() -> Result<(), String> {
    let quiet = entry_of(&recorded_of(
        "aggregate.add_host.end",
        json!({ "name": "rack-1" }),
        json!({ "publisher_id": "nova-api", "message_id": "" }),
    )?);
    for (key, value) in &quiet.attributes {
        assert!(!value.is_empty(), "{key} is stored empty");
    }
    let mut no_host = recorded_of(
        "volume.attach.end",
        json!({}),
        json!({ "publisher_id": "cinder" }),
    )?;
    no_host.service = "cinder-volume".to_string();
    no_host.host = "storage-01".to_string();
    assert_eq!(says(&entry_of(&no_host), "openstack.host"), "storage-01");
    Ok(())
}

#[test]
fn an_event_as_a_line_on_the_feed() -> Result<(), String> {
    let line = feed_line(&recorded_of(
        "instance.power_off.end",
        instance_fields(),
        json!({}),
    )?)
    .into_string();
    for part in [
        "Instance web-1: stopped",
        USER,
        "instance.power_off.end",
        "🔔",
    ] {
        assert!(line.contains(part), "{part} in {line}");
    }
    let failure = feed_line(&recorded_of(
        "instance.create.error",
        instance_fields(),
        json!({ "priority": "ERROR" }),
    )?)
    .into_string();
    assert!(failure.contains('❌'), "{failure}");

    // A name anyone can set cannot write Markdown into the feed.
    let named = feed_line(&recorded_of(
        "instance.power_off.end",
        json!({ "uuid": INSTANCE, "display_name": "[click](https://example.com) **bold** <img src=x>" }),
        json!({}),
    )?)
    .into_string();
    assert!(!named.contains("[click](https://example.com)"), "{named}");
    assert!(!named.contains("**bold**"), "{named}");

    assert!(feed_summary_line(12).into_string().contains("12"));
    Ok(())
}

#[test]
fn which_events_a_feed_shows() -> Result<(), String> {
    let base = recorded_of("instance.power_off.end", instance_fields(), json!({}))?;
    let event_at = |minute: u32, outcome: Outcome| {
        let mut recorded = base.clone();
        recorded.event.outcome = outcome;
        recorded.time = at(minute);
        recorded
    };
    let in_order = [
        event_at(2, Outcome::Succeeded),
        event_at(1, Outcome::Succeeded),
    ];
    let (chosen, left_out) = choose_feed_events(&in_order, 5);
    assert_eq!(left_out, 0);
    assert_eq!(chosen.first().map(|recorded| recorded.time), Some(at(1)));

    let crowded = [
        event_at(1, Outcome::Succeeded),
        event_at(2, Outcome::Succeeded),
        event_at(3, Outcome::Failed),
        event_at(4, Outcome::Failed),
    ];
    let (chosen, left_out) = choose_feed_events(&crowded, 2);
    assert_eq!(left_out, 2);
    assert!(chosen
        .iter()
        .all(|recorded| recorded.event.outcome == Outcome::Failed));

    let (chosen, _) = choose_feed_events(&in_order, 0);
    assert!(chosen.is_empty());
    Ok(())
}

#[test]
fn the_newest_change_of_each_part_is_what_the_update_wants() -> Result<(), String> {
    let mut first = recorded_of("instance.power_off.end", instance_fields(), json!({}))?;
    first.time = at(1);
    let mut second = first.clone();
    second.time = at(3);
    let mut older = first.clone();
    older.time = at(2);
    let deleted = recorded_of("instance.delete.end", instance_fields(), json!({}))?;
    let service = recorded_of(
        "service.update",
        json!({ "binary": "nova-compute", "host": "compute-01", "disabled": true }),
        json!({}),
    )?;
    let changes = to_state_changes(&[first, second, older, deleted, service]);
    assert_eq!(
        changes,
        vec![
            StateChange {
                kind: "Instance".to_string(),
                external_id: INSTANCE.to_string(),
                binary: String::new(),
                host: String::new(),
                at: at(3),
            },
            StateChange {
                kind: "Service".to_string(),
                external_id: String::new(),
                binary: "nova-compute".to_string(),
                host: "compute-01".to_string(),
                at: at(0),
            },
        ]
    );
    let stored = changes[0].to_json();
    assert_eq!(StateChange::from_json(&stored).as_ref(), Some(&changes[0]));
    assert_eq!(StateChange::from_json(&Value::Object(Map::new())), None);
    Ok(())
}

#[tokio::test]
async fn a_cloud_s_changes_are_recorded_and_wait_for_their_part_with_valkey_and_without(
) -> Result<(), Box<dyn std::error::Error>> {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    for cache in ou_cache::testing::each_server_cache().await? {
        eprintln!("on {cache:?}");
        crate::server_cache::configure(Arc::clone(&cache));
        changes_are_recorded_and_wait_for_their_part(&pool, cache).await?;
    }
    Ok(())
}

async fn changes_are_recorded_and_wait_for_their_part(
    pool: &PgPool,
    cache: Arc<dyn ServerCache>,
) -> Result<(), Box<dyn std::error::Error>> {
    let project_id = Uuid::new_v4();
    let cloud_id = Uuid::new_v4();
    ou_model_hooks::resource_rules::testing::seed(
        pool,
        &project_id.to_string(),
        "Project",
        json!({ "_id": project_id, "name": "OS Events" }),
    )
    .await?;
    ou_model_hooks::resource_rules::testing::seed(
        pool,
        &project_id.to_string(),
        "OpenStackCloud",
        json!({
            "_id": cloud_id,
            "projectId": project_id,
            "name": "prod-cloud",
        }),
    )
    .await?;
    let now = Utc::now();
    let svc_res_id = Uuid::new_v4();
    ou_model_hooks::resource_rules::testing::seed(
        pool,
        &project_id.to_string(),
        "OpenStackResource",
        json!({
            "_id": svc_res_id,
            "projectId": project_id,
            "openStackCloudId": cloud_id,
            "kind": kind::SERVICE,
            "externalId": "RegionOne:nova-compute:compute-01",
            "name": "nova-compute",
            "facts": { "host": "compute-01" },
            "lastSeenAt": now.to_rfc3339(),
        }),
    )
    .await?;

    let wal_dir = tempfile::tempdir()?;
    let wal_cfg =
        crate::wal_writer::WalBatcherConfig::new(ou_db_ch::WalConfig::new(wal_dir.path()));
    let wal_writer = crate::wal_writer::WalBatchWriter::open(wal_cfg)?;
    let sink = EventRecorder {
        pool,
        wal_writer: &wal_writer,
        cache: Arc::clone(&cache),
    };

    // Write both a matched Service state change AND an unmatched Instance state change (kept until its part is known).
    let mut svc_ev = recorded_of(
        "service.update",
        json!({ "binary": "nova-compute", "host": "compute-01", "disabled": true }),
        json!({}),
    )?;
    svc_ev.time = now;
    let mut inst_ev = recorded_of("instance.power_off.end", instance_fields(), json!({}))?;
    inst_ev.time = now;

    sink.write_state_changes(
        &project_id.to_string(),
        &cloud_id.to_string(),
        &[svc_ev.clone(), inst_ev.clone()],
        now,
    )
    .await?;

    let svc_changed: Option<DateTime<Utc>> =
        sqlx::query_scalar(r#"SELECT "stateChangedAt" FROM "OpenStackResource" WHERE "_id" = $1"#)
            .bind(svc_res_id)
            .fetch_one(pool)
            .await?;
    assert!(svc_changed.is_some());

    // Write more than FEED_LINES_PER_BATCH events so left_out > 0 and feed_summary_line is written!
    let mut many_events = Vec::new();
    for idx in 0..(FEED_LINES_PER_BATCH + 3) {
        let mut ev = recorded_of(
            "service.update",
            json!({ "binary": "nova-compute", "host": format!("compute-{idx:02}"), "disabled": true }),
            json!({ "message_id": format!("msg-{idx}") }),
        )?;
        ev.time = now;
        many_events.push(ev);
    }
    sink.write_feed_lines(&project_id.to_string(), &cloud_id.to_string(), &many_events)
        .await?;
    // Duplicate batch is suppressed by FEED_RETRY_MEMORY key.
    sink.write_feed_lines(&project_id.to_string(), &cloud_id.to_string(), &many_events)
        .await?;
    // Also exercise change event WAL writing + older/probe dedupe filters.
    sink.write_change_events(
        &project_id.to_string(),
        &cloud_id.to_string(),
        "prod-cloud",
        &[svc_ev.clone()],
        now,
    )
    .await?;
    let _ = sink
        .without_older_form(&cloud_id.to_string(), vec![inst_ev.clone()])
        .await;
    let _ = sink
        .without_probe_repeats(&cloud_id.to_string(), vec![inst_ev])
        .await;

    // Apply pending state changes once before the Instance exists (they are kept),
    // then seed the Instance and apply again (drains them and deletes their key!).
    let key = cache_key(PENDING_NAMESPACE, &cloud_id.to_string());
    apply_pending_state_changes(pool, &project_id.to_string(), &cloud_id.to_string(), now).await;
    assert!(cache.get(&key).await?.is_some());

    let inst_res_id = Uuid::new_v4();
    ou_model_hooks::resource_rules::testing::seed(
        pool,
        &project_id.to_string(),
        "OpenStackResource",
        json!({
            "_id": inst_res_id,
            "projectId": project_id,
            "openStackCloudId": cloud_id,
            "kind": kind::INSTANCE,
            "externalId": INSTANCE,
            "name": "web-1",
            "lastSeenAt": now.to_rfc3339(),
        }),
    )
    .await?;
    apply_pending_state_changes(pool, &project_id.to_string(), &cloud_id.to_string(), now).await;

    let inst_changed: Option<DateTime<Utc>> =
        sqlx::query_scalar(r#"SELECT "stateChangedAt" FROM "OpenStackResource" WHERE "_id" = $1"#)
            .bind(inst_res_id)
            .fetch_one(pool)
            .await?;
    assert!(inst_changed.is_some());
    assert_eq!(cache.get(&key).await?, None);

    let _ = cache
        .delete(&cache_key(FEED_NAMESPACE, &format!("hour:{cloud_id}")))
        .await;
    let _ = cache
        .delete(&cache_key(VERSIONED_NAMESPACE, &cloud_id.to_string()))
        .await;
    let _ = cache
        .delete(&cache_key(NOTIFIED_NAMESPACE, &cloud_id.to_string()))
        .await;
    Ok(())
}
