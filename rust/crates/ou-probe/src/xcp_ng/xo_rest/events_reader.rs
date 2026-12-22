//! Xen Orchestra watermark planners and events/backup reader.

use super::*;

// --- Message & Backup watermark planners -------------------------------------

/// Selects messages newer than `watermark` (deduping at `readUntil`), oldest first, capped at `max`
/// (`selectNewMessages` in `XapiCollector.ts`).
pub fn select_new_messages(
    watermark: &XcpNgMessageWatermark,
    received: Vec<XcpNgPoolMessage>,
    max: usize,
) -> (Vec<XcpNgPoolMessage>, XcpNgMessageWatermark) {
    let read_until = DateTime::parse_from_rfc3339(&watermark.read_until)
        .map(|dt| dt.timestamp_millis())
        .unwrap_or(0);
    let seen: HashSet<&str> = watermark
        .uuids_at_read_until
        .iter()
        .map(String::as_str)
        .collect();

    let mut fresh: Vec<(i64, XcpNgPoolMessage)> = received
        .into_iter()
        .filter_map(|msg| {
            let ts = DateTime::parse_from_rfc3339(&msg.timestamp)
                .ok()?
                .timestamp_millis();
            if ts > read_until || (ts == read_until && !seen.contains(msg.uuid.as_str())) {
                Some((ts, msg))
            } else {
                None
            }
        })
        .collect();

    fresh.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.uuid.cmp(&b.1.uuid)));
    fresh.truncate(max);

    let Some((newest_ts, _)) = fresh.last() else {
        return (Vec::new(), watermark.clone());
    };
    let newest = *newest_ts;
    let at_newest: Vec<String> = fresh
        .iter()
        .filter(|(ts, _)| *ts == newest)
        .map(|(_, m)| m.uuid.clone())
        .collect();

    let uuids_at_read_until = if newest == read_until {
        let mut combined = watermark.uuids_at_read_until.clone();
        for id in at_newest {
            if !combined.contains(&id) {
                combined.push(id);
            }
        }
        combined
    } else {
        at_newest
    };

    let next_watermark = XcpNgMessageWatermark {
        read_until: to_iso_from_ms(newest).unwrap_or_else(|| watermark.read_until.clone()),
        uuids_at_read_until,
    };
    let messages = fresh.into_iter().map(|(_, m)| m).collect();
    (messages, next_watermark)
}

pub(super) fn get_backup_read_since(watermark: Option<&XcpNgBackupWatermark>, now_ms: i64) -> i64 {
    if let Some(wm) = watermark {
        wm.read_since.max(0)
    } else {
        (now_ms - XCP_NG_BACKUP_FIRST_READ_LOOKBACK_MS).max(0)
    }
}

pub(super) fn merge_backup_summaries(
    first: Vec<XoBackupLogSummary>,
    second: Vec<XoBackupLogSummary>,
) -> Vec<XoBackupLogSummary> {
    let mut by_id: HashMap<String, XoBackupLogSummary> = HashMap::new();
    for summary in first.into_iter().chain(second) {
        match by_id.get(&summary.id) {
            None => {
                by_id.insert(summary.id.clone(), summary);
            }
            Some(existing) if existing.status == "pending" && summary.status != "pending" => {
                by_id.insert(summary.id.clone(), summary);
            }
            _ => {}
        }
    }
    let mut merged: Vec<XoBackupLogSummary> = by_id.into_values().collect();
    merged.sort_by(|a, b| a.start.cmp(&b.start).then_with(|| a.id.cmp(&b.id)));
    merged
}

pub(super) fn plan_backup_read(
    watermark: Option<&XcpNgBackupWatermark>,
    summaries: &[XoBackupLogSummary],
) -> (Vec<XoBackupLogSummary>, Vec<String>) {
    let delivered: HashSet<&str> = watermark
        .map(|wm| wm.delivered_run_ids.iter().map(String::as_str).collect())
        .unwrap_or_default();

    let mut by_job: BTreeMap<String, Vec<XoBackupLogSummary>> = BTreeMap::new();
    for s in summaries {
        if s.status != "pending" && !delivered.contains(s.id.as_str()) {
            by_job.entry(s.job_id.clone()).or_default().push(s.clone());
        }
    }

    let mut kept = Vec::new();
    let mut passed_over = Vec::new();
    for (_, mut list) in by_job {
        list.sort_by(|a, b| a.start.cmp(&b.start).then_with(|| a.id.cmp(&b.id)));
        let cut = list
            .len()
            .saturating_sub(XCP_NG_MAX_BACKUP_RUNS_PER_JOB_PER_READ);
        for s in list.drain(..cut) {
            passed_over.push(s.id);
        }
        kept.extend(list);
    }

    kept.sort_by(|a, b| a.start.cmp(&b.start).then_with(|| a.id.cmp(&b.id)));
    kept.truncate(XCP_NG_MAX_BACKUP_RUNS_PER_COLLECTION);
    (kept, passed_over)
}

pub(super) fn advance_backup_watermark(
    watermark: Option<&XcpNgBackupWatermark>,
    summaries: &[XoBackupLogSummary],
    newly_delivered: &[String],
    now_ms: i64,
) -> XcpNgBackupWatermark {
    let read_since = get_backup_read_since(watermark, now_ms);
    let mut delivered: HashSet<String> = watermark
        .map(|wm| wm.delivered_run_ids.iter().cloned().collect())
        .unwrap_or_default();
    for id in newly_delivered {
        delivered.insert(id.clone());
    }

    let mut newest = read_since;
    for s in summaries {
        if s.start > newest {
            newest = s.start;
        }
    }
    if summaries.is_empty() {
        newest = read_since.max(now_ms - XCP_NG_BACKUP_FIRST_READ_LOOKBACK_MS);
    }

    let give_up_before = now_ms - XCP_NG_BACKUP_PENDING_GIVE_UP_MS;
    let mut tracked = Vec::new();
    let mut listed = HashSet::new();
    for s in summaries {
        listed.insert(s.id.as_str());
        if delivered.contains(&s.id) {
            continue;
        }
        if s.status == "pending" && s.start < give_up_before {
            continue;
        }
        tracked.push(XcpNgTrackedBackupRun {
            run_id: s.id.clone(),
            start: s.start,
        });
    }
    if let Some(wm) = watermark {
        for run in &wm.tracked_runs {
            if !listed.contains(run.run_id.as_str())
                && !delivered.contains(&run.run_id)
                && run.start >= give_up_before
                && !tracked.iter().any(|t| t.run_id == run.run_id)
            {
                tracked.push(run.clone());
            }
        }
    }
    tracked.sort_by_key(|r| r.start);
    if tracked.len() > XCP_NG_MAX_TRACKED_BACKUP_RUNS {
        let drop_n = tracked.len() - XCP_NG_MAX_TRACKED_BACKUP_RUNS;
        tracked.drain(..drop_n);
    }

    let delivered_run_ids: Vec<String> = summaries
        .iter()
        .filter(|s| s.start >= newest && delivered.contains(&s.id))
        .map(|s| s.id.clone())
        .collect();

    XcpNgBackupWatermark {
        read_since: newest,
        delivered_run_ids,
        tracked_runs: tracked,
    }
}

