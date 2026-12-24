//! In-memory `MonitorStore` and `NetworkInventoryStore` implementations.

use super::*;
use chrono::DateTime;
use uuid::Uuid;

#[async_trait]
impl MonitorStore for InMemoryCoreStore {
    async fn get_monitor(&self, id: &str) -> Result<Option<MonitorRecord>, DomainError> {
        Ok(self
            .inner
            .read()
            .monitors
            .get(&id.to_ascii_lowercase())
            .cloned())
    }

    async fn list_monitors_in_project(
        &self,
        project_id: &str,
    ) -> Result<Vec<MonitorRecord>, DomainError> {
        Ok(self
            .inner
            .read()
            .monitors
            .values()
            .filter(|m| m.project_id.eq_ignore_ascii_case(project_id))
            .cloned()
            .collect())
    }

    async fn count_active_monitors(&self, project_id: &str) -> Result<u64, DomainError> {
        let data = self.inner.read();
        let active = data
            .monitors
            .values()
            .filter(|m| m.project_id.eq_ignore_ascii_case(project_id))
            .filter(|m| m.monitor_type != MANUAL_MONITOR_TYPE)
            .count();
        Ok(u64::try_from(active).unwrap_or(u64::MAX))
    }

    async fn upsert_monitor(&self, monitor: MonitorRecord) -> Result<(), DomainError> {
        self.inner
            .write()
            .monitors
            .insert(monitor.id.to_ascii_lowercase(), monitor);
        Ok(())
    }

    async fn get_monitor_status(
        &self,
        project_id: &str,
        status_id: &str,
    ) -> Result<Option<MonitorStatusRecord>, DomainError> {
        Ok(self
            .inner
            .read()
            .monitor_statuses
            .get(&status_id.to_ascii_lowercase())
            .filter(|status| status.project_id.eq_ignore_ascii_case(project_id))
            .cloned())
    }

    async fn list_monitor_statuses(
        &self,
        project_id: &str,
    ) -> Result<Vec<MonitorStatusRecord>, DomainError> {
        let mut out: Vec<MonitorStatusRecord> = self
            .inner
            .read()
            .monitor_statuses
            .values()
            .filter(|s| s.project_id.eq_ignore_ascii_case(project_id))
            .cloned()
            .collect();
        out.sort_by_key(|s| s.priority);
        Ok(out)
    }

    async fn find_series_open_records(
        &self,
        _project_id: &str,
        monitor_id: &str,
        kind: &str,
        fingerprints: &[String],
        _props: &InteractionProps,
    ) -> Result<Vec<SeriesOpenRecord>, DomainError> {
        let fp_set: HashSet<&str> = fingerprints.iter().map(String::as_str).collect();
        let guard = self.inner.read();
        let key = (monitor_id.to_ascii_lowercase(), kind.to_string());
        let Some(rows) = guard.series_open_records.get(&key) else {
            return Ok(Vec::new());
        };
        Ok(rows
            .iter()
            .filter_map(|row| {
                let matched: Vec<String> = row
                    .fingerprints
                    .iter()
                    .filter(|fp| fp_set.contains(fp.as_str()))
                    .cloned()
                    .collect();
                if matched.is_empty() {
                    None
                } else {
                    Some(SeriesOpenRecord {
                        id: row.id.clone(),
                        number: row.number,
                        fingerprints: matched,
                    })
                }
            })
            .collect())
    }

    async fn list_monitor_probe_telemetry(
        &self,
        _project_id: &str,
        monitor_ids: &[String],
    ) -> Result<Vec<MonitorProbeTelemetry>, DomainError> {
        let guard = self.inner.read();
        Ok(monitor_ids
            .iter()
            .map(|id| {
                guard
                    .monitor_probe_telemetry
                    .get(&id.to_ascii_lowercase())
                    .cloned()
                    .unwrap_or_else(|| MonitorProbeTelemetry {
                        monitor_id: id.clone(),
                        last_checked_at_ms: None,
                        response_time_in_ms: None,
                    })
            })
            .collect())
    }

