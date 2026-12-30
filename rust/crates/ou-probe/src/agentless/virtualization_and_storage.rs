//! VMware, XCP-ng, and Storage Array agentless polling coordinators.

use super::*;

impl AgentlessCoordinator {
    /// Returns the IDs of VMware vCenters currently being collected in background tasks.
    #[cfg(test)]
    pub fn running_vmware_vcenter_ids(&self) -> Vec<String> {
        self.running_vmware_ids.lock().iter().cloned().collect()
    }

    /// Awaits every spawned VMware collection and connection-test task (used in tests and shutdown).
    #[cfg(test)]
    pub async fn wait_for_vmware_tasks(&self) {
        loop {
            let handles: Vec<JoinHandle<()>> = {
                let mut guard = self.vmware_tasks.lock();
                std::mem::take(&mut *guard)
            };
            if handles.is_empty() {
                break;
            }
            for handle in handles {
                let _ = handle.await;
            }
        }
    }

    /// Polls `POST /probe/vmware/work`, spawns claimed vCenter collections (capped at
    /// [`VMWARE_PROBE_COLLECTION_CONCURRENCY`]) and connection tests concurrently, and reports
    /// gzip-compressed metrics to `/probe/vmware/collection` and test results to `/probe/vmware/test`
    /// (`packages/Probe/Jobs/VMware/FetchVMwareWork.ts`).
    pub async fn poll_vmware_work_once(&self, now_ms: u64) -> Result<usize, ProbeClientError> {
        let deps = Arc::new(VMwareCollectorDeps::production(
            self.config.trusted_cas.clone(),
            self.config.probe_version.clone(),
        ));
        self.poll_vmware_work_once_with_deps(now_ms, deps).await
    }