// --- Events reader (`XenOrchestraEventsReader.ts`) ---------------------------

/// Checks whether the token summary blocks reading events altogether (`getXoEventsBlocker`).
pub fn get_xo_events_blocker(summary: Option<&XcpNgApiTokenSummary>) -> Option<&'static str> {
    let s = summary?;
    if s.error_code == Some(XcpNgCollectionErrorCode::TokenRejected) {
        return Some("Xen Orchestra refused the API token, so alarms, HA and backups were not read. Create a new token for the read-only user and save it on the connection.");
    }
    if s.error_code == Some(XcpNgCollectionErrorCode::TokenNotReadOnly) {
        return Some("The API token could change Xen Orchestra, so OneUptime does not use it: alarms, HA and backups were not read. Save a token of a user holding only a copy of the built-in Read only role.");
    }
    if s.can_read_alarms == Some(false) {
        return Some("The API token cannot read alarms, so alarms, HA and backups were not read. Give its user a copy of Xen Orchestra's built-in Read only role.");
    }
    if s.can_read_messages == Some(false) {
        return Some("The API token cannot read messages, so alarms, HA and backups were not read. Give its user a copy of Xen Orchestra's built-in Read only role.");
    }
    None
}

/// Checks whether the token summary blocks reading backup logs (`getXoBackupsBlocker`).
pub fn get_xo_backups_blocker(summary: Option<&XcpNgApiTokenSummary>) -> Option<&'static str> {
    if summary.and_then(|s| s.can_read_backup_logs) == Some(false) {
        Some("The API token cannot read backup logs, so backups were not read (alarms and HA still are). Give its user a copy of Xen Orchestra's built-in Read only role.")
    } else {
        None
    }
}

pub(super) struct XoReadErr {
    message: String,
    status: Option<u16>,
    is_explained: bool,
}

/// Reads Xen Orchestra pools HA/master, messages/alarms, backups, and missing patches (#10997).
pub struct XenOrchestraEventsReader {
    transport: Arc<dyn XcpNgTransport>,
    where_str: String,
    token: String,
    user_agent: String,
    started_at_ms: i64,
    budget_ms: i64,
    now: Arc<dyn Fn() -> DateTime<Utc> + Send + Sync>,
    token_rejected: bool,
}

impl std::fmt::Debug for XenOrchestraEventsReader {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("XenOrchestraEventsReader")
            .field("where", &self.where_str)
            .field("token_rejected", &self.token_rejected)
            .finish()
    }
}

/// Input parameters for [`XenOrchestraEventsReader::read`].
pub struct XoEventsReadRequest<'a> {
    /// HTTP transport targeting the Xen Orchestra host.
    pub transport: Arc<dyn XcpNgTransport>,
    /// Display target address used in user-facing error descriptions.
    pub where_str: String,
    /// Xen Orchestra REST API authentication token.
    pub token: String,
    /// Current persisted watermarks and patch check flag.
    pub state: &'a XcpNgEventsJobState,
    /// Known pool UUIDs discovered during OpenMetrics collection.
    pub pool_ids: &'a [String],
    /// Optional pre-validated API token capability summary.
    pub token_summary: Option<&'a XcpNgApiTokenSummary>,
    /// Clock provider for budget checks.
    pub now: Arc<dyn Fn() -> DateTime<Utc> + Send + Sync>,
    /// Maximum wall-clock duration allowed for reading events.
    pub budget: Duration,
    /// Probe version string placed in the `User-Agent` header.
    pub probe_version: &'a str,
}

impl std::fmt::Debug for XoEventsReadRequest<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("XoEventsReadRequest")
            .field("where_str", &self.where_str)
            .field("pool_ids", &self.pool_ids)
            .field("budget", &self.budget)
            .field("probe_version", &self.probe_version)
            .finish_non_exhaustive()
    }
}

impl XenOrchestraEventsReader {
    /// Reads all configured Xen Orchestra REST events within `req.budget`.
    pub async fn read(req: XoEventsReadRequest<'_>) -> XcpNgEventsReport {
        let mut reader = Self {
            transport: req.transport,
            where_str: req.where_str,
            token: req.token,
            user_agent: xcp_ng_user_agent(req.probe_version),
            started_at_ms: (req.now)().timestamp_millis(),
            budget_ms: i64::try_from(req.budget.as_millis()).unwrap_or(90_000),
            now: req.now,
            token_rejected: false,
        };
        reader
            .read_all(req.state, req.pool_ids, req.token_summary)
            .await
    }

    fn is_over_budget(&self) -> bool {
        (self.now)().timestamp_millis() - self.started_at_ms > self.budget_ms
    }