    async fn suggest_cloud_resources_for_monitor(
        &self,
        _project_id: &str,
        monitor_id: &str,
        _hosts: &[String],
        _props: &InteractionProps,
    ) -> Result<Vec<CloudEndpointSuggestion>, DomainError> {
        let guard = self.inner.read();
        if let Some(items) = guard
            .cloud_endpoint_suggestions
            .get(&monitor_id.to_ascii_lowercase())
        {
            return Ok(items.clone());
        }
        Ok(guard
            .monitors
            .get(&monitor_id.to_ascii_lowercase())
            .map(|m| {
                m.suggested_cloud_resources
                    .iter()
                    .map(|cid| CloudEndpointSuggestion {
                        cloud_resource_id: cid.clone(),
                        name: cid.clone(),
                        resource_type: "cloud_resource".to_string(),
                        provider: "AWS".to_string(),
                        endpoint: String::new(),
                        via: None,
                    })
                    .collect()
            })
            .unwrap_or_default())
    }

    async fn list_template_blocking_references(
        &self,
        project_id: &str,
        template_id: &str,
    ) -> Result<(Vec<String>, Vec<String>), DomainError> {
        let guard = self.inner.read();
        let policies = guard
            .template_blocking_alert_policies
            .get(&template_id.to_ascii_lowercase())
            .cloned()
            .unwrap_or_default();
        let rules: Vec<String> = guard
            .auto_import_rules
            .values()
            .filter(|r| {
                r.project_id.eq_ignore_ascii_case(project_id)
                    && r.monitor_template_id
                        .as_deref()
                        .is_some_and(|tid| tid.eq_ignore_ascii_case(template_id))
            })
            .map(|r| r.name.clone())
            .collect();
        Ok((policies, rules))
    }

    async fn get_auto_import_rule(
        &self,
        project_id: &str,
        rule_id: &str,
    ) -> Result<Option<AutoImportRuleRecord>, DomainError> {
        Ok(self
            .inner
            .read()
            .auto_import_rules
            .get(&rule_id.to_ascii_lowercase())
            .filter(|r| r.project_id.eq_ignore_ascii_case(project_id))
            .cloned())
    }

    async fn list_monitor_ids_of_auto_import_rule(
        &self,
        project_id: &str,
        rule_id: &str,
    ) -> Result<Vec<String>, DomainError> {
        let guard = self.inner.read();
        let Some(rule) = guard
            .auto_import_rules
            .get(&rule_id.to_ascii_lowercase())
            .filter(|r| r.project_id.eq_ignore_ascii_case(project_id))
        else {
            return Ok(Vec::new());
        };
        Ok(rule
            .monitor_ids
            .iter()
            .filter(|mid| guard.monitors.contains_key(&mid.to_ascii_lowercase()))
            .cloned()
            .collect())
    }

    async fn list_monitor_timeline(
        &self,
        monitor_id: &str,
    ) -> Result<Vec<MonitorStatusTimelineRow>, DomainError> {
        let mut rows = self
            .inner
            .read()
            .monitor_timelines
            .get(&monitor_id.to_ascii_lowercase())
            .cloned()
            .unwrap_or_default();
        rows.sort_by_key(|r| r.starts_at_ms);
        Ok(rows)
    }

    async fn list_status_periods(
        &self,
        monitor_ids: &[String],
        span: Span,
    ) -> Result<Vec<StatusPeriod>, DomainError> {
        let id = |id: &str| Uuid::parse_str(id).map_err(|e| DomainError::Internal(e.to_string()));
        let mut periods = Vec::new();
        for monitor_id in monitor_ids {
            let rows = self.list_monitor_timeline(monitor_id).await?;
            let next_starts = rows.iter().skip(1).map(|row| Some(row.starts_at_ms));
            for (row, next_start) in rows.iter().zip(next_starts.chain([None])) {
                let starts_at = DateTime::from_timestamp_millis(row.starts_at_ms);
                let ends_at = row.ends_at_ms.or(next_start);
                let ends_at = ends_at.and_then(DateTime::from_timestamp_millis);
                let held = Span {
                    starts_at: starts_at.map_or(span.starts_at, |at| at.max(span.starts_at)),
                    ends_at: ends_at.map_or(span.ends_at, |at| at.min(span.ends_at)),
                };
                if held.ends_at > held.starts_at {
                    periods.push(StatusPeriod {
                        monitor_id: id(monitor_id)?,
                        status_id: id(&row.monitor_status_id)?,
                        span: held,
                        is_monitoring_off: row.is_monitoring_off,
                        paused_by: None,
                    });
                }
            }
        }
        periods.sort_by_key(|period| period.span.starts_at);
        Ok(periods)
    }