    /// Same as [`Self::poll_vmware_work_once`] with injectable [`VMwareCollectorDeps`] for tests.
    pub async fn poll_vmware_work_once_with_deps(
        &self,
        now_ms: u64,
        deps: Arc<VMwareCollectorDeps>,
    ) -> Result<usize, ProbeClientError> {
        if !self.is_agentless_allowed() {
            return Ok(0);
        }
        let running: Vec<String> = self.running_vmware_ids.lock().iter().cloned().collect();
        let has_running_tests = !self.running_vmware_test_ids.lock().is_empty();
        if !self.pending_work.should_poll(
            ProbePendingWorkFeature::VMware,
            !running.is_empty() || has_running_tests,
            None,
            now_ms,
        ) {
            return Ok(0);
        }
        if self.server_busy.is_backing_off(WORK_VMWARE) {
            return Ok(0);
        }
        let Some(_fetch_guard) = AtomicFlagGuard::try_acquire(&self.vmware_fetch_in_progress)
        else {
            tracing::debug!("Previous VMware work request is still in flight.");
            return Ok(0);
        };
        self.pending_work
            .mark_polled(ProbePendingWorkFeature::VMware, now_ms);

        let body = match self.client.fetch_vmware_work(&running).await {
            Ok(b) => b,
            Err(err) if ServerBusyTracker::is_busy_error(&err) => {
                self.server_busy.note(WORK_VMWARE, &err);
                return Ok(0);
            }
            Err(err) => return Err(err),
        };
        drop(_fetch_guard);

        // Prune finished background task handles so the vector stays tiny.
        self.vmware_tasks.lock().retain(|h| !h.is_finished());

        let collections = extract_array(&body, "collections");
        let tests = extract_array(&body, "tests");
        let mut started = 0usize;

        for raw in collections {
            let Some(job) = parse_vmware_collection_job(&raw) else {
                continue;
            };
            {
                let mut guard = self.running_vmware_ids.lock();
                if guard.contains(&job.vmware_vcenter_id) {
                    continue;
                }
                if guard.len() >= VMWARE_PROBE_COLLECTION_CONCURRENCY {
                    tracing::warn!(
                        vmware_vcenter_id = %job.vmware_vcenter_id,
                        concurrency = VMWARE_PROBE_COLLECTION_CONCURRENCY,
                        "VMware collection skipped: maximum concurrent collections already running"
                    );
                    continue;
                }
                guard.insert(job.vmware_vcenter_id.clone());
            }
            started += 1;
            let client = self.client.clone();
            let sessions = self.vmware_sessions.clone();
            let running_set = Arc::clone(&self.running_vmware_ids);
            let deps = Arc::clone(&deps);
            let what = format!("The collection of vCenter {}", job.vmware_vcenter_id);
            let handle = start(what, async move {
                let vcenter_id = job.vmware_vcenter_id.clone();
                let _running_guard = RunningSetGuard::new(running_set, vcenter_id.clone());
                let vcenter_label = if job.vcenter_name.is_empty() {
                    vcenter_id.clone()
                } else {
                    job.vcenter_name.clone()
                };
                let collection = VMwareCollector::collect_with_deps(&job, &sessions, &deps);
                let report = unreadable::part(collection)
                    .await
                    .unwrap_or_else(|| unread::vmware_collection(&job));
                tracing::debug!(
                    vcenter = %vcenter_label,
                    status = %report.status,
                    error_code = ?report.error_code,
                    duration_ms = report.duration_in_ms,
                    "VMware collection finished"
                );
                match serde_json::to_value(&report) {
                    Ok(payload) => match client.ingest_vmware_collection(payload).await {
                        Ok(answer) => {
                            if answer.get("accepted").and_then(Value::as_bool) == Some(false) {
                                let reason = answer
                                    .get("reason")
                                    .and_then(Value::as_str)
                                    .unwrap_or("no reason given");
                                tracing::warn!(
                                    vmware_vcenter_id = %vcenter_id,
                                    reason,
                                    "The collection report of vCenter was not accepted"
                                );
                            }
                        }
                        Err(err) => {
                            tracing::warn!(
                                vmware_vcenter_id = %vcenter_id,
                                error = %err,
                                "failed to report VMware collection"
                            );
                        }
                    },
                    Err(err) => {
                        tracing::warn!(
                            vmware_vcenter_id = %vcenter_id,
                            error = %err,
                            "failed to serialize VMware collection report"
                        );
                    }
                }
            });
            self.vmware_tasks.lock().push(handle);
        }

        // Connection tests run immediately alongside collections so dashboard users do not wait.
        for raw in tests {
            let Some(job) = parse_vmware_connection_test_job(&raw) else {
                continue;
            };
            if !self
                .running_vmware_test_ids
                .lock()
                .insert(job.vmware_vcenter_connection_test_id.clone())
            {
                continue;
            }
            started += 1;
            let client = self.client.clone();
            let running_tests = Arc::clone(&self.running_vmware_test_ids);
            let deps = Arc::clone(&deps);
            let what = format!(
                "vCenter connection test {}",
                job.vmware_vcenter_connection_test_id
            );
            let handle = start(what, async move {
                let test_id = job.vmware_vcenter_connection_test_id.clone();
                let _running_guard = RunningSetGuard::new(running_tests, test_id.clone());
                let report = unreadable::part(VMwareCollector::test_with_deps(&job, &deps))
                    .await
                    .unwrap_or_else(|| unread::vmware_test(&job));
                match serde_json::to_value(&report) {
                    Ok(payload) => {
                        if let Err(err) = client.ingest_vmware_test(payload).await {
                            tracing::warn!(
                                vmware_test_id = %test_id,
                                error = %err,
                                "failed to report VMware test"
                            );
                        }
                    }
                    Err(err) => {
                        tracing::warn!(
                            vmware_test_id = %test_id,
                            error = %err,
                            "failed to serialize VMware test report"
                        );
                    }
                }
            });
            self.vmware_tasks.lock().push(handle);
        }

        Ok(started)
    }