    async fn get_json(&mut self, path: &str) -> Result<Value, XoReadErr> {
        if self.token_rejected {
            return Err(XoReadErr {
                message: "Xen Orchestra refused the API token.".to_string(),
                status: Some(401),
                is_explained: false,
            });
        }
        let mut headers = BTreeMap::new();
        headers.insert("User-Agent".to_string(), self.user_agent.clone());
        headers.insert("Accept".to_string(), "application/json".to_string());
        headers.insert(
            "Cookie".to_string(),
            format!("authenticationToken={}", self.token),
        );

        let resp = self
            .transport
            .send(XcpNgHttpRequest {
                method: "GET".to_string(),
                path: path.to_string(),
                headers,
                body: None,
            })
            .await
            .map_err(|err| XoReadErr {
                message: format!("Xen Orchestra at {} did not answer: {err}", self.where_str),
                status: None,
                is_explained: false,
            })?;

        if resp.status == 200 {
            return read_json_body(&resp).ok_or_else(|| XoReadErr {
                message: format!(
                    "Xen Orchestra at {} answered with something that is not JSON.",
                    self.where_str
                ),
                status: Some(200),
                is_explained: false,
            });
        }
        if resp.status == 401 {
            self.token_rejected = true;
            return Err(XoReadErr {
                message: format!(
                    "Xen Orchestra at {} refused the API token: it is wrong, or it expired. Create a new token for the read-only user and save it on the connection.",
                    self.where_str
                ),
                status: Some(401),
                is_explained: false,
            });
        }
        Err(XoReadErr {
            message: format!(
                "Xen Orchestra at {} answered HTTP {}.",
                self.where_str, resp.status
            ),
            status: Some(resp.status),
            is_explained: false,
        })
    }

    fn describe_err(&self, err: &XoReadErr, what: &str) -> String {
        if err.is_explained {
            return err.message.clone();
        }
        match err.status {
            Some(403) => format!(
                "Xen Orchestra at {} does not let the API token read {what} (HTTP 403). Give its user a copy of the built-in Read only role.",
                self.where_str
            ),
            Some(404) => format!(
                "Xen Orchestra at {} has no REST API for {what} (HTTP 404). It needs Xen Orchestra 6.9 or later.",
                self.where_str
            ),
            _ => err.message.clone(),
        }
    }

    async fn read_all(
        &mut self,
        state: &XcpNgEventsJobState,
        pool_ids_in: &[String],
        token_summary: Option<&XcpNgApiTokenSummary>,
    ) -> XcpNgEventsReport {
        let mut report = XcpNgEventsReport::default();

        if let Some(blocker) = get_xo_events_blocker(token_summary) {
            report.problems.messages = Some(blocker.to_string());
            report.problems.backups = Some(blocker.to_string());
            return report;
        }
        if !is_cookie_safe_token(&self.token) {
            let problem = "The API token holds characters Xen Orchestra's tokens never do, so it was not sent. Copy the token again.".to_string();
            report.problems.messages = Some(problem.clone());
            report.problems.backups = Some(problem);
            return report;
        }

        let pool_ids: HashSet<String> = pool_ids_in
            .iter()
            .map(|p| p.trim().to_ascii_lowercase())
            .collect();

        // 1. Pool HA & master
        let mut pool_states: HashMap<String, XcpNgPoolState> = HashMap::new();
        let pools_path = build_xo_path("/rest/v0/pools", &[("fields", Some(XO_POOL_FIELDS))]);
        match self.get_json(&pools_path).await {
            Ok(json) => {
                for ps in read_xo_pools(&json) {
                    if pool_ids.contains(&ps.pool_id) {
                        pool_states.insert(ps.pool_id.clone(), ps);
                    }
                }
            }
            Err(err) => {
                report.problems.messages = Some(self.describe_err(&err, "its pools"));
            }
        }

        // 2. Messages & alarms
        if !self.token_rejected {
            match self
                .read_messages(state, &pool_ids, &pool_states, token_summary)
                .await
            {
                Ok(pools) => report.pools = pools,
                Err(err) => {
                    report.problems.messages = Some(self.describe_err(&err, "its alarms"));
                    report.pools.clear();
                }
            }
        }

        // Preserve pool HA/master state even when messages weren't read.
        for (pid, ps) in &pool_states {
            if !report.pools.iter().any(|p| p.pool_id == *pid) {
                if let Some(known) = state
                    .pools
                    .iter()
                    .find(|p| p.pool_id.eq_ignore_ascii_case(pid))
                {
                    if let Some(wm) = known.message_watermark.clone() {
                        report.pools.push(XcpNgPoolEventsReport {
                            pool_id: pid.clone(),
                            pool_state: Some(ps.clone()),
                            messages: Vec::new(),
                            message_watermark: wm,
                            cleared_message_ids: Vec::new(),
                        });
                    }
                }
            }
        }

        // 3. Backups
        if let Some(blocker) = get_xo_backups_blocker(token_summary) {
            report.problems.backups = Some(blocker.to_string());
        } else if !self.token_rejected && !self.is_over_budget() {
            match self.read_backups(state.backup_watermark.as_ref()).await {
                Ok((runs, wm, jobs, warning)) => {
                    report.backup_runs = Some(runs);
                    report.backup_watermark = Some(wm);
                    report.backup_jobs = jobs;
                    if let Some(w) = warning {
                        report.warnings.push(w);
                    }
                }
                Err(err) => {
                    report.problems.backups = Some(self.describe_err(&err, "its backup logs"));
                }
            }
        } else if !self.token_rejected {
            report.warnings.push(
                "Backups were not read this time: reading Xen Orchestra took too long. They are read next time."
                    .to_string(),
            );
        }

        // 4. Missing patches (every 6h)
        if state.check_patches && !self.token_rejected {
            match self.read_patches(&pool_ids).await {
                Ok(patches) => report.host_patches = Some(patches),
                Err(err) => {
                    report.problems.patches = Some(self.describe_err(&err, "its hosts' patches"));
                }
            }
        }

        if self.token_rejected {
            let problem = format!(
                "Xen Orchestra at {} refused the API token: it is wrong, or it expired. Create a new token for the read-only user and save it on the connection.",
                self.where_str
            );
            report.problems.messages = Some(problem.clone());
            report.problems.backups = Some(problem);
            report.backup_runs = None;
            report.backup_watermark = None;
            report.backup_jobs = None;
            report.host_patches = None;
            report.pools.clear();
        }

        report
    }