    async fn save_monitor_timeline(
        &self,
        monitor_id: &str,
        rows: Vec<MonitorStatusTimelineRow>,
    ) -> Result<(), DomainError> {
        self.inner
            .write()
            .monitor_timelines
            .insert(monitor_id.to_ascii_lowercase(), rows);
        Ok(())
    }

    async fn set_current_monitor_status(
        &self,
        monitor_id: &str,
        status_id: &str,
    ) -> Result<(), DomainError> {
        if let Some(monitor) = self
            .inner
            .write()
            .monitors
            .get_mut(&monitor_id.to_ascii_lowercase())
        {
            status_id.clone_into(&mut monitor.current_monitor_status_id);
        }
        Ok(())
    }

    async fn latest_monitor_timeline_row(
        &self,
        monitor_id: &str,
    ) -> Result<Option<MonitorStatusTimelineRow>, DomainError> {
        let rows = self.list_monitor_timeline(monitor_id).await?;
        let latest = rows.iter().rfind(|row| row.ends_at_ms.is_none());
        Ok(latest.or(rows.last()).cloned())
    }

    async fn append_monitor_timeline_row(
        &self,
        ends: Option<&str>,
        row: MonitorStatusTimelineRow,
    ) -> Result<(), DomainError> {
        let mut inner = self.inner.write();
        // No event names a monitor that is not there, as Node's foreign key
        // refuses one.
        if !inner
            .monitors
            .contains_key(&row.monitor_id.to_ascii_lowercase())
        {
            return Err(DomainError::BadData(
                crate::pg_store::REFERS_TO_NOTHING_MESSAGE.to_string(),
            ));
        }
        let rows = inner
            .monitor_timelines
            .entry(row.monitor_id.to_ascii_lowercase())
            .or_default();
        if let Some(ended) = ends.and_then(|ends| {
            rows.iter_mut()
                .find(|existing| existing.id.eq_ignore_ascii_case(ends))
        }) {
            ended.ends_at_ms = Some(row.starts_at_ms.max(ended.starts_at_ms));
        }
        rows.push(row);
        Ok(())
    }

    async fn get_monitor_template(
        &self,
        id: &str,
    ) -> Result<Option<MonitorTemplateRecord>, DomainError> {
        Ok(self
            .inner
            .read()
            .monitor_templates
            .get(&id.to_ascii_lowercase())
            .cloned())
    }

    async fn upsert_monitor_template(
        &self,
        template: MonitorTemplateRecord,
    ) -> Result<(), DomainError> {
        self.inner
            .write()
            .monitor_templates
            .insert(template.id.to_ascii_lowercase(), template);
        Ok(())
    }

    async fn get_monitor_template_change(
        &self,
        id: &str,
    ) -> Result<Option<MonitorTemplateChangeRecord>, DomainError> {
        Ok(self
            .inner
            .read()
            .monitor_template_changes
            .get(&id.to_ascii_lowercase())
            .cloned())
    }

    async fn list_monitor_template_changes(
        &self,
        project_id: &str,
    ) -> Result<Vec<MonitorTemplateChangeRecord>, DomainError> {
        Ok(self
            .inner
            .read()
            .monitor_template_changes
            .values()
            .filter(|c| c.project_id.eq_ignore_ascii_case(project_id))
            .cloned()
            .collect())
    }

    async fn upsert_monitor_template_change(
        &self,
        change: MonitorTemplateChangeRecord,
    ) -> Result<(), DomainError> {
        self.inner
            .write()
            .monitor_template_changes
            .insert(change.id.to_ascii_lowercase(), change);
        Ok(())
    }

    async fn get_monitor_group(&self, id: &str) -> Result<Option<MonitorGroupRecord>, DomainError> {
        Ok(self
            .inner
            .read()
            .monitor_groups
            .get(&id.to_ascii_lowercase())
            .cloned())
    }

    async fn get_probe(&self, id: &str) -> Result<Option<ProbeRecord>, DomainError> {
        Ok(self
            .inner
            .read()
            .probes
            .get(&id.to_ascii_lowercase())
            .cloned())
    }

    async fn list_probes(&self) -> Result<Vec<ProbeRecord>, DomainError> {
        Ok(self.inner.read().probes.values().cloned().collect())
    }