    /// Returns the XCP-ng connection IDs currently being collected by this coordinator.
    pub fn running_xcp_ng_connection_ids(&self) -> Vec<String> {
        self.running_xcp_ng_ids.lock().iter().cloned().collect()
    }

    /// Awaits all currently spawned XCP-ng collection and connection test background tasks.
    #[cfg(test)]
    pub async fn wait_for_xcp_ng_tasks(&self) {
        loop {
            let handles: Vec<JoinHandle<()>> = {
                let mut guard = self.xcp_ng_tasks.lock();
                std::mem::take(&mut *guard)
            };
            if handles.is_empty() {
                break;
            }
            for handle in handles {
                let _ = handle.await;
            }
        }
    }

    /// Polls `POST /probe/xcp-ng/work`, runs up to [`XCP_NG_PROBE_COLLECTION_CONCURRENCY`]
    /// concurrent XCP-ng collections (Xen Orchestra OpenMetrics + REST events or direct XAPI
    /// JSON-RPC + RRD) and on-demand connection tests, and posts gzip-compressed collection
    /// reports to `POST /probe/xcp-ng/collection` and test reports to `POST /probe/xcp-ng/test`.
    pub async fn poll_xcp_ng_work_once(&self, now_ms: u64) -> Result<usize, ProbeClientError> {
        let deps = Arc::new(XcpNgCollectorDeps::production(
            self.config.trusted_cas.clone(),
            self.config.probe_version.clone(),
        ));
        self.poll_xcp_ng_work_once_with_deps(now_ms, deps).await
    }