    async fn read_messages(
        &mut self,
        state: &XcpNgEventsJobState,
        pool_ids: &HashSet<String>,
        pool_states: &HashMap<String, XcpNgPoolState>,
        token_summary: Option<&XcpNgApiTokenSummary>,
    ) -> Result<Vec<XcpNgPoolEventsReport>, XoReadErr> {
        let mut states_by_id: BTreeMap<String, XcpNgPoolEventsJobState> = BTreeMap::new();
        for p in &state.pools {
            let pid = p.pool_id.to_ascii_lowercase();
            if pool_ids.contains(&pid) {
                let mut cloned = p.clone();
                cloned.pool_id = pid.clone();
                states_by_id.insert(pid, cloned);
            }
        }
        for pid in pool_ids {
            states_by_id
                .entry(pid.clone())
                .or_insert_with(|| XcpNgPoolEventsJobState {
                    pool_id: pid.clone(),
                    message_watermark: None,
                    open_message_ids: Vec::new(),
                });
        }

        let mut reports = Vec::new();
        let mut with_watermark = Vec::new();
        for pool in states_by_id.into_values() {
            if pool.message_watermark.is_some() {
                with_watermark.push(pool);
            } else {
                let wm = self.read_first_watermark(&pool.pool_id).await?;
                reports.push(XcpNgPoolEventsReport {
                    pool_state: pool_states.get(&pool.pool_id).cloned(),
                    pool_id: pool.pool_id,
                    messages: Vec::new(),
                    message_watermark: wm,
                    cleared_message_ids: Vec::new(),
                });
            }
        }
        if with_watermark.is_empty() {
            return Ok(reports);
        }

        let since_secs: Vec<(String, i64)> = with_watermark
            .iter()
            .map(|p| {
                let ts_ms = p
                    .message_watermark
                    .as_ref()
                    .and_then(|w| DateTime::parse_from_rfc3339(&w.read_until).ok())
                    .map(|dt| dt.timestamp_millis())
                    .unwrap_or(0);
                (p.pool_id.clone(), ((ts_ms / 1000) - 1).max(0))
            })
            .collect();
        let since_ms: Vec<(String, i64)> = since_secs
            .iter()
            .map(|(pid, s)| (pid.clone(), s.saturating_mul(1000)))
            .collect();

        let mut received = Vec::new();
        if let (Some(msg_filter), Some(alarm_filter)) = (
            build_xo_per_pool_time_filter(&since_secs),
            build_xo_per_pool_time_filter(&since_ms),
        ) {
            let msg_path = build_xo_path(
                "/rest/v0/messages",
                &[
                    ("fields", Some(XO_MESSAGE_FIELDS)),
                    ("filter", Some(msg_filter.as_str())),
                ],
            );
            let alarm_path = build_xo_path(
                "/rest/v0/alarms",
                &[
                    ("fields", Some(XO_ALARM_FIELDS)),
                    ("filter", Some(alarm_filter.as_str())),
                ],
            );
            received.extend(read_xo_messages(&self.get_json(&msg_path).await?));
            received.extend(read_xo_alarms(&self.get_json(&alarm_path).await?));
        }

        let can_read_messages = token_summary.and_then(|s| s.can_read_messages) == Some(true);
        for pool in with_watermark {
            let Some(wm) = pool.message_watermark.as_ref() else {
                continue;
            };
            let pool_msgs: Vec<XcpNgPoolMessage> = received
                .iter()
                .filter(|m| m.pool_id == pool.pool_id)
                .cloned()
                .collect();
            let (selected, next_wm) =
                select_new_messages(wm, pool_msgs, XCP_NG_MAX_EVENT_MESSAGES_PER_POOL);
            let cleared = self
                .find_cleared_messages(&pool.open_message_ids, can_read_messages)
                .await;
            reports.push(XcpNgPoolEventsReport {
                pool_state: pool_states.get(&pool.pool_id).cloned(),
                pool_id: pool.pool_id,
                messages: selected,
                message_watermark: next_wm,
                cleared_message_ids: cleared,
            });
        }

        Ok(reports)
    }

    async fn read_first_watermark(
        &mut self,
        pool_id: &str,
    ) -> Result<XcpNgMessageWatermark, XoReadErr> {
        let Some(filter) = build_xo_pool_filter(pool_id) else {
            return Ok(XcpNgMessageWatermark {
                read_until: to_iso_from_seconds(0),
                uuids_at_read_until: Vec::new(),
            });
        };
        let msg_path = build_xo_path(
            "/rest/v0/messages",
            &[
                ("fields", Some("id,name,time,$pool")),
                ("filter", Some(filter.as_str())),
            ],
        );
        let alarm_path = build_xo_path(
            "/rest/v0/alarms",
            &[
                ("fields", Some("id,name,time,$pool")),
                ("filter", Some(filter.as_str())),
            ],
        );
        let mut known = read_xo_messages(&self.get_json(&msg_path).await?);
        known.extend(read_xo_alarms(&self.get_json(&alarm_path).await?));

        let mut newest = 0i64;
        for m in &known {
            if let Ok(dt) = DateTime::parse_from_rfc3339(&m.timestamp) {
                newest = newest.max(dt.timestamp_millis());
            }
        }
        let uuids_at_read_until = known
            .into_iter()
            .filter(|m| {
                DateTime::parse_from_rfc3339(&m.timestamp)
                    .map(|dt| dt.timestamp_millis())
                    .unwrap_or(-1)
                    == newest
            })
            .map(|m| m.uuid)
            .collect();

        Ok(XcpNgMessageWatermark {
            read_until: to_iso_from_ms(newest).unwrap_or_else(|| to_iso_from_seconds(0)),
            uuids_at_read_until,
        })
    }

    async fn find_cleared_messages(
        &mut self,
        open_ids: &[String],
        can_read_messages: bool,
    ) -> Vec<String> {
        if open_ids.is_empty() || !can_read_messages {
            return Vec::new();
        }
        let mut unique = Vec::new();
        for id in open_ids {
            if !unique.contains(id) {
                unique.push(id.clone());
            }
        }

        let mut cleared = Vec::new();
        for chunk in unique.chunks(XCP_NG_OPEN_MESSAGE_ID_CHUNK) {
            if self.is_over_budget() {
                break;
            }
            let Some(filter) = build_xo_id_filter(chunk) else {
                continue;
            };
            let mp = build_xo_path(
                "/rest/v0/messages",
                &[("fields", Some("id")), ("filter", Some(filter.as_str()))],
            );
            let ap = build_xo_path(
                "/rest/v0/alarms",
                &[("fields", Some("id")), ("filter", Some(filter.as_str()))],
            );
            let (Ok(m_json), Ok(a_json)) = (self.get_json(&mp).await, self.get_json(&ap).await)
            else {
                continue;
            };
            let mut present = read_xo_ids(&m_json);
            present.extend(read_xo_ids(&a_json));
            for id in chunk {
                if !present.contains(id) {
                    cleared.push(id.clone());
                }
            }
        }
        cleared
    }