    async fn list_global_runners(&self) -> Result<Vec<GlobalRunnerRecord>, DomainError> {
        let mut runners: Vec<GlobalRunnerRecord> = self
            .inner
            .read()
            .global_runners
            .values()
            .filter(|r| r.is_global_runner)
            .cloned()
            .collect();
        runners.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(runners)
    }

    async fn get_packet_capture(
        &self,
        project_id: &str,
        capture_id: &str,
    ) -> Result<Option<PacketCaptureRecord>, DomainError> {
        Ok(self
            .inner
            .read()
            .packet_captures
            .get(&capture_id.to_ascii_lowercase())
            .filter(|c| c.project_id.eq_ignore_ascii_case(project_id))
            .cloned())
    }

    async fn record_audit_log(&self, mut entry: AuditLogEntry) -> Result<u64, DomainError> {
        let mut guard = self.inner.write();
        guard.audit_seq = guard.audit_seq.saturating_add(1);
        entry.sequence = guard.audit_seq;
        guard.audit_logs.push(entry);
        Ok(guard.audit_seq)
    }

    async fn list_audit_logs(&self) -> Result<Vec<AuditLogEntry>, DomainError> {
        Ok(self.inner.read().audit_logs.clone())
    }

    async fn move_global_probe_monitors(
        &self,
        from: &str,
        to: &str,
        _at_ms: i64,
        _by_user: Option<&str>,
    ) -> Result<GlobalProbeMove, DomainError> {
        let mut guard = self.inner.write();
        let mut moved = GlobalProbeMove::default();
        let mut ids: Vec<String> = guard.monitors.keys().cloned().collect();
        ids.sort();
        for id in ids {
            let Some(monitor) = guard.monitors.get_mut(&id) else {
                continue;
            };
            let runs_on = |probe: &str| {
                monitor
                    .probe_ids
                    .iter()
                    .any(|p| p.eq_ignore_ascii_case(probe))
            };
            if !runs_on(from) {
                continue;
            }
            if runs_on(to) {
                moved.already_on_target += 1;
                continue;
            }
            if let Some(row) = monitor
                .probe_ids
                .iter_mut()
                .find(|p| p.eq_ignore_ascii_case(from))
            {
                to.clone_into(row);
            }
            moved.moved_monitor_ids.push(monitor.id.clone());
        }
        Ok(moved)
    }

    async fn count_monitors_without_probe(
        &self,
        probe: &str,
        monitor_types: &[&str],
    ) -> Result<u64, DomainError> {
        let guard = self.inner.read();
        let count = guard
            .monitors
            .values()
            .filter(|m| lacks_probe(m, probe, monitor_types))
            .count();
        Ok(u64::try_from(count).unwrap_or(u64::MAX))
    }

    async fn add_probe_to_monitors(
        &self,
        probe: &str,
        monitor_types: &[&str],
        limit: u32,
        _at_ms: i64,
        _by_user: Option<&str>,
    ) -> Result<Vec<String>, DomainError> {
        let mut guard = self.inner.write();
        let mut ids: Vec<String> = guard
            .monitors
            .iter()
            .filter(|(_, m)| lacks_probe(m, probe, monitor_types))
            .map(|(id, _)| id.clone())
            .collect();
        ids.sort();
        ids.truncate(usize::try_from(limit).unwrap_or(usize::MAX));
        let mut added = Vec::with_capacity(ids.len());
        for id in ids {
            if let Some(monitor) = guard.monitors.get_mut(&id) {
                monitor.probe_ids.push(probe.to_string());
                added.push(monitor.id.clone());
            }
        }
        Ok(added)
    }

    async fn request_packet_capture_stop(
        &self,
        project_id: &str,
        capture_id: &str,
        at_ms: i64,
    ) -> Result<Option<i64>, DomainError> {
        let mut guard = self.inner.write();
        let Some(capture) = guard
            .packet_captures
            .get_mut(&capture_id.to_ascii_lowercase())
            .filter(|c| c.project_id.eq_ignore_ascii_case(project_id) && c.status == "Running")
        else {
            return Ok(None);
        };
        Ok(Some(*capture.stop_requested_at_ms.get_or_insert(at_ms)))
    }
}

/// Whether the global probe `probe` would be added to `monitor`: one of
/// `monitor_types` it does not run on yet.
fn lacks_probe(monitor: &MonitorRecord, probe: &str, monitor_types: &[&str]) -> bool {
    monitor_types.contains(&monitor.monitor_type.as_str())
        && !monitor
            .probe_ids
            .iter()
            .any(|p| p.eq_ignore_ascii_case(probe))
}