    /// Same as [`Self::poll_xcp_ng_work_once`], with injectable transport/DNS dependencies for tests.
    pub async fn poll_xcp_ng_work_once_with_deps(
        &self,
        now_ms: u64,
        deps: Arc<XcpNgCollectorDeps>,
    ) -> Result<usize, ProbeClientError> {
        if !self.is_agentless_allowed() {
            return Ok(0);
        }
        let Some(fetch_guard) = AtomicFlagGuard::try_acquire(&self.xcp_ng_fetch_in_progress) else {
            tracing::debug!("Previous XCP-ng work request is still in flight.");
            return Ok(0);
        };
        let running = self.running_xcp_ng_connection_ids();
        let has_local_work = !running.is_empty() || !self.running_xcp_ng_test_ids.lock().is_empty();
        if !self.pending_work.should_poll(
            ProbePendingWorkFeature::XcpNg,
            has_local_work,
            None,
            now_ms,
        ) {
            return Ok(0);
        }
        if self.server_busy.is_backing_off(WORK_XCP_NG) {
            return Ok(0);
        }
        self.pending_work
            .mark_polled(ProbePendingWorkFeature::XcpNg, now_ms);

        let body = match self.client.fetch_xcp_ng_work(&running).await {
            Ok(b) => b,
            Err(err) if ServerBusyTracker::is_busy_error(&err) => {
                self.server_busy.note(WORK_XCP_NG, &err);
                return Ok(0);
            }
            Err(err) => return Err(err),
        };
        drop(fetch_guard);

        self.xcp_ng_tasks.lock().retain(|h| !h.is_finished());

        let collections = extract_array(&body, "collections");
        let tests = extract_array(&body, "tests");
        let mut started = 0usize;

        for raw_job in collections {
            let Some(job) = parse_collection_job(&raw_job) else {
                continue;
            };
            {
                let mut guard = self.running_xcp_ng_ids.lock();
                if guard.contains(&job.xcp_ng_connection_id) {
                    continue;
                }
                if guard.len() >= XCP_NG_PROBE_COLLECTION_CONCURRENCY {
                    tracing::warn!(
                        xcp_ng_connection_id = %job.xcp_ng_connection_id,
                        limit = XCP_NG_PROBE_COLLECTION_CONCURRENCY,
                        "XCP-ng collection skipped: concurrency limit already reached"
                    );
                    continue;
                }
                guard.insert(job.xcp_ng_connection_id.clone());
            }

            let client = self.client.clone();
            let state = self.xcp_ng_state.clone();
            let deps = Arc::clone(&deps);
            let running_set = Arc::clone(&self.running_xcp_ng_ids);
            let what = format!("The collection of XCP-ng pool {}", job.xcp_ng_connection_id);
            let handle = start(what, async move {
                let conn_id = job.xcp_ng_connection_id.clone();
                let _running_guard = RunningSetGuard::new(running_set, conn_id.clone());
                let collection = XcpNgCollector::collect_with_deps(&job, &state, &deps);
                let report = unreadable::part(collection)
                    .await
                    .unwrap_or_else(|| unread::xcp_ng_collection(&job));
                let label = if job.connection_name.is_empty() {
                    conn_id.as_str()
                } else {
                    job.connection_name.as_str()
                };
                tracing::debug!(
                    connection = %label,
                    status = %report.status,
                    error_code = ?report.error_code,
                    duration_in_ms = report.duration_in_ms,
                    "XCP-ng collection finished"
                );
                match serde_json::to_value(&report) {
                    Ok(payload) => match client.ingest_xcp_ng_collection(payload).await {
                        Ok(answer) if answer.get("accepted") == Some(&Value::Bool(false)) => {
                            let reason = answer
                                .get("reason")
                                .and_then(Value::as_str)
                                .unwrap_or("no reason given");
                            tracing::warn!(
                                xcp_ng_connection_id = %conn_id,
                                reason = %reason,
                                "The collection report of XCP-ng connection was not accepted"
                            );
                        }
                        Ok(_) => {}
                        Err(err) => {
                            tracing::warn!(
                                xcp_ng_connection_id = %conn_id,
                                error = %err,
                                "failed to report XCP-ng collection"
                            );
                        }
                    },
                    Err(err) => {
                        tracing::warn!(
                            xcp_ng_connection_id = %conn_id,
                            error = %err,
                            "failed to serialize XCP-ng collection report"
                        );
                    }
                }
            });
            self.xcp_ng_tasks.lock().push(handle);
            started += 1;
        }

        // Tests are a person waiting in the dashboard: run concurrently alongside collections.
        for raw_job in tests {
            let Some(job) = parse_connection_test_job(&raw_job) else {
                continue;
            };
            if !self
                .running_xcp_ng_test_ids
                .lock()
                .insert(job.xcp_ng_connection_test_id.clone())
            {
                continue;
            }

            let client = self.client.clone();
            let deps = Arc::clone(&deps);
            let running_tests = Arc::clone(&self.running_xcp_ng_test_ids);
            let what = format!("XCP-ng connection test {}", job.xcp_ng_connection_test_id);
            let handle = start(what, async move {
                let test_id = job.xcp_ng_connection_test_id.clone();
                let _running_guard = RunningSetGuard::new(running_tests, test_id.clone());
                let report = unreadable::part(XcpNgCollector::test_with_deps(&job, &deps))
                    .await
                    .unwrap_or_else(|| unread::xcp_ng_test(&job));
                match serde_json::to_value(&report) {
                    Ok(payload) => match client.ingest_xcp_ng_test(payload).await {
                        Ok(answer) if answer.get("accepted") == Some(&Value::Bool(false)) => {
                            let reason = answer
                                .get("reason")
                                .and_then(Value::as_str)
                                .unwrap_or("no reason given");
                            tracing::warn!(
                                xcp_ng_test_id = %test_id,
                                reason = %reason,
                                "The XCP-ng connection test report was not accepted"
                            );
                        }
                        Ok(_) => {}
                        Err(err) => {
                            tracing::warn!(
                                xcp_ng_test_id = %test_id,
                                error = %err,
                                "failed to report XCP-ng test"
                            );
                        }
                    },
                    Err(err) => {
                        tracing::warn!(
                            xcp_ng_test_id = %test_id,
                            error = %err,
                            "failed to serialize XCP-ng test report"
                        );
                    }
                }
            });
            self.xcp_ng_tasks.lock().push(handle);
            started += 1;
        }

        Ok(started)
    }