    async fn read_backups(
        &mut self,
        watermark: Option<&XcpNgBackupWatermark>,
    ) -> Result<
        (
            Vec<XcpNgBackupRun>,
            XcpNgBackupWatermark,
            Option<Vec<XcpNgBackupJobInfo>>,
            Option<String>,
        ),
        XoReadErr,
    > {
        let now_ms = (self.now)().timestamp_millis();
        let read_since = get_backup_read_since(watermark, now_ms);
        let since_filter = build_xo_backup_log_filter(read_since);
        let since_path = build_xo_path(
            "/rest/v0/backup-logs",
            &[
                ("fields", Some(XO_BACKUP_LOG_SUMMARY_FIELDS)),
                ("filter", Some(since_filter.as_str())),
            ],
        );
        let since_summaries = read_xo_backup_log_summaries(&self.get_json(&since_path).await?);

        let mut tracked_ids = Vec::new();
        if let Some(wm) = watermark {
            for r in &wm.tracked_runs {
                if !r.run_id.is_empty() && !tracked_ids.contains(&r.run_id) {
                    tracked_ids.push(r.run_id.clone());
                }
            }
        }
        let mut tracked_summaries = Vec::new();
        for chunk in tracked_ids.chunks(XCP_NG_OPEN_MESSAGE_ID_CHUNK) {
            if let Some(filter) = build_xo_id_filter(chunk) {
                let path = build_xo_path(
                    "/rest/v0/backup-logs",
                    &[
                        ("fields", Some(XO_BACKUP_LOG_SUMMARY_FIELDS)),
                        ("filter", Some(filter.as_str())),
                    ],
                );
                tracked_summaries
                    .extend(read_xo_backup_log_summaries(&self.get_json(&path).await?));
            }
        }

        let summaries = merge_backup_summaries(since_summaries, tracked_summaries);
        let (to_fetch, mut delivered) = plan_backup_read(watermark, &summaries);

        let mut runs = Vec::new();
        for summary in to_fetch {
            if self.is_over_budget() {
                break;
            }
            let encoded_id = utf8_percent_encode(&summary.id, NON_ALPHANUMERIC).to_string();
            let path = format!("/rest/v0/backup-logs/{encoded_id}");
            match self.get_json(&path).await {
                Ok(json) => {
                    if let Some(mut run) = read_xo_backup_run(&json) {
                        if run.job_name == run.job_id && !summary.job_name.is_empty() {
                            run.job_name = summary.job_name.clone();
                        }
                        runs.push(run);
                    }
                    delivered.push(summary.id);
                }
                Err(err) => {
                    if self.token_rejected {
                        return Err(err);
                    }
                }
            }
        }

        let mut jobs = None;
        let mut jobs_warning = None;
        let jobs_path = build_xo_path(
            "/rest/v0/backup-jobs",
            &[("fields", Some(XO_BACKUP_JOB_FIELDS))],
        );
        let sched_path = build_xo_path(
            "/rest/v0/schedules",
            &[("fields", Some(XO_SCHEDULE_FIELDS))],
        );
        match (
            self.get_json(&jobs_path).await,
            self.get_json(&sched_path).await,
        ) {
            (Ok(jobs_json), Ok(sched_json)) => {
                let (built_jobs, job_count, sched_count) =
                    build_xo_backup_job_infos(&jobs_json, &sched_json);
                let unreadable = (job_count == 0 && !summaries.is_empty())
                    || (job_count > 0 && sched_count == 0);
                if unreadable {
                    jobs_warning = Some(
                        "The API token reads no backup jobs or no schedules, so how often each VM is backed up is not known and VM Not Backed Up cannot fire. Give the token's user read access to backup jobs and schedules."
                            .to_string(),
                    );
                } else {
                    jobs = Some(built_jobs);
                }
            }
            (Err(err), _) | (_, Err(err)) => {
                if self.token_rejected {
                    return Err(err);
                }
            }
        }

        let next_watermark = advance_backup_watermark(watermark, &summaries, &delivered, now_ms);
        Ok((runs, next_watermark, jobs, jobs_warning))
    }

    async fn read_patches(
        &mut self,
        pool_ids: &HashSet<String>,
    ) -> Result<Vec<XcpNgHostPatches>, XoReadErr> {
        let hosts_path = build_xo_path("/rest/v0/hosts", &[("fields", Some(XO_HOST_FIELDS))]);
        let hosts: Vec<XoHostReading> = read_xo_hosts(&self.get_json(&hosts_path).await?)
            .into_iter()
            .filter(|h| pool_ids.contains(&h.pool_id) && h.is_running)
            .take(XO_MAX_HOSTS_PER_PATCH_CHECK)
            .collect();

        let transport = Arc::clone(&self.transport);
        let token = self.token.clone();
        let user_agent = self.user_agent.clone();
        let where_str = self.where_str.clone();
        let now_fn = Arc::clone(&self.now);
        let started_at_ms = self.started_at_ms;
        let budget_ms = self.budget_ms;

        type HostPatchOutcome = (String, Result<(usize, Vec<XcpNgMissingPatch>), Option<u16>>);
        let outcomes: Vec<HostPatchOutcome> = stream::iter(hosts)
            .map(|host| {
                let transport = Arc::clone(&transport);
                let token = token.clone();
                let user_agent = user_agent.clone();
                let now_fn = Arc::clone(&now_fn);
                async move {
                    if now_fn().timestamp_millis() - started_at_ms > budget_ms {
                        return (host.host_id, Err(None));
                    }
                    let encoded_id =
                        utf8_percent_encode(&host.host_id, NON_ALPHANUMERIC).to_string();
                    let mut headers = BTreeMap::new();
                    headers.insert("User-Agent".to_string(), user_agent);
                    headers.insert("Accept".to_string(), "application/json".to_string());
                    headers.insert("Cookie".to_string(), format!("authenticationToken={token}"));
                    match transport
                        .send(XcpNgHttpRequest {
                            method: "GET".to_string(),
                            path: format!("/rest/v0/hosts/{encoded_id}/missing_patches"),
                            headers,
                            body: None,
                        })
                        .await
                    {
                        Ok(resp) if resp.status == 200 => match read_json_body(&resp) {
                            Some(json) => (host.host_id, Ok(read_xo_missing_patches(&json))),
                            None => (host.host_id, Err(Some(200))),
                        },
                        Ok(resp) => (host.host_id, Err(Some(resp.status))),
                        Err(_) => (host.host_id, Err(None)),
                    }
                }
            })
            .buffer_unordered(PATCH_CHECK_CONCURRENCY)
            .collect()
            .await;

        let mut results = Vec::new();
        let mut refusal_status: Option<u16> = None;
        for (host_id, outcome) in outcomes {
            match outcome {
                Ok((patch_count, patches)) => {
                    results.push(XcpNgHostPatches {
                        host_id,
                        patch_count,
                        patches,
                    });
                }
                Err(Some(401)) => {
                    self.token_rejected = true;
                    refusal_status = Some(401);
                }
                Err(Some(403)) => {
                    if refusal_status.is_none() {
                        refusal_status = Some(403);
                    }
                }
                Err(_) => {}
            }
        }

        if results.is_empty() {
            if refusal_status == Some(403) {
                return Err(XoReadErr {
                    message: format!(
                        "Xen Orchestra at {where_str} does not list missing patches for the API token (HTTP 403): on the Xen Orchestra Appliance it needs a plan that includes them, and the token's user needs host read access."
                    ),
                    status: Some(403),
                    is_explained: true,
                });
            }
            if refusal_status == Some(401) {
                return Err(XoReadErr {
                    message: format!(
                        "Xen Orchestra at {where_str} refused the API token: it is wrong, or it expired. Create a new token for the read-only user and save it on the connection."
                    ),
                    status: Some(401),
                    is_explained: false,
                });
            }
        }

        results.sort_by(|a, b| a.host_id.cmp(&b.host_id));
        Ok(results)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::xcp_ng::http::{XcpNgHttpResponse, XcpNgTransportError};
    use async_trait::async_trait;
    use serde_json::json;
    use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};