#[async_trait]
impl NetworkInventoryStore for InMemoryCoreStore {
    async fn list_network_devices(
        &self,
        project_id: &str,
    ) -> Result<Vec<NetworkDeviceRecord>, DomainError> {
        Ok(self
            .inner
            .read()
            .network_devices
            .values()
            .filter(|d| d.project_id.eq_ignore_ascii_case(project_id))
            .cloned()
            .collect())
    }

    async fn get_network_device(
        &self,
        project_id: &str,
        device_id: &str,
    ) -> Result<Option<NetworkDeviceRecord>, DomainError> {
        Ok(self
            .inner
            .read()
            .network_devices
            .get(&device_id.to_ascii_lowercase())
            .filter(|d| d.project_id.eq_ignore_ascii_case(project_id))
            .cloned())
    }

    async fn upsert_network_device(&self, device: NetworkDeviceRecord) -> Result<(), DomainError> {
        self.inner
            .write()
            .network_devices
            .insert(device.id.to_ascii_lowercase(), device);
        Ok(())
    }

    async fn list_network_sites(
        &self,
        project_id: &str,
    ) -> Result<Vec<NetworkSiteRecord>, DomainError> {
        Ok(self
            .inner
            .read()
            .network_sites
            .values()
            .filter(|s| s.project_id.eq_ignore_ascii_case(project_id))
            .cloned()
            .collect())
    }

    async fn delete_network_site(
        &self,
        project_id: &str,
        site_id: &str,
    ) -> Result<bool, DomainError> {
        let mut guard = self.inner.write();
        let key = site_id.to_ascii_lowercase();
        let is_in_project = guard
            .network_sites
            .get(&key)
            .is_some_and(|s| s.project_id.eq_ignore_ascii_case(project_id));
        Ok(is_in_project && guard.network_sites.remove(&key).is_some())
    }

    async fn list_discovered_devices(
        &self,
        project_id: &str,
    ) -> Result<Vec<NetworkDiscoveredDeviceRecord>, DomainError> {
        Ok(self
            .inner
            .read()
            .discovered_devices
            .values()
            .filter(|d| d.project_id.eq_ignore_ascii_case(project_id))
            .cloned()
            .collect())
    }

    async fn upsert_discovered_device(
        &self,
        device: NetworkDiscoveredDeviceRecord,
    ) -> Result<(), DomainError> {
        self.inner
            .write()
            .discovered_devices
            .insert(device.id.to_ascii_lowercase(), device);
        Ok(())
    }

    async fn get_discovery_import(
        &self,
        import_id: &str,
    ) -> Result<Option<NetworkDiscoveryImportRecord>, DomainError> {
        Ok(self
            .inner
            .read()
            .discovery_imports
            .get(&import_id.to_ascii_lowercase())
            .cloned())
    }

    async fn list_discovery_imports(
        &self,
        project_id: &str,
    ) -> Result<Vec<NetworkDiscoveryImportRecord>, DomainError> {
        Ok(self
            .inner
            .read()
            .discovery_imports
            .values()
            .filter(|j| j.project_id.eq_ignore_ascii_case(project_id))
            .cloned()
            .collect())
    }

    async fn upsert_discovery_import(
        &self,
        job: NetworkDiscoveryImportRecord,
    ) -> Result<(), DomainError> {
        self.inner
            .write()
            .discovery_imports
            .insert(job.id.to_ascii_lowercase(), job);
        Ok(())
    }

    async fn list_linked_appliances(&self, project_id: &str) -> Result<Vec<Value>, DomainError> {
        let pid = project_id.to_ascii_lowercase();
        Ok(self
            .inner
            .read()
            .linked_appliances
            .iter()
            .filter(|((p, _), _)| p == &pid)
            .map(|((_, app_id), dev_id)| {
                json!({
                    "applianceId": app_id.to_ascii_uppercase(),
                    "networkDeviceId": dev_id,
                })
            })
            .collect())
    }

    async fn set_linked_appliance(
        &self,
        project_id: &str,
        appliance_id: &str,
        device_id: Option<String>,
    ) -> Result<(), DomainError> {
        let key = (
            project_id.to_ascii_lowercase(),
            appliance_id.to_ascii_lowercase(),
        );
        let mut guard = self.inner.write();
        match device_id {
            Some(did) => {
                guard.linked_appliances.insert(key, did);
            }
            None => {
                guard.linked_appliances.remove(&key);
            }
        }
        Ok(())
    }