    /// Returns the IDs of storage array connections currently being collected by this probe.
    pub fn running_storage_array_connection_ids(&self) -> Vec<String> {
        self.running_storage_array_ids
            .lock()
            .iter()
            .cloned()
            .collect()
    }

    /// Awaits every currently spawned storage array collection and connection test task.
    #[cfg(test)]
    pub async fn wait_for_storage_array_tasks(&self) {
        loop {
            let handles: Vec<JoinHandle<()>> = {
                let mut tasks = self.storage_array_tasks.lock();
                std::mem::take(&mut *tasks)
            };
            if handles.is_empty() {
                break;
            }
            for handle in handles {
                let _ = handle.await;
            }
        }
    }

    /// Polls `POST /probe/storage-array/work`, runs up to
    /// [`STORAGE_ARRAY_PROBE_COLLECTION_CONCURRENCY`] concurrent storage array collections
    /// (Dell PowerMax Unisphere, HPE Nimble, HPE 3PAR/Primera/Alletra WSAPI) and urgent
    /// connection tests, and posts gzip-compressed collection reports to
    /// `POST /probe/storage-array/collection` and test reports to `POST /probe/storage-array/test`.
    pub async fn poll_storage_array_work_once(
        &self,
        now_ms: u64,
    ) -> Result<usize, ProbeClientError> {
        let deps = storage_array_production_deps(
            self.config.trusted_cas.clone(),
            self.config.probe_version.clone(),
        );
        self.poll_storage_array_work_once_with_deps(now_ms, deps)
            .await
    }