    type XoHandlerFn = Arc<
        dyn Fn(&XcpNgHttpRequest) -> Result<XcpNgHttpResponse, XcpNgTransportError> + Send + Sync,
    >;

    struct ScriptedXoTransport {
        handler: XoHandlerFn,
    }

    impl std::fmt::Debug for ScriptedXoTransport {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.debug_struct("ScriptedXoTransport").finish()
        }
    }

    #[async_trait]
    impl XcpNgTransport for ScriptedXoTransport {
        async fn send(
            &self,
            req: XcpNgHttpRequest,
        ) -> Result<XcpNgHttpResponse, XcpNgTransportError> {
            (self.handler)(&req)
        }
    }

    fn resp(status: u16, body: String) -> Result<XcpNgHttpResponse, XcpNgTransportError> {
        Ok(XcpNgHttpResponse {
            status,
            headers: BTreeMap::new(),
            body,
        })
    }

    #[test]
    fn xo_events_planners_cover_messages_and_backup_watermarks() {
        // 1. select_new_messages: equal-ts dedup + append, newer-ts replace, empty fresh
        let wm = XcpNgMessageWatermark {
            read_until: "2026-01-01T00:00:10.000Z".into(),
            uuids_at_read_until: vec!["u1".into()],
        };
        let mk_msg = |uuid: &str, ts: &str| XcpNgPoolMessage {
            uuid: uuid.into(),
            name: "ALARM".into(),
            priority: 1,
            object_class: "Host".into(),
            object_uuid: "h1".into(),
            pool_id: "p1".into(),
            timestamp: ts.into(),
            body: String::new(),
        };
        let (empty, same_wm) =
            select_new_messages(&wm, vec![mk_msg("u1", "2026-01-01T00:00:10.000Z")], 10);
        assert!(empty.is_empty());
        assert_eq!(same_wm.uuids_at_read_until, vec!["u1"]);

        let (at_same, combined_wm) = select_new_messages(
            &wm,
            vec![
                mk_msg("u1", "2026-01-01T00:00:10.000Z"),
                mk_msg("u2", "2026-01-01T00:00:10.000Z"),
            ],
            10,
        );
        assert_eq!(at_same.len(), 1);
        assert_eq!(combined_wm.uuids_at_read_until, vec!["u1", "u2"]);

        let (newer, next_wm) = select_new_messages(
            &wm,
            vec![
                mk_msg("u3", "2026-01-01T00:00:20.000Z"),
                mk_msg("u4", "2026-01-01T00:00:20.000Z"),
            ],
            10,
        );
        assert_eq!(newer.len(), 2);
        assert_eq!(next_wm.uuids_at_read_until, vec!["u3", "u4"]);

        // 2. Backup planners: get_backup_read_since, merge_backup_summaries, plan_backup_read, advance_backup_watermark
        let now_ms = 1_700_000_000_000i64;
        assert_eq!(
            get_backup_read_since(None, now_ms),
            now_ms - XCP_NG_BACKUP_FIRST_READ_LOOKBACK_MS
        );
        let mk_sum = |id: &str, job_id: &str, start: i64, status: &str| XoBackupLogSummary {
            id: id.into(),
            job_id: job_id.into(),
            job_name: "Nightly".into(),
            start,
            status: status.into(),
        };
        let merged = merge_backup_summaries(
            vec![
                mk_sum("r1", "j1", 100, "pending"),
                mk_sum("r2", "j1", 200, "success"),
            ],
            vec![
                mk_sum("r1", "j1", 100, "success"), // replaces pending
                mk_sum("r2", "j1", 200, "pending"), // does not overwrite non-pending
            ],
        );
        assert_eq!(merged.len(), 2);
        assert_eq!(merged[0].status, "success");
        assert_eq!(merged[1].status, "success");

        // > XCP_NG_MAX_BACKUP_RUNS_PER_JOB_PER_READ triggers passed_over
        let many: Vec<XoBackupLogSummary> = (0..8)
            .map(|i| mk_sum(&format!("r{i}"), "j1", now_ms + i * 1000, "success"))
            .collect();
        let (kept, passed) = plan_backup_read(None, &many);
        assert_eq!(kept.len(), XCP_NG_MAX_BACKUP_RUNS_PER_JOB_PER_READ);
        assert_eq!(passed.len(), 3);

        // advance_backup_watermark: empty summaries + give_up_before + tracked_runs overflow (>200)
        let wm_empty = advance_backup_watermark(None, &[], &[], now_ms);
        assert_eq!(
            wm_empty.read_since,
            now_ms - XCP_NG_BACKUP_FIRST_READ_LOOKBACK_MS
        );

        let prev_tracked: Vec<XcpNgTrackedBackupRun> = (0..210)
            .map(|i| XcpNgTrackedBackupRun {
                run_id: format!("prev-{i}"),
                start: now_ms - 10_000 + i,
            })
            .collect();
        let prev_wm = XcpNgBackupWatermark {
            read_since: now_ms - 100_000,
            delivered_run_ids: vec!["prev-0".into()],
            tracked_runs: prev_tracked,
        };
        let sums = vec![
            mk_sum(
                "stale-pend",
                "j1",
                now_ms - XCP_NG_BACKUP_PENDING_GIVE_UP_MS - 10_000,
                "pending",
            ),
            mk_sum("fresh-pend", "j1", now_ms - 1_000, "pending"),
            mk_sum("deliv-1", "j1", now_ms, "success"),
        ];
        let next = advance_backup_watermark(Some(&prev_wm), &sums, &["deliv-1".into()], now_ms);
        assert_eq!(next.tracked_runs.len(), XCP_NG_MAX_TRACKED_BACKUP_RUNS);
        assert!(next.delivered_run_ids.contains(&"deliv-1".to_string()));
        assert!(!next.tracked_runs.iter().any(|t| t.run_id == "stale-pend"));
    }

    #[tokio::test]
    async fn xo_events_reader_covers_errors_budget_cleared_messages_backups_and_patches() {
        let pool_uuid = "11111111-2222-3333-4444-555555555555";
        let host_uuid = "22222222-3333-4444-5555-666666666666";
        let host2_uuid = "33333333-4444-5555-6666-777777777777";
        let now_fn: Arc<dyn Fn() -> DateTime<Utc> + Send + Sync> = Arc::new(|| {
            Utc.with_ymd_and_hms(2026, 6, 1, 12, 0, 0)
                .single()
                .unwrap_or_else(Utc::now)
        });

        // 1. Invalid cookie token rejected immediately + Debug impl
        let noop_tr: Arc<dyn XcpNgTransport> = Arc::new(ScriptedXoTransport {
            handler: Arc::new(|_| resp(200, "[]".into())),
        });
        let reader_dbg = XenOrchestraEventsReader {
            transport: Arc::clone(&noop_tr),
            where_str: "xo.local".into(),
            token: "ok".into(),
            user_agent: "ua".into(),
            started_at_ms: 0,
            budget_ms: 1000,
            now: Arc::clone(&now_fn),
            token_rejected: false,
        };
        assert!(format!("{reader_dbg:?}").contains("XenOrchestraEventsReader"));

        let bad_tok_rep = XenOrchestraEventsReader::read(XoEventsReadRequest {
            transport: Arc::clone(&noop_tr),
            where_str: "xo.local".into(),
            token: "bad\ntoken".into(),
            state: &XcpNgEventsJobState::default(),
            pool_ids: &[pool_uuid.into()],
            token_summary: None,
            now: Arc::clone(&now_fn),
            budget: Duration::from_secs(30),
            probe_version: "18.8.0",
        })
        .await;
        assert!(bad_tok_rep.problems.messages.is_some());
        assert!(bad_tok_rep.problems.backups.is_some());

        // 2. Pools 200 + messages 403 -> preserves pool HA/master state on known watermark + backups 404 + patches 403 explained!
        let err_tr = Arc::new(ScriptedXoTransport {
            handler: Arc::new(move |req| {
                if req.path.starts_with("/rest/v0/pools") {
                    resp(200, json!([{"id": pool_uuid, "name_label": "P1", "HA_enabled": true, "master": host_uuid}]).to_string())
                } else if req.path.starts_with("/rest/v0/messages") {
                    resp(403, "{}".into())
                } else if req.path.starts_with("/rest/v0/backup-logs") {
                    resp(404, "{}".into())
                } else if req.path.starts_with("/rest/v0/hosts?") {
                    resp(200, json!([{"id": host_uuid, "$pool": pool_uuid, "name_label": "h1", "power_state": "Running"}]).to_string())
                } else if req.path.contains("/missing_patches") {
                    resp(403, "{}".into())
                } else {
                    resp(200, "[]".into())
                }
            }),
        });
        let known_state = XcpNgEventsJobState {
            pools: vec![XcpNgPoolEventsJobState {
                pool_id: pool_uuid.into(),
                message_watermark: Some(XcpNgMessageWatermark {
                    read_until: "2026-06-01T11:00:00.000Z".into(),
                    uuids_at_read_until: Vec::new(),
                }),
                open_message_ids: Vec::new(),
            }],
            backup_watermark: None,
            check_patches: true,
        };
        let rep_err = XenOrchestraEventsReader::read(XoEventsReadRequest {
            transport: err_tr,
            where_str: "xo.local".into(),
            token: "valid-token".into(),
            state: &known_state,
            pool_ids: &[pool_uuid.into()],
            token_summary: None,
            now: Arc::clone(&now_fn),
            budget: Duration::from_secs(30),
            probe_version: "18.8.0",
        })
        .await;
        assert!(rep_err
            .problems
            .messages
            .as_deref()
            .is_some_and(|s| s.contains("403")));
        assert!(rep_err
            .problems
            .backups
            .as_deref()
            .is_some_and(|s| s.contains("404")));
        assert!(rep_err
            .problems
            .patches
            .as_deref()
            .is_some_and(|s| s.contains("HTTP 403")));
        assert_eq!(rep_err.pools.len(), 1); // pool HA state preserved!

        // 3. Full run: first watermark (non-UUID + UUID pool), cleared messages, tracked backup runs + summary job_name fill + unreadable jobs warning + mixed patch outcomes!
        let full_tr = Arc::new(ScriptedXoTransport {
            handler: Arc::new(move |req| {
                if req.path.starts_with("/rest/v0/pools") {
                    resp(200, "not-json".into()) // hits read_json_body None error!
                } else if req.path.starts_with("/rest/v0/messages")
                    && req.path.contains("fields=id&")
                {
                    resp(200, json!([{"id": "open-keep"}]).to_string())
                } else if req.path.starts_with("/rest/v0/alarms") && req.path.contains("fields=id&")
                {
                    resp(200, json!([]).to_string())
                } else if req.path.starts_with("/rest/v0/messages") {
                    resp(200, json!([{"id": "m-1", "name": "HOST_SYNC_DATA_FAILED", "time": 1_780_315_200, "$pool": pool_uuid, "$object": host_uuid, "body": "sync"}]).to_string())
                } else if req.path.starts_with("/rest/v0/alarms") {
                    resp(200, json!([]).to_string())
                } else if req.path.starts_with("/rest/v0/backup-logs/run-1") {
                    resp(200, json!({"id": "run-1", "jobId": "job-1", "jobName": "job-1", "start": 1_780_315_000_000i64, "end": 1_780_315_100_000i64, "status": "success"}).to_string())
                } else if req.path.starts_with("/rest/v0/backup-logs/run-err") {
                    resp(500, "{}".into()) // non-401 per-run error ignored
                } else if req.path.starts_with("/rest/v0/backup-logs") {
                    resp(200, json!([
                        {"id": "run-1", "jobId": "job-1", "jobName": "Daily Job", "start": 1_780_315_000_000i64, "status": "success"},
                        {"id": "run-err", "jobId": "job-1", "jobName": "Daily Job", "start": 1_780_315_050_000i64, "status": "failure"}
                    ]).to_string())
                } else if req.path.starts_with("/rest/v0/backup-jobs")
                    || req.path.starts_with("/rest/v0/schedules")
                {
                    resp(200, json!([]).to_string()) // job_count==0 && !summaries.is_empty() -> warning!
                } else if req.path.starts_with("/rest/v0/hosts?") {
                    resp(200, json!([
                        {"id": host_uuid, "$pool": pool_uuid, "name_label": "h1", "power_state": "Running"},
                        {"id": host2_uuid, "$pool": pool_uuid, "name_label": "h2", "power_state": "Running"}
                    ]).to_string())
                } else if req.path.contains("22222222") {
                    resp(200, json!([{"name": "xs-patch-1"}]).to_string())
                } else {
                    Err(XcpNgTransportError::ConnectionRefused("host2 down".into()))
                }
            }),
        });
        let full_state = XcpNgEventsJobState {
            pools: vec![XcpNgPoolEventsJobState {
                pool_id: pool_uuid.into(),
                message_watermark: Some(XcpNgMessageWatermark {
                    read_until: "2026-06-01T11:00:00.000Z".into(),
                    uuids_at_read_until: Vec::new(),
                }),
                open_message_ids: vec!["open-keep".into(), "open-keep".into(), "open-gone".into()],
            }],
            backup_watermark: Some(XcpNgBackupWatermark {
                read_since: 1_780_310_000_000,
                delivered_run_ids: Vec::new(),
                tracked_runs: vec![XcpNgTrackedBackupRun {
                    run_id: "run-1".into(),
                    start: 1_780_315_000_000,
                }],
            }),
            check_patches: true,
        };
        let tok_summary = XcpNgApiTokenSummary {
            expires_at: None,
            user_name: Some("readonly".into()),
            error_code: None,
            error_message: None,
            can_read_alarms: Some(true),
            can_read_messages: Some(true),
            can_read_backup_logs: Some(true),
            is_read_only: Some(true),
        };
        let rep_full = XenOrchestraEventsReader::read(XoEventsReadRequest {
            transport: full_tr,
            where_str: "xo.local".into(),
            token: "valid-token".into(),
            state: &full_state,
            pool_ids: &[pool_uuid.into(), "not-a-uuid-pool".into()],
            token_summary: Some(&tok_summary),
            now: Arc::clone(&now_fn),
            budget: Duration::from_secs(30),
            probe_version: "18.8.0",
        })
        .await;
        assert!(rep_full.warnings.iter().any(|w| w.contains("backup jobs")));
        assert_eq!(
            rep_full
                .pools
                .iter()
                .find(|p| p.pool_id == pool_uuid)
                .map(|p| p.cleared_message_ids.clone()),
            Some(vec!["open-gone".to_string()])
        );
        assert_eq!(rep_full.host_patches.as_ref().map(Vec::len), Some(1));

        // 4. 401 during patches sets token_rejected -> clears pools/backups/patches!
        let tok401_tr = Arc::new(ScriptedXoTransport {
            handler: Arc::new(move |req| {
                if req.path.starts_with("/rest/v0/hosts?") {
                    resp(200, json!([{"id": host_uuid, "$pool": pool_uuid, "name_label": "h1", "power_state": "Running"}]).to_string())
                } else if req.path.contains("/missing_patches") {
                    resp(401, "{}".into())
                } else {
                    resp(200, "[]".into())
                }
            }),
        });
        let rep_401 = XenOrchestraEventsReader::read(XoEventsReadRequest {
            transport: tok401_tr,
            where_str: "xo.local".into(),
            token: "expired-token".into(),
            state: &XcpNgEventsJobState {
                pools: Vec::new(),
                backup_watermark: None,
                check_patches: true,
            },
            pool_ids: &[pool_uuid.into()],
            token_summary: None,
            now: Arc::clone(&now_fn),
            budget: Duration::from_secs(30),
            probe_version: "18.8.0",
        })
        .await;
        assert!(rep_401.pools.is_empty());
        assert!(rep_401.backup_runs.is_none());
        assert!(rep_401.host_patches.is_none());
        assert!(rep_401
            .problems
            .messages
            .as_deref()
            .is_some_and(|s| s.contains("refused the API token")));

        // 5. Over-budget skips backups with warning
        let ticks = Arc::new(AtomicI64::new(1_780_315_200_000));
        let ticks_c = Arc::clone(&ticks);
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_c = Arc::clone(&calls);
        let advancing_now = Arc::new(move || {
            let n = calls_c.fetch_add(1, Ordering::SeqCst);
            let ms = ticks_c.load(Ordering::SeqCst) + (n as i64) * 5_000;
            Utc.timestamp_millis_opt(ms)
                .single()
                .unwrap_or_else(Utc::now)
        });
        let rep_budget = XenOrchestraEventsReader::read(XoEventsReadRequest {
            transport: noop_tr,
            where_str: "xo.local".into(),
            token: "valid-token".into(),
            state: &XcpNgEventsJobState::default(),
            pool_ids: &[pool_uuid.into()],
            token_summary: None,
            now: advancing_now,
            budget: Duration::from_millis(100),
            probe_version: "18.8.0",
        })
        .await;
        assert!(rep_budget
            .warnings
            .iter()
            .any(|w| w.contains("took too long")));
    }
}