    async fn list_hosts(&self, project_id: &str) -> Result<Vec<HostRecord>, DomainError> {
        Ok(self
            .inner
            .read()
            .hosts
            .values()
            .filter(|h| h.project_id.eq_ignore_ascii_case(project_id))
            .cloned()
            .collect())
    }

    async fn get_host(
        &self,
        project_id: &str,
        host_id: &str,
    ) -> Result<Option<HostRecord>, DomainError> {
        Ok(self
            .inner
            .read()
            .hosts
            .get(&host_id.to_ascii_lowercase())
            .filter(|h| h.project_id.eq_ignore_ascii_case(project_id))
            .cloned())
    }

    async fn get_host_log_session(
        &self,
        project_id: &str,
        session_id: &str,
    ) -> Result<Option<HostLogSessionRecord>, DomainError> {
        Ok(self
            .inner
            .read()
            .host_log_sessions
            .get(&session_id.to_ascii_lowercase())
            .filter(|s| s.project_id.eq_ignore_ascii_case(project_id))
            .cloned())
    }

    async fn get_openstack_notice(
        &self,
        project_id: &str,
        notice_id: &str,
    ) -> Result<Option<OpenStackNoticeRecord>, DomainError> {
        Ok(self
            .inner
            .read()
            .openstack_notices
            .get(&notice_id.to_ascii_lowercase())
            .filter(|n| n.project_id.eq_ignore_ascii_case(project_id))
            .cloned())
    }

    async fn upsert_openstack_notice(
        &self,
        notice: OpenStackNoticeRecord,
    ) -> Result<(), DomainError> {
        self.inner
            .write()
            .openstack_notices
            .insert(notice.id.to_ascii_lowercase(), notice);
        Ok(())
    }

    async fn get_cloud_connection(
        &self,
        project_id: &str,
        connection_id: &str,
    ) -> Result<Option<CloudConnectionRecord>, DomainError> {
        Ok(self
            .inner
            .read()
            .cloud_connections
            .get(&connection_id.to_ascii_lowercase())
            .filter(|c| c.project_id.eq_ignore_ascii_case(project_id))
            .cloned())
    }

    async fn upsert_cloud_connection(
        &self,
        conn: CloudConnectionRecord,
    ) -> Result<(), DomainError> {
        self.inner
            .write()
            .cloud_connections
            .insert(conn.id.to_ascii_lowercase(), conn);
        Ok(())
    }

    async fn get_cloud_resource_metrics(
        &self,
        project_id: &str,
        resource_id: &str,
    ) -> Result<Vec<String>, DomainError> {
        Ok(self
            .inner
            .read()
            .cloud_resource_metrics
            .get(&(
                project_id.to_ascii_lowercase(),
                resource_id.to_ascii_lowercase(),
            ))
            .cloned()
            .unwrap_or_default())
    }

    async fn set_cloud_resource_metrics(
        &self,
        project_id: &str,
        resource_id: &str,
        metrics: Vec<String>,
    ) -> Result<(), DomainError> {
        self.inner.write().cloud_resource_metrics.insert(
            (
                project_id.to_ascii_lowercase(),
                resource_id.to_ascii_lowercase(),
            ),
            metrics,
        );
        Ok(())
    }

