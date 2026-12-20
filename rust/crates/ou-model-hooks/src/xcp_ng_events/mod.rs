//! Server-side XCP-ng probe events, HA/master tracking, backup run & schedule evaluation,
//! host missing patches, OTLP log/metric builders, and pool assignment (`#10997`, `#14258`).
//!
//! Shared between `ou-ingest` (attaching `events` job state on `POST /probe/xcp-ng/work`)
//! and `ou-workers` (processing `probe-xcp-ng-collection` reports into OTLP logs, derived
//! metrics, pool columns, inventory backup/patch updates, and pool feed items).

pub mod catalog;
pub mod metrics;
pub mod processing;
pub mod records;
pub mod schedule;
pub mod store;
pub mod types;

pub use catalog::{
    get_message_definition, is_alerting_priority, is_feed_priority, is_message_clearable,
    message_severity_number, object_type_from_class, read_alarm_body, XcpNgAlarmReading,
    XcpNgMessageAlert, XcpNgMessageDefinition, XcpNgMessageObjectType,
};
pub use metrics::{
    decide_pool_assignment, is_pool_kept, is_stale_marker, prepare_probe_metrics,
    prepare_stale_markers, read_reported_pool_ids, read_reported_pools, read_resource_pool_id,
    ReportedXcpNgPool, XcpNgPoolAssignmentDecision, XcpNgPoolReadBy, XcpNgProbeMetricsPayload,
};
pub use processing::{
    process_pool_events, resolve_event_object, summarize_run_for_pool, ColumnPatch, XcpNgFeedLine,
    XcpNgPoolEventColumns, XcpNgPoolEventsInput, XcpNgPoolEventsOutput, XcpNgStoredPool,
    XcpNgStoredResource, XcpNgVmBackupUpdate, XcpNgVmIntervalUpdate,
};
pub use records::{
    build_backup_log_record, build_backup_resolved_log_record, build_cleared_log_record,
    build_derived_resource_metrics, build_event_resource_logs, build_message_log_record,
    describe_alarm, describe_backup_run, describe_message, get_event_record_time,
    list_failed_vm_names, parse_iso_timestamp, XcpNgDerivedHa, XcpNgDerivedHostPatches,
    XcpNgDerivedReadings, XcpNgDerivedVmBackup, XcpNgEventObject, XcpNgEventResource,
};
pub use schedule::{
    get_backup_grace_seconds, get_backup_job_interval_seconds, get_ha_verdict,
    is_vm_backup_overdue, list_xcp_ng_schedule_runs, parse_xcp_ng_cron, XcpNgCronSpec,
    XcpNgHaVerdict, XcpNgHaVerdictSource,
};
pub use store::{
    assign_pools_to_connection_pg, attach_events_jobs, attach_events_jobs_pg,
    collapse_vm_backup_updates, find_pool_identifiers_read_by_connection_pg, get_job_state,
    ingest_probe_events, prepare_pool_events, PgXcpNgPoolEventsStore, PgXcpNgProbeEventsPools,
    PoolAssignmentResult, XcpNgPoolEventsIngestInput, XcpNgPoolEventsIngestPool,
    XcpNgPoolEventsPreparation, XcpNgPoolEventsStore, XcpNgProbeEventsIngestInput,
    XcpNgProbeEventsOutcome, XcpNgProbeEventsPools, XcpNgProbeEventsQueue,
};
pub use types::{
    default_pool_name, normalize_pool_identifier, open_message_group_key, read_pool_event_state,
    short_identifier, XcpNgBackupJobInfo, XcpNgBackupRun, XcpNgBackupSchedule, XcpNgBackupStatus,
    XcpNgBackupVmResult, XcpNgBackupWatermark, XcpNgEventReadProblems, XcpNgEventSource,
    XcpNgEventsJobState, XcpNgEventsReport, XcpNgHostPatches, XcpNgMessageWatermark,
    XcpNgMissingPatch, XcpNgOpenBackupFailure, XcpNgOpenMessage, XcpNgPoolBackupJob,
    XcpNgPoolBackupProblemVm, XcpNgPoolBackupRunSummary, XcpNgPoolEventReadStatus,
    XcpNgPoolEventState, XcpNgPoolEventsJobState, XcpNgPoolEventsReport, XcpNgPoolMessage,
    XcpNgPoolState, XcpNgTrackedBackupRun, XCP_NG_EVENTS_SCOPE_NAME, XCP_NG_ID_ATTRIBUTE,
    XCP_NG_MAX_OPEN_BACKUP_FAILURES, XCP_NG_MAX_OPEN_MESSAGES_PER_POOL,
    XCP_NG_MAX_PATCHES_PER_HOST, XCP_NG_MAX_POOL_BACKUP_JOBS, XCP_NG_MAX_PROBLEM_VMS_PER_RUN,
    XCP_NG_MAX_RUNS_PER_POOL_JOB, XCP_NG_PATCH_CHECK_INTERVAL_MS, XCP_NG_POOL_ID_ATTRIBUTE,
    XCP_NG_POOL_NAME_ATTRIBUTE, XCP_NG_SCOPE_ATTRIBUTE, XEN_ORCHESTRA_NAME_ATTRIBUTE,
};

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use chrono::{TimeZone, Utc};
    use parking_lot::Mutex;
    use serde_json::{json, Value};
    use std::collections::{HashMap, HashSet};
    use std::sync::Arc;
    use uuid::Uuid;

    const PROD_UUID: &str = "b7569d99-30f8-178a-7d94-801de3e29b5b";
    const LAB_UUID: &str = "2ad2c2ec-1d43-4a5c-9c62-e8d0b6a4c3f1";
    const HOST_1: &str = "9c6c0b6e-4f2a-4a7e-8b1e-0d1f2a3b4c5d";
    const VM_WEB: &str = "e8a5b2c1-3d4e-4f5a-8b6c-7d8e9f0a1b2c";

    #[derive(Default)]
    struct MemoryStore {
        pools: Mutex<HashMap<Uuid, XcpNgStoredPool>>,
        inventories: Mutex<HashMap<Uuid, Vec<XcpNgStoredResource>>>,
        pool_writes: Mutex<Vec<(Uuid, XcpNgPoolEventColumns)>>,
        vm_backups: Mutex<Vec<XcpNgVmBackupUpdate>>,
        vm_intervals: Mutex<Vec<XcpNgVmIntervalUpdate>>,
        host_patches: Mutex<Vec<XcpNgHostPatches>>,
        feed: Mutex<Vec<XcpNgFeedLine>>,
        fail_writes_for: Mutex<HashSet<Uuid>>,
    }

    #[async_trait]
    impl XcpNgPoolEventsStore for MemoryStore {
        async fn read_pools(
            &self,
            _project_id: Uuid,
            ids: &[Uuid],
        ) -> Result<Vec<XcpNgStoredPool>, String> {
            let guard = self.pools.lock();
            Ok(ids.iter().filter_map(|id| guard.get(id).cloned()).collect())
        }

        async fn read_inventory(
            &self,
            _project_id: Uuid,
            pool_id: Uuid,
        ) -> Result<Vec<XcpNgStoredResource>, String> {
            Ok(self
                .inventories
                .lock()
                .get(&pool_id)
                .cloned()
                .unwrap_or_default())
        }

        async fn write_pool(
            &self,
            pool_id: Uuid,
            columns: &XcpNgPoolEventColumns,
        ) -> Result<(), String> {
            if self.fail_writes_for.lock().contains(&pool_id) {
                return Err("forced write failure".to_string());
            }
            self.pool_writes.lock().push((pool_id, columns.clone()));
            if let Some(pool) = self.pools.lock().get_mut(&pool_id) {
                if let ColumnPatch::Set(v) = columns.is_ha_enabled {
                    pool.is_ha_enabled = v;
                }
                if let ColumnPatch::Set(v) = columns.ha_host_failures_to_tolerate {
                    pool.ha_host_failures_to_tolerate = v;
                }
                if let ColumnPatch::Set(v) = columns.ha_plan_exists_for {
                    pool.ha_plan_exists_for = v;
                }
                if let ColumnPatch::Set(v) = columns.is_ha_overcommitted {
                    pool.is_ha_overcommitted = v;
                }
                if let ColumnPatch::Set(ref v) = columns.master_host_external_id {
                    pool.master_host_external_id = v.clone();
                }
                if let ColumnPatch::Set(v) = columns.patches_checked_at {
                    pool.patches_checked_at = Some(v);
                }
                if let ColumnPatch::Set(ref v) = columns.backup_jobs {
                    pool.backup_jobs = Some(v.clone());
                }
                pool.event_state = serde_json::to_value(&columns.event_state).ok();
            }
            Ok(())
        }

        async fn write_vm_backups(
            &self,
            _project_id: Uuid,
            _pool_id: Uuid,
            updates: &[XcpNgVmBackupUpdate],
        ) -> Result<(), String> {
            self.vm_backups.lock().extend(updates.iter().cloned());
            Ok(())
        }

        async fn write_vm_intervals(
            &self,
            _project_id: Uuid,
            _pool_id: Uuid,
            updates: &[XcpNgVmIntervalUpdate],
        ) -> Result<(), String> {
            self.vm_intervals.lock().extend(updates.iter().cloned());
            Ok(())
        }

        async fn write_host_patches(
            &self,
            _project_id: Uuid,
            _pool_id: Uuid,
            hosts: &[XcpNgHostPatches],
        ) -> Result<(), String> {
            self.host_patches.lock().extend(hosts.iter().cloned());
            Ok(())
        }

        async fn write_feed(
            &self,
            _project_id: Uuid,
            _pool_id: Uuid,
            lines: &[XcpNgFeedLine],
        ) -> Result<(), String> {
            self.feed.lock().extend(lines.iter().cloned());
            Ok(())
        }
    }

    struct StaticPools {
        pools: Vec<XcpNgPoolEventsIngestPool>,
        fail_for_connection: bool,
    }

    #[async_trait]
    impl XcpNgProbeEventsPools for StaticPools {
        async fn find_for_connection(
            &self,
            _project_id: Uuid,
            _connection_id: Uuid,
        ) -> Result<Vec<XcpNgPoolEventsIngestPool>, String> {
            if self.fail_for_connection {
                return Err("the database went away".to_string());
            }
            Ok(self.pools.clone())
        }

        async fn find_by_identifiers(
            &self,
            _project_id: Uuid,
            identifiers: &[String],
        ) -> Result<Vec<XcpNgPoolEventsIngestPool>, String> {
            Ok(self
                .pools
                .iter()
                .filter(|p| identifiers.contains(&p.pool_identifier))
                .cloned()
                .collect())
        }
    }

    struct RecordingQueue {
        store: Arc<MemoryStore>,
        order: Mutex<Vec<&'static str>>,
        logs: Mutex<Vec<Value>>,
        metrics: Mutex<Vec<Value>>,
        fail_logs: bool,
    }

    #[async_trait]
    impl XcpNgProbeEventsQueue for RecordingQueue {
        async fn queue_logs(
            &self,
            _project_id: Uuid,
            resource_logs: &[Value],
        ) -> Result<(), String> {
            assert!(
                self.store.pool_writes.lock().is_empty(),
                "logs must be queued before any pool write commits"
            );
            if self.fail_logs {
                return Err("the queue is down".to_string());
            }
            self.order.lock().push("logs");
            self.logs.lock().extend(resource_logs.iter().cloned());
            Ok(())
        }

        async fn queue_metrics(
            &self,
            _project_id: Uuid,
            resource_metrics: &[Value],
        ) -> Result<(), String> {
            assert!(
                self.store.pool_writes.lock().is_empty(),
                "metrics must be queued before any pool write commits"
            );
            self.order.lock().push("metrics");
            self.metrics.lock().extend(resource_metrics.iter().cloned());
            Ok(())
        }
    }

    fn stored_pool(id: Uuid, ident: &str, name: &str) -> XcpNgStoredPool {
        XcpNgStoredPool {
            xcp_ng_pool_id: id.to_string(),
            pool_identifier: ident.to_string(),
            name: name.to_string(),
            reported_name: Some(name.to_string()),
            xen_orchestra_name: None,
            is_ha_enabled: None,
            ha_host_failures_to_tolerate: None,
            ha_plan_exists_for: None,
            is_ha_overcommitted: None,
            master_host_external_id: None,
            backup_jobs: None,
            event_state: None,
            patches_checked_at: None,
        }
    }

    fn stored_resource(kind: &str, id: &str, name: &str) -> XcpNgStoredResource {
        XcpNgStoredResource {
            kind: kind.to_string(),
            external_id: id.to_string(),
            name: Some(name.to_string()),
            is_up: Some(true),
            is_enabled: Some(true),
            is_control_domain: Some(false),
            last_successful_backup_at: None,
            backup_interval_seconds: None,
            missing_patch_count: None,
        }
    }

    #[test]
    fn catalog_and_alarm_body_match_node_rules() {
        let crash = get_message_definition("VM_CRASHED", None);
        assert_eq!(crash.priority, 2);
        assert_eq!(crash.alert, XcpNgMessageAlert::VmCrashed);
        assert_eq!(crash.title, "VM crashed");
        assert!(is_message_clearable(crash.alert));

        let cert7 = get_message_definition("HOST_SERVER_CERTIFICATE_EXPIRING_07", None);
        assert_eq!(cert7.priority, 1);
        assert_eq!(cert7.alert, XcpNgMessageAlert::OtherAlarm);

        let master = get_message_definition("POOL_MASTER_TRANSITION", None);
        assert_eq!(master.alert, XcpNgMessageAlert::PoolMasterChanged);
        assert!(!is_message_clearable(master.alert));

        let unknown = get_message_definition("CUSTOM_PLUGIN_ALERT", None);
        assert_eq!(unknown.priority, 4);
        assert_eq!(unknown.title, "Custom plugin alert");
        assert_eq!(unknown.alert, XcpNgMessageAlert::None);

        let alarm = read_alarm_body(
            "value: 0.95\nconfig:\n<variable>\n<name value=\"cpu_usage\"/>\n</variable>",
        );
        assert_eq!(
            alarm,
            Some(XcpNgAlarmReading {
                variable: "cpu_usage".to_string(),
                value: Some(0.95),
            })
        );
        assert_eq!(
            alarm.as_ref().map(describe_alarm).as_deref(),
            Some("cpu_usage reached 95%")
        );
    }

    #[test]
    fn backup_schedule_and_overdue_handle_weekdays_and_dst() {
        let now = Utc.with_ymd_and_hms(2026, 3, 1, 0, 0, 0).single();
        assert!(now.is_some());
        let Some(now) = now else {
            return;
        };

        // Weekdays at 02:00 UTC -> Friday 02:00 to Monday 02:00 = 72 hours (259200s).
        let weekdays = vec![XcpNgBackupSchedule {
            schedule_id: "s1".to_string(),
            cron: "0 2 * * mon-fri".to_string(),
            timezone: Some("UTC".to_string()),
            enabled: true,
        }];
        assert_eq!(
            get_backup_job_interval_seconds(&weekdays, now),
            Some(72 * 3600)
        );

        // Nightly in Europe/Paris crosses autumn DST (25-hour night = 90000s).
        let paris = vec![XcpNgBackupSchedule {
            schedule_id: "s2".to_string(),
            cron: "0 2 * * *".to_string(),
            timezone: Some("Europe/Paris".to_string()),
            enabled: true,
        }];
        assert_eq!(
            get_backup_job_interval_seconds(&paris, now),
            Some(25 * 3600)
        );

        // 24h interval gets 6h grace (30h allowed).
        assert_eq!(get_backup_grace_seconds(86_400), 21_600);
        let ok_at = Utc.with_ymd_and_hms(2026, 3, 2, 5, 59, 0).single();
        let late_at = Utc.with_ymd_and_hms(2026, 3, 2, 6, 1, 0).single();
        if let (Some(ok_at), Some(late_at)) = (ok_at, late_at) {
            assert!(!is_vm_backup_overdue(Some(86_400), Some(now), None, ok_at));
            assert!(is_vm_backup_overdue(Some(86_400), Some(now), None, late_at));
        }
    }

    #[test]
    fn probe_metrics_and_stale_markers_strip_reserved_attrs_and_values() {
        let kept: HashSet<String> = [PROD_UUID.to_string()].into_iter().collect();
        let raw = vec![
            json!({
                "resource": {
                    "attributes": [
                        { "key": "xcp_ng.pool.id", "value": { "stringValue": PROD_UUID.to_uppercase() } },
                        { "key": "xcp_ng.pool.name", "value": { "stringValue": "Production" } },
                        { "key": "xen_orchestra.name", "value": { "stringValue": "spoofed" } },
                        { "key": "oneuptime.agent.version", "value": { "stringValue": "1.0" } },
                        { "key": "service.name", "value": { "stringValue": "phantom" } }
                    ]
                },
                "scopeMetrics": [{
                    "metrics": [{
                        "name": "xcp_host_status",
                        "gauge": {
                            "dataPoints": [
                                { "timeUnixNano": "1", "asDouble": 1.0, "flags": 0 },
                                { "timeUnixNano": "2", "flags": 1 }
                            ]
                        }
                    }]
                }]
            }),
            json!({
                "resource": {
                    "attributes": [
                        { "key": "xcp_ng.pool.id", "value": { "stringValue": LAB_UUID } }
                    ]
                },
                "scopeMetrics": []
            }),
        ];

        let prepared = prepare_probe_metrics(Some(&raw), Some("xo-paris"), &kept);
        assert_eq!(prepared.resource_count, 1);
        assert_eq!(prepared.datapoint_count, 2);
        assert_eq!(prepared.dropped_pool_ids, vec![LAB_UUID.to_string()]);
        let attrs = prepared.resource_metrics[0]["resource"]["attributes"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        assert!(attrs.iter().any(|a| {
            a["key"] == "xen_orchestra.name" && a["value"]["stringValue"] == "xo-paris"
        }));
        assert!(!attrs.iter().any(|a| a["key"] == "oneuptime.agent.version"));
        assert!(!attrs.iter().any(|a| a["key"] == "service.name"));

        let stale = prepare_stale_markers(Some(&raw), Some("xo-paris"), &kept);
        assert_eq!(stale.resource_count, 1);
        assert_eq!(stale.datapoint_count, 1);
    }

    #[tokio::test]
    async fn attach_events_jobs_and_queue_before_commit_work_end_to_end() {
        let project_id = Uuid::new_v4();
        let conn_id = Uuid::new_v4();
        let prod_id = Uuid::new_v4();
        let lab_id = Uuid::new_v4();
        let now = Utc.timestamp_opt(1_795_000_100, 0).single();
        assert!(now.is_some());
        let Some(now) = now else {
            return;
        };

        let store = Arc::new(MemoryStore::default());
        store
            .pools
            .lock()
            .insert(prod_id, stored_pool(prod_id, PROD_UUID, "Production"));
        store
            .pools
            .lock()
            .insert(lab_id, stored_pool(lab_id, LAB_UUID, "Lab"));
        store.inventories.lock().insert(
            prod_id,
            vec![
                stored_resource("Host", HOST_1, "xcp-prod-01"),
                stored_resource("VM", VM_WEB, "web-01"),
            ],
        );

        let pools = StaticPools {
            pools: vec![
                XcpNgPoolEventsIngestPool {
                    xcp_ng_pool_id: prod_id,
                    pool_identifier: PROD_UUID.to_string(),
                },
                XcpNgPoolEventsIngestPool {
                    xcp_ng_pool_id: lab_id,
                    pool_identifier: LAB_UUID.to_string(),
                },
            ],
            fail_for_connection: false,
        };

        // 1. attach_events_jobs attaches to XO+token and XAPI, skips XO without token.
        let mut jobs = vec![
            json!({
                "xcpNgConnectionId": conn_id.to_string(),
                "connectionType": "XenOrchestra",
                "apiToken": "tok-1"
            }),
            json!({
                "xcpNgConnectionId": conn_id.to_string(),
                "connectionType": "XenOrchestra"
            }),
            json!({
                "xcpNgConnectionId": conn_id.to_string(),
                "connectionType": "Xapi"
            }),
        ];
        let mut project_map = HashMap::new();
        project_map.insert(conn_id.to_string(), project_id);

        attach_events_jobs(&mut jobs, &project_map, now, &pools, store.as_ref()).await;
        assert_eq!(jobs[0]["events"]["checkPatches"], json!(true));
        assert_eq!(jobs[0]["events"]["pools"].as_array().map(Vec::len), Some(2));
        assert!(jobs[1].get("events").is_none());
        assert_eq!(jobs[2]["events"]["pools"].as_array().map(Vec::len), Some(2));

        // 2. Failing queue writes nothing (watermark preserved).
        let failing_queue = RecordingQueue {
            store: Arc::clone(&store),
            order: Mutex::new(Vec::new()),
            logs: Mutex::new(Vec::new()),
            metrics: Mutex::new(Vec::new()),
            fail_logs: true,
        };
        let crash_events = XcpNgEventsReport {
            pools: vec![XcpNgPoolEventsReport {
                pool_id: PROD_UUID.to_string(),
                pool_state: Some(XcpNgPoolState {
                    pool_id: PROD_UUID.to_string(),
                    ha_enabled: true,
                    ha_host_failures_to_tolerate: None,
                    ha_plan_exists_for: None,
                    ha_overcommitted: None,
                    master_host_uuid: Some(HOST_1.to_string()),
                }),
                messages: vec![XcpNgPoolMessage {
                    uuid: "m-crash".to_string(),
                    pool_id: PROD_UUID.to_string(),
                    name: "VM_CRASHED".to_string(),
                    priority: Some(2),
                    object_class: "VM".to_string(),
                    object_uuid: VM_WEB.to_string(),
                    timestamp: "2026-11-18T11:07:10.000Z".to_string(),
                    body: String::new(),
                }],
                message_watermark: Some(XcpNgMessageWatermark {
                    read_until: "2026-11-18T11:07:10.000Z".to_string(),
                    uuids_at_read_until: vec!["m-crash".to_string()],
                }),
                cleared_message_ids: Vec::new(),
            }],
            host_patches: Some(vec![XcpNgHostPatches {
                host_id: HOST_1.to_string(),
                patch_count: 0,
                patches: Vec::new(),
            }]),
            backup_runs: Some(Vec::new()),
            backup_watermark: Some(XcpNgBackupWatermark {
                read_since: 1_794_996_000_000,
                delivered_run_ids: vec!["run-1".to_string()],
                tracked_runs: Vec::new(),
            }),
            backup_jobs: None,
            problems: XcpNgEventReadProblems::default(),
            warnings: Vec::new(),
        };
        let kept: HashSet<String> = [PROD_UUID.to_string()].into_iter().collect();
        let err = ingest_probe_events(
            XcpNgProbeEventsIngestInput {
                project_id,
                connection_type: XcpNgEventSource::XenOrchestra,
                connection_name: Some("xo-paris"),
                events: Some(&crash_events),
                xapi_messages: None,
                xapi_pool_states: None,
                xapi_cleared_message_ids: None,
                pool_ids_to_keep: &kept,
                now,
            },
            &failing_queue,
            &pools,
            store.as_ref(),
        )
        .await;
        assert!(err.is_err());
        assert!(store.pool_writes.lock().is_empty());

        // 3. Succeeding queue queues logs then metrics BEFORE committing, then next job carries watermarks.
        let ok_queue = RecordingQueue {
            store: Arc::clone(&store),
            order: Mutex::new(Vec::new()),
            logs: Mutex::new(Vec::new()),
            metrics: Mutex::new(Vec::new()),
            fail_logs: false,
        };
        let outcome = ingest_probe_events(
            XcpNgProbeEventsIngestInput {
                project_id,
                connection_type: XcpNgEventSource::XenOrchestra,
                connection_name: Some("xo-paris"),
                events: Some(&crash_events),
                xapi_messages: None,
                xapi_pool_states: None,
                xapi_cleared_message_ids: None,
                pool_ids_to_keep: &kept,
                now,
            },
            &ok_queue,
            &pools,
            store.as_ref(),
        )
        .await;
        assert_eq!(
            outcome,
            Ok(XcpNgProbeEventsOutcome {
                record_count: 1,
                derived_pool_count: 1,
            })
        );
        assert_eq!(*ok_queue.order.lock(), vec!["logs", "metrics"]);
        assert_eq!(store.pool_writes.lock().len(), 1);
        assert!(store
            .feed
            .lock()
            .iter()
            .any(|line| line.markdown.starts_with("**VM crashed**: web-01.")));

        let next_job = get_job_state(
            project_id,
            &[XcpNgPoolEventsIngestPool {
                xcp_ng_pool_id: prod_id,
                pool_identifier: PROD_UUID.to_string(),
            }],
            now + chrono::Duration::seconds(60),
            store.as_ref(),
        )
        .await;
        assert!(next_job.is_ok());
        if let Ok(state) = next_job {
            assert!(!state.check_patches);
            assert_eq!(state.pools.len(), 1);
            assert_eq!(state.pools[0].open_message_ids, vec!["m-crash"]);
            assert_eq!(
                state.backup_watermark.as_ref().map(|b| b.read_since),
                Some(1_794_996_000_000)
            );
        }

        // 4. Clearing the message emits a cleared log record and removes it from openMessages.
        store.pool_writes.lock().clear();
        let clear_queue = RecordingQueue {
            store: Arc::clone(&store),
            order: Mutex::new(Vec::new()),
            logs: Mutex::new(Vec::new()),
            metrics: Mutex::new(Vec::new()),
            fail_logs: false,
        };
        let cleared_ids = vec!["m-crash".to_string()];
        let empty_msgs: Vec<XcpNgPoolMessage> = Vec::new();
        let clear_res = ingest_probe_events(
            XcpNgProbeEventsIngestInput {
                project_id,
                connection_type: XcpNgEventSource::Xapi,
                connection_name: None,
                events: None,
                xapi_messages: Some(&empty_msgs),
                xapi_pool_states: None,
                xapi_cleared_message_ids: Some(&cleared_ids),
                pool_ids_to_keep: &kept,
                now: now + chrono::Duration::seconds(60),
            },
            &clear_queue,
            &pools,
            store.as_ref(),
        )
        .await;
        assert_eq!(
            clear_res,
            Ok(XcpNgProbeEventsOutcome {
                record_count: 1,
                derived_pool_count: 1,
            })
        );
        {
            let cleared_logs = clear_queue.logs.lock();
            let state_attr = cleared_logs[0]["scopeLogs"][0]["logRecords"][0]["attributes"]
                .as_array()
                .and_then(|attrs| {
                    attrs
                        .iter()
                        .find(|a| a["key"] == "xcp_ng.message.state")
                        .and_then(|a| a["value"]["stringValue"].as_str())
                });
            assert_eq!(state_attr, Some("cleared"));
        }
        let after_clear = get_job_state(
            project_id,
            &[XcpNgPoolEventsIngestPool {
                xcp_ng_pool_id: prod_id,
                pool_identifier: PROD_UUID.to_string(),
            }],
            now + chrono::Duration::seconds(120),
            store.as_ref(),
        )
        .await;
        if let Ok(state) = after_clear {
            assert!(state.pools[0].open_message_ids.is_empty());
        }
    }
}