    /// Same as [`Self::poll_storage_array_work_once`], with injectable transport/DNS dependencies for tests.
    pub async fn poll_storage_array_work_once_with_deps(
        &self,
        now_ms: u64,
        deps: Arc<StorageArrayPollerDeps>,
    ) -> Result<usize, ProbeClientError> {
        if !self.is_agentless_allowed() {
            return Ok(0);
        }
        let Some(fetch_guard) = AtomicFlagGuard::try_acquire(&self.storage_array_fetch_in_progress)
        else {
            tracing::debug!("Previous storage array work request is still in flight.");
            return Ok(0);
        };
        let running = self.running_storage_array_connection_ids();
        let has_local_work =
            !running.is_empty() || !self.running_storage_array_test_ids.lock().is_empty();
        if !self.pending_work.should_poll(
            ProbePendingWorkFeature::StorageArray,
            has_local_work,
            None,
            now_ms,
        ) {
            return Ok(0);
        }
        if self.server_busy.is_backing_off(WORK_STORAGE_ARRAY) {
            return Ok(0);
        }
        self.pending_work
            .mark_polled(ProbePendingWorkFeature::StorageArray, now_ms);

        let body = match self.client.fetch_storage_array_work(&running).await {
            Ok(b) => b,
            Err(err) if ServerBusyTracker::is_busy_error(&err) => {
                self.server_busy.note(WORK_STORAGE_ARRAY, &err);
                return Ok(0);
            }
            Err(err) => return Err(err),
        };
        drop(fetch_guard);

        self.storage_array_tasks.lock().retain(|h| !h.is_finished());

        let collections = extract_array(&body, "collections");
        let tests = extract_array(&body, "tests");
        let mut started = 0usize;

        for raw_job in collections {
            let Some(job) = StorageArrayCollectionJob::from_json(&raw_job) else {
                continue;
            };
            {
                let mut guard = self.running_storage_array_ids.lock();
                if guard.contains(&job.storage_array_connection_id) {
                    continue;
                }
                if guard.len() >= STORAGE_ARRAY_PROBE_COLLECTION_CONCURRENCY {
                    tracing::warn!(
                        storage_array_connection_id = %job.storage_array_connection_id,
                        limit = STORAGE_ARRAY_PROBE_COLLECTION_CONCURRENCY,
                        "Storage array collection skipped: concurrency limit already reached"
                    );
                    continue;
                }
                guard.insert(job.storage_array_connection_id.clone());
            }

            let client = self.client.clone();
            let state = Arc::clone(&self.storage_array_state);
            let deps = Arc::clone(&deps);
            let running_set = Arc::clone(&self.running_storage_array_ids);
            let what = format!(
                "The collection of storage array {}",
                job.storage_array_connection_id
            );
            let handle = start(what, async move {
                let conn_id = job.storage_array_connection_id.clone();
                let _running_guard = RunningSetGuard::new(running_set, conn_id.clone());
                let report = unreadable::part(collect_storage_array(&job, &state, &deps))
                    .await
                    .unwrap_or_else(|| unread::storage_array_collection(&job));
                let label = if job.connection_name.is_empty() {
                    conn_id.as_str()
                } else {
                    job.connection_name.as_str()
                };
                tracing::debug!(
                    connection = %label,
                    status = %report.status,
                    error_code = ?report.error_code,
                    duration_in_ms = report.duration_in_ms,
                    "Storage array collection finished"
                );
                let payload = storage_array_report_to_json(&report);
                match client.ingest_storage_array_collection(payload).await {
                    Ok(answer) if answer.get("accepted") == Some(&Value::Bool(false)) => {
                        let reason = answer
                            .get("reason")
                            .and_then(Value::as_str)
                            .unwrap_or("no reason given");
                        tracing::warn!(
                            storage_array_connection_id = %conn_id,
                            reason = %reason,
                            "The collection report of storage array connection was not accepted"
                        );
                    }
                    Ok(_) => {}
                    Err(err) => {
                        tracing::warn!(
                            storage_array_connection_id = %conn_id,
                            error = %err,
                            "failed to report storage array collection"
                        );
                    }
                }
            });
            self.storage_array_tasks.lock().push(handle);
            started += 1;
        }

        // Tests are a person waiting in the dashboard: run concurrently alongside collections.
        for raw_job in tests {
            let Some(job) = StorageArrayConnectionTestJob::from_json(&raw_job) else {
                continue;
            };
            if !self
                .running_storage_array_test_ids
                .lock()
                .insert(job.storage_array_connection_test_id.clone())
            {
                continue;
            }

            let client = self.client.clone();
            let deps = Arc::clone(&deps);
            let running_tests = Arc::clone(&self.running_storage_array_test_ids);
            let what = format!(
                "Storage array connection test {}",
                job.storage_array_connection_test_id
            );
            let handle = start(what, async move {
                let test_id = job.storage_array_connection_test_id.clone();
                let _running_guard = RunningSetGuard::new(running_tests, test_id.clone());
                let report = unreadable::part(test_storage_array(&job, &deps))
                    .await
                    .unwrap_or_else(|| unread::storage_array_test(&job));
                let payload = storage_array_test_report_to_json(&report);
                match client.ingest_storage_array_test(payload).await {
                    Ok(answer) if answer.get("accepted") == Some(&Value::Bool(false)) => {
                        let reason = answer
                            .get("reason")
                            .and_then(Value::as_str)
                            .unwrap_or("no reason given");
                        tracing::warn!(
                            storage_array_test_id = %test_id,
                            reason = %reason,
                            "The storage array connection test report was not accepted"
                        );
                    }
                    Ok(_) => {}
                    Err(err) => {
                        tracing::warn!(
                            storage_array_test_id = %test_id,
                            error = %err,
                            "failed to report storage array test"
                        );
                    }
                }
            });
            self.storage_array_tasks.lock().push(handle);
            started += 1;
        }

        Ok(started)
    }
}