    async fn get_cloud_resource_metrics_context_as_caller(
        &self,
        project_id: &str,
        resource_id: &str,
        _props: &InteractionProps,
    ) -> Result<Option<CloudResourceMetricsContext>, DomainError> {
        let pid = project_id.to_ascii_lowercase();
        let rid = resource_id.to_ascii_lowercase();
        let guard = self.inner.read();
        let stored_added = guard.cloud_added_metrics.get(&pid).cloned();
        let added = if let Some(list) = stored_added {
            list
        } else {
            let names = guard
                .cloud_resource_metrics
                .get(&(pid.clone(), rid.clone()))
                .cloned()
                .unwrap_or_default();
            names
                .into_iter()
                .map(|name| CloudAddedMetric {
                    key: crate::cloud_parity::get_cloud_added_metric_key(
                        "resource",
                        "AWS::EC2::Instance",
                        Some(&rid),
                        Some("AWS/EC2"),
                        &name,
                    ),
                    provider: "aws".to_string(),
                    scope: "resource".to_string(),
                    resource_type: "AWS::EC2::Instance".to_string(),
                    cloud_resource_id: Some(rid.clone()),
                    azure_resource_id: None,
                    account_id: Some("123456789012".to_string()),
                    region: Some("us-east-1".to_string()),
                    dimensions: Some(vec![crate::cloud_parity::CloudAddedMetricDimension {
                        name: "InstanceId".to_string(),
                        value: rid.clone(),
                    }]),
                    resource_labels: None,
                    namespace: Some("AWS/EC2".to_string()),
                    name,
                    aggregation: "Average".to_string(),
                    grain: None,
                    unit: String::new(),
                    split_by: None,
                    resource_label_keys: None,
                    added_at: String::new(),
                    added_by_user_id: None,
                })
                .collect()
        };
        Ok(Some(CloudResourceMetricsContext {
            resource_id: rid.clone(),
            project_id: pid,
            name: rid.clone(),
            provider: "aws".to_string(),
            resource_type: "AWS::EC2::Instance".to_string(),
            account_id: Some("123456789012".to_string()),
            region: Some("us-east-1".to_string()),
            provider_resource_id: Some(format!(
                "arn:aws:ec2:us-east-1:123456789012:instance/{rid}"
            )),
            telemetry_attributes: None,
            connection_id: None,
            read_interval_in_minutes: 5,
            added_metrics: added,
            sibling_resources: vec![CloudResourceSibling {
                id: rid.clone(),
                account_id: Some("123456789012".to_string()),
                region: Some("us-east-1".to_string()),
                provider_resource_id: Some(format!(
                    "arn:aws:ec2:us-east-1:123456789012:instance/{rid}"
                )),
                telemetry_attributes: None,
            }],
        }))
    }

    async fn get_cloud_resource_unreported_target(
        &self,
        _project_id: &str,
        resource_id: &str,
    ) -> Result<Option<crate::cloud_reads::unreported::UnreportedTarget>, DomainError> {
        let rid = resource_id.to_ascii_lowercase();
        Ok(Some(crate::cloud_reads::unreported::UnreportedTarget {
            provider: "aws".to_string(),
            resource_type: "AWS::EC2::Instance".to_string(),
            account_id: "123456789012".to_string(),
            region: "us-east-1".to_string(),
            created_at: None,
            provider_resource_id: Some(format!(
                "arn:aws:ec2:us-east-1:123456789012:instance/{rid}"
            )),
            telemetry_attributes: None,
            connection: None,
        }))
    }

    async fn save_cloud_connection_added_metrics(
        &self,
        project_id: &str,
        connection_id: Option<&str>,
        resource_id: &str,
        metrics: Vec<CloudAddedMetric>,
    ) -> Result<(), DomainError> {
        let pid = project_id.to_ascii_lowercase();
        let rid = resource_id.to_ascii_lowercase();
        let mut guard = self.inner.write();
        let names: Vec<String> = metrics
            .iter()
            .filter(|m| {
                m.scope == "type"
                    || m.cloud_resource_id
                        .as_deref()
                        .is_some_and(|c| c.eq_ignore_ascii_case(&rid))
            })
            .map(|m| m.name.clone())
            .collect();
        guard
            .cloud_resource_metrics
            .insert((pid.clone(), rid), names);
        if let Some(cid) = connection_id {
            if let Some(conn) = guard.cloud_connections.get_mut(&cid.to_ascii_lowercase()) {
                conn.added_metrics = Some(to_stored_cloud_added_metrics(&metrics));
            }
        }
        guard.cloud_added_metrics.insert(pid, metrics);
        Ok(())
    }

    async fn get_resource_ai_agent(
        &self,
        project_id: &str,
        resource_type: &str,
        resource_id: &str,
    ) -> Result<Option<ResourceAiAgentRecord>, DomainError> {
        Ok(self
            .inner
            .read()
            .resource_ai_agents
            .get(&(
                project_id.to_ascii_lowercase(),
                resource_type.to_ascii_lowercase(),
                resource_id.to_ascii_lowercase(),
            ))
            .cloned())
    }

    async fn upsert_resource_ai_agent(
        &self,
        record: ResourceAiAgentRecord,
    ) -> Result<(), DomainError> {
        self.inner.write().resource_ai_agents.insert(
            (
                record.project_id.to_ascii_lowercase(),
                record.resource_type.to_ascii_lowercase(),
                record.resource_id.to_ascii_lowercase(),
            ),
            record,
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn in_memory_infra_and_cloud_store_methods_and_defaults_work(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let store = InMemoryCoreStore::new();
        let pid = "proj-infra-1";
        let root = InteractionProps::root();

        // Series open records matching + non-matching
        store.set_series_open_records(
            "mon-1",
            "Incident",
            vec![SeriesOpenRecord {
                id: "inc-1".into(),
                number: 42,
                fingerprints: vec!["fp-a".into(), "fp-b".into()],
            }],
        );
        let matched = store
            .find_series_open_records(pid, "mon-1", "Incident", &["fp-b".into()], &root)
            .await?;
        assert_eq!(matched.len(), 1);
        assert_eq!(matched[0].fingerprints, vec!["fp-b".to_string()]);
        assert!(store
            .find_series_open_records(pid, "mon-1", "Incident", &["fp-none".into()], &root)
            .await?
            .is_empty());

        // Monitor probe telemetry (found + fallback default)
        store.set_monitor_probe_telemetry(MonitorProbeTelemetry {
            monitor_id: "mon-1".into(),
            last_checked_at_ms: Some(12_345),
            response_time_in_ms: Some(18.5),
        });
        let tel = store
            .list_monitor_probe_telemetry(pid, &["mon-1".into(), "mon-missing".into()])
            .await?;
        assert_eq!(tel.len(), 2);
        assert_eq!(tel[0].last_checked_at_ms, Some(12_345));
        assert_eq!(tel[1].last_checked_at_ms, None);

        // Suggest cloud resources (monitor fallback + explicit suggestions)
        store.insert_monitor(MonitorRecord {
            id: "mon-1".into(),
            project_id: pid.into(),
            name: "Web".into(),
            monitor_type: "Website".into(),
            suggested_cloud_resources: vec!["cr-1".into()],
            ..MonitorRecord::default()
        });
        let fallback_sug = store
            .suggest_cloud_resources_for_monitor(pid, "mon-1", &[], &root)
            .await?;
        assert_eq!(fallback_sug.len(), 1);
        assert_eq!(fallback_sug[0].cloud_resource_id, "cr-1");

        // Template blocking refs + auto import rule
        store.set_template_blocking_alert_policies("tpl-1", vec!["Policy A".into()]);
        store.insert_auto_import_rule(AutoImportRuleRecord {
            id: "rule-1".into(),
            project_id: pid.into(),
            name: "Switch Import".into(),
            monitor_template_id: Some("tpl-1".into()),
            ..AutoImportRuleRecord::default()
        });
        let (pols, rules) = store
            .list_template_blocking_references(pid, "tpl-1")
            .await?;
        assert_eq!(pols, vec!["Policy A".to_string()]);
        assert_eq!(rules, vec!["Switch Import".to_string()]);
        assert!(store.get_auto_import_rule(pid, "rule-1").await?.is_some());

        // Cloud resource metrics context (both legacy names fallback and full added metrics)
        store
            .set_cloud_resource_metrics(pid, "res-1", vec!["DiskReadOps".into()])
            .await?;
        let ctx1 = store
            .get_cloud_resource_metrics_context_as_caller(pid, "res-1", &root)
            .await?
            .ok_or("ctx1")?;
        assert_eq!(ctx1.added_metrics.len(), 1);
        assert_eq!(ctx1.added_metrics[0].name, "DiskReadOps");

        // Default trait helpers on CloudStore
        assert!(store
            .get_cloud_resource_collection_target(pid, "res-1")
            .await?
            .is_none());
        let _ = store
            .get_cloud_resource_unreported_target(pid, "res-1")
            .await?;
        assert!(store
            .find_cloud_added_metric_readers_as_caller(pid, "res-1", "k", &root, None, false)
            .await
            .is_err());
        assert!(store.pg_pool().is_none());

        // Resource AI agent upsert + get
        store
            .upsert_resource_ai_agent(ResourceAiAgentRecord {
                project_id: pid.into(),
                resource_type: "host".into(),
                resource_id: "h-1".into(),
                connected: true,
                agent_key_hash: Some("hash-1".into()),
                agent_key_hint: Some("ou_...".into()),
                reset_count: 1,
            })
            .await?;
        assert!(store
            .get_resource_ai_agent(pid, "host", "h-1")
            .await?
            .is_some());
        Ok(())
    }
}
