use super::series_pass::{after_recoveries, fingerprint_of_a_series, About, AfterRecoveries};
use super::series_rollup::{new_rollup_fingerprint, resolved_root_cause};
use super::*;
use crate::stored_check::CheckToKeep;

/// The monitor types whose records each describe the one check that opened them, even when the
/// criteria opens one for each value it groups by (`ONE_CHECK_PER_RECORD_MONITOR_TYPES`).
const ONE_CHECK_PER_RECORD: [&str; 2] = [INCOMING_REQUEST, monitor_type::INCOMING_EMAIL];

/// Parameters for appending an email reply internal note to an open incident or alert.
#[derive(Debug)]
pub struct EmailReplyNote<'a> {
    pub kind: RecordKind,
    pub project_id: Uuid,
    pub record_id: Uuid,
    pub email_from: Option<&'a str>,
    pub email_subject: Option<&'a str>,
    pub email_body: Option<&'a str>,
    pub now: DateTime<Utc>,
}

pub(super) struct OpenOneInput<'a> {
    pub(super) kind: RecordKind,
    pub(super) opening: &'a Opening<'a>,
    pub(super) template: &'a Map<String, Value>,
    pub(super) criteria_id: Option<&'a str>,
    pub(super) template_id: Option<&'a str>,
    pub(super) about: &'a About<'a>,
    pub(super) evidence: Option<&'a RecordEvidence<'a>>,
}

/// One pass over the open records of a kind: what it resolves them with, and what it has made of
/// them so far.
struct ResolvingPass<'a> {
    kind: RecordKind,
    resolving: Resolving<'a>,
    resolved_state: Option<String>,
    /// The check that resolves them, of which each keeps a copy.
    check: Option<CheckToKeep<'a>>,
    resolution: Resolution,
}

/// Whether every series a record speaks for has stopped meeting the criteria that opened it, as
/// the series that still do tell. One of a criteria that was not judged has not: that it is not
/// among them says nothing.
fn has_stopped_breaching(
    record: &OpenRecord,
    evaluated_criteria_ids: &HashSet<String>,
    breaching_by_criteria_id: &HashMap<String, HashSet<String>>,
) -> bool {
    let Some(criteria_id) = record.created_criteria_id.as_deref() else {
        return false;
    };
    let breaching = breaching_by_criteria_id.get(criteria_id);
    let is_breaching = |series: &str| breaching.is_some_and(|breaching| breaching.contains(series));
    let own = record.series_fingerprint.as_deref();
    let stands_for = &record.rolled_up_fingerprints;
    let is_still_breaching = if stands_for.is_empty() {
        is_breaching(own.unwrap_or(WHOLE_MONITOR_FINGERPRINT))
    } else {
        stands_for.iter().any(|series| is_breaching(series))
    };
    !is_still_breaching && evaluated_criteria_ids.contains(criteria_id)
}

/// Reads and writes a monitor's incidents and alerts.
#[derive(Clone)]
pub struct MonitorRecords {
    pub(super) pool: PgPool,
    service: Arc<PgService>,
    clickhouse: Option<ClickHouseClient>,
    incidents_disabled: bool,
    alerts_disabled: bool,
    run_feed: OnCallRunFeedRelay,
}

impl std::fmt::Debug for MonitorRecords {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MonitorRecords")
            .field("incidents_disabled", &self.incidents_disabled)
            .field("alerts_disabled", &self.alerts_disabled)
            .finish_non_exhaustive()
    }
}

/// [`MonitorRecords::project_states`] for a caller with a database only.
pub(crate) async fn read_project_states(
    pool: &PgPool,
    kind: RecordKind,
    project_id: Uuid,
) -> Result<ProjectStates, RecordsError> {
    let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"SELECT "_id", "order", "isCreatedState", "isAcknowledgedState", "isResolvedState"
           FROM "{}" WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
        kind.state_table()
    )))
    .bind(project_id)
    .fetch_all(pool)
    .await?;
    let rows: Result<Vec<StateRow>, sqlx::Error> = rows.iter().map(state_row).collect();
    Ok(ProjectStates::of(&rows?))
}

impl MonitorRecords {
    /// Whether billing plan enforcement is enabled on the underlying `PgService`.
    pub(crate) fn is_billing_enabled(&self) -> bool {
        self.service.rbac().is_billing_enabled
    }

    /// Records an activation milestone through the shared `PgService` (`#14805`).
    pub fn reach_milestone_in_background(
        &self,
        project_id: impl Into<String>,
        milestone: ActivationMilestone,
        reached_at: Option<DateTime<Utc>>,
    ) {
        self.service
            .reach_milestone_in_background(project_id, milestone, reached_at);
    }

    /// Reads from `pool`, writes through `service`, and opens none of a kind
    /// its `DISABLE_AUTOMATIC_*_CREATION` switch in `env` turns off.
    pub fn new(pool: PgPool, service: Arc<PgService>, env: &EnvSource) -> Self {
        let mut warnings: Vec<ConfigWarning> = Vec::new();
        let mut switch =
            |kind: RecordKind| env.parse_switch(kind.disabling_env(), false, false, &mut warnings);
        let incidents_disabled = switch(RecordKind::Incident);
        let alerts_disabled = switch(RecordKind::Alert);
        for warning in warnings {
            tracing::warn!("{}", warning.message);
        }
        Self {
            pool,
            service,
            clickhouse: None,
            incidents_disabled,
            alerts_disabled,
            run_feed: OnCallRunFeedRelay::default(),
        }
    }

    /// Reads ClickHouse metrics for OpenStack alert context (busiest instances on a hypervisor).
    #[must_use]
    pub fn with_clickhouse(mut self, clickhouse: ClickHouseClient) -> Self {
        self.clickhouse = Some(clickhouse);
        self
    }

    /// Relays on-call run starts written by the take-over path into `ou-domain-incidents`'
    /// record feed (`OnCallDutyPolicyExecutionLogService.onCreateSuccess` / `recoverWaitingFeedEntry`).
    #[must_use]
    pub fn with_run_feed(mut self, run_feed: OnCallRunFeedRelay) -> Self {
        self.run_feed = run_feed;
        self
    }

    /// `data` created in `table_name` through the shared service, as Node's
    /// services create it for OneUptime itself (`isRoot`).
    pub(super) async fn create(
        &self,
        table_name: &str,
        data: PgRow,
        misc: Map<String, Value>,
    ) -> Result<PgRow, DbError> {
        let table = find_table(table_name).ok_or(DbError::NotFound(table_name.to_string()))?;
        let mut create = CreateBy::new(data, InteractionProps::root());
        create.misc_data_props = misc;
        Ok(self.service.create_with(table, create).await?.record)
    }

    pub(super) fn is_disabled(&self, kind: RecordKind) -> bool {
        match kind {
            RecordKind::Incident => self.incidents_disabled,
            RecordKind::Alert => self.alerts_disabled,
        }
    }

    /// The project's states of `kind`, read as Node reads them (archived ones too).
    pub async fn project_states(
        &self,
        kind: RecordKind,
        project_id: Uuid,
    ) -> Result<ProjectStates, RecordsError> {
        read_project_states(&self.pool, kind, project_id).await
    }

    /// The monitor's records of `kind` in a state that is not resolved, the
    /// newest first.
    pub async fn open_records(
        &self,
        kind: RecordKind,
        monitor_id: Uuid,
        unresolved: &[String],
    ) -> Result<Vec<OpenRecord>, RecordsError> {
        let unresolved: Vec<Uuid> = unresolved
            .iter()
            .filter_map(|id| Uuid::parse_str(id).ok())
            .collect();
        let (template, of_monitor) = match kind {
            RecordKind::Incident => (
                r#"r."createdIncidentTemplateId""#,
                r#"EXISTS (SELECT 1 FROM "IncidentMonitor" m WHERE m."incidentId" = r."_id" AND m."monitorId" = $1)"#,
            ),
            RecordKind::Alert => (r#"NULL::varchar"#, r#"r."monitorId" = $1"#),
        };
        let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"SELECT r."_id", r."createdCriteriaId", {template} AS "createdTemplateId",
                      r."seriesFingerprint", r."rolledUpSeriesFingerprints"
               FROM "{table}" r
               WHERE {of_monitor} AND r."{state}" = ANY($2) AND r."deletedAt" IS NULL
               ORDER BY r."createdAt" DESC LIMIT $3"#,
            table = kind.table(),
            state = kind.current_state_column(),
        )))
        .bind(monitor_id)
        .bind(unresolved)
        .bind(OPEN_RECORDS_READ)
        .fetch_all(&self.pool)
        .await?;
        let records: Result<Vec<OpenRecord>, sqlx::Error> = rows.iter().map(open_record).collect();
        Ok(records?)
    }

    /// The series that the monitor's open incidents and alerts are about, by fingerprint
    /// (`readOpenSeriesFingerprints`).
    pub(crate) async fn series_with_open_records(
        &self,
        project_id: Uuid,
        monitor_id: Uuid,
    ) -> Result<HashSet<String>, RecordsError> {
        let mut series = HashSet::new();
        for kind in [RecordKind::Incident, RecordKind::Alert] {
            let states = self.project_states(kind, project_id).await?;
            let open = self.open_records(kind, monitor_id, &states.unresolved);
            for record in open.await? {
                series.extend(record.series_fingerprint);
                series.extend(record.rolled_up_fingerprints);
            }
        }
        Ok(series)
    }

    /// `checkOpen*AndCloseIfResolved`: resolves the monitor's open records of
    /// `kind` that the criteria met no longer holds open.
    pub async fn resolve_open(
        &self,
        kind: RecordKind,
        resolving: Resolving<'_>,
    ) -> Result<Resolution, RecordsError> {
        self.resolve_open_with_log(kind, resolving, None).await
    }

    /// Resolves open records of `kind`, and keeps a copy of the check on each
    /// created `IncidentStateTimeline` / `AlertStateTimeline` row when supplied.
    pub(crate) async fn resolve_open_with_log(
        &self,
        kind: RecordKind,
        resolving: Resolving<'_>,
        check: Option<CheckToKeep<'_>>,
    ) -> Result<Resolution, RecordsError> {
        let (mut pass, open) = self.start_resolving(kind, resolving, check).await?;
        for record in open {
            if should_close(
                kind,
                &record,
                resolving.templates,
                resolving.criteria_id,
                resolving.series_resolved_explicitly,
            ) {
                self.resolve_one(&mut pass, &record, resolving.root_cause)
                    .await?;
            } else {
                pass.resolution.open.push(record);
            }
        }
        Ok(pass.resolution)
    }

    /// Starts a pass that resolves open records of `kind`, with the records it goes over.
    async fn start_resolving<'a>(
        &self,
        kind: RecordKind,
        resolving: Resolving<'a>,
        check: Option<CheckToKeep<'a>>,
    ) -> Result<(ResolvingPass<'a>, Vec<OpenRecord>), RecordsError> {
        let states = self.project_states(kind, resolving.project_id).await?;
        let open = self
            .open_records(kind, resolving.monitor_id, &states.unresolved)
            .await?;
        let pass = ResolvingPass {
            kind,
            resolving,
            resolved_state: states.resolved,
            check,
            resolution: Resolution::default(),
        };
        Ok((pass, open))
    }

    /// Makes of an open record what the series reported recovered leave of it: one that stood for
    /// many stands for fewer, and resolves with the last of them. A record whose criteria does not
    /// resolve on its own stays as it is.
    async fn take_in_recoveries(
        &self,
        pass: &mut ResolvingPass<'_>,
        mut record: OpenRecord,
        recoveries: AfterRecoveries,
    ) -> Result<(), RecordsError> {
        let resolves = is_auto_resolve_enabled(pass.kind, &record, pass.resolving.templates);
        match recoveries {
            AfterRecoveries::Recovered if resolves => {
                let root_cause = pass.resolving.root_cause;
                return self.resolve_one(pass, &record, root_cause).await;
            }
            AfterRecoveries::StandsFor(left) if resolves => {
                // OneUptime's own note of what the record stands for: nobody is told of it.
                let name = pass.kind.table();
                let table = find_table(name).ok_or(DbError::NotFound(name.to_string()))?;
                let stands_for = ("rolledUpSeriesFingerprints".to_string(), json!(left));
                self.service
                    .update_columns_by_id_without_hooks(
                        table,
                        record.id,
                        Map::from_iter([stands_for]),
                    )
                    .await?;
                record.rolled_up_fingerprints = left;
            }
            _ => {}
        }
        pass.resolution.open.push(record);
        Ok(())
    }

    /// Resolves open records matching recovered grouping keys (`IncomingRequestRecoveries`)
    /// for a grouped Incoming Request monitor.
    pub async fn resolve_grouped_recoveries(
        &self,
        kind: RecordKind,
        resolving: Resolving<'_>,
        recoveries: &IncomingRequestRecoveries,
    ) -> Result<Resolution, RecordsError> {
        self.resolve_grouped_recoveries_with_log(kind, resolving, recoveries, None)
            .await
    }

    /// Resolves open records matching recovered grouping keys, each with a copy of the check.
    pub(crate) async fn resolve_grouped_recoveries_with_log(
        &self,
        kind: RecordKind,
        resolving: Resolving<'_>,
        recoveries: &IncomingRequestRecoveries,
        check: Option<CheckToKeep<'_>>,
    ) -> Result<Resolution, RecordsError> {
        let (mut pass, open) = self.start_resolving(kind, resolving, check).await?;
        for record in open {
            // Each criteria reads its own recoveries.
            let criteria_id = record.created_criteria_id.as_deref().unwrap_or_default();
            let whole_monitor = &recoveries.whole_monitor_criteria_ids;
            let left = if record.series_fingerprint.is_some() {
                let recovered = recoveries.fingerprints_by_criteria_id.get(criteria_id);
                after_recoveries(&record, |series| {
                    recovered.is_some_and(|recovered| recovered.iter().any(|one| one == series))
                })
            } else if whole_monitor.iter().any(|one| one == criteria_id) {
                AfterRecoveries::Recovered
            } else {
                AfterRecoveries::Unchanged
            };
            self.take_in_recoveries(&mut pass, record, left).await?;
        }
        Ok(pass.resolution)
    }

    /// Reads open records of `kind` without resolving anything (used for event-only checks
    /// such as SNMP traps where deduplication applies but non-matching traps must never resolve
    /// existing incidents or alerts).
    pub async fn load_open_without_resolving(
        &self,
        kind: RecordKind,
        project_id: Uuid,
        monitor_id: Uuid,
    ) -> Result<Resolution, RecordsError> {
        let states = self.project_states(kind, project_id).await?;
        let open = self
            .open_records(kind, monitor_id, &states.unresolved)
            .await?;
        Ok(Resolution {
            resolved: Vec::new(),
            open,
        })
    }

    /// Per-series auto-resolution (`#14430` Server `*` disks, `#14431` grouped Metrics/Infra/Logs/Traces):
    /// resolves open records whose `(createdCriteriaId, seriesFingerprint)` is no longer breaching
    /// (or, when `explicit_resolved_only` is `Some`, ONLY those explicitly listed as resolved),
    /// while leaving still-breaching peer series untouched.
    pub async fn resolve_open_per_series(
        &self,
        kind: RecordKind,
        resolving: Resolving<'_>,
        evaluated_criteria_ids: &HashSet<String>,
        breaching_by_criteria_id: &HashMap<String, HashSet<String>>,
        explicit_resolved_only: Option<&HashSet<String>>,
    ) -> Result<Resolution, RecordsError> {
        self.resolve_open_per_series_with_log(
            kind,
            resolving,
            evaluated_criteria_ids,
            breaching_by_criteria_id,
            explicit_resolved_only,
            None,
        )
        .await
    }

    /// Per-series auto-resolution that keeps a copy of the check on each timeline entry.
    pub(crate) async fn resolve_open_per_series_with_log(
        &self,
        kind: RecordKind,
        resolving: Resolving<'_>,
        evaluated_criteria_ids: &HashSet<String>,
        breaching_by_criteria_id: &HashMap<String, HashSet<String>>,
        explicit_resolved_only: Option<&HashSet<String>>,
        check: Option<CheckToKeep<'_>>,
    ) -> Result<Resolution, RecordsError> {
        let (mut pass, open) = self.start_resolving(kind, resolving, check).await?;
        for record in open {
            if let Some(resolved) = explicit_resolved_only {
                let left = after_recoveries(&record, |series| resolved.contains(series));
                self.take_in_recoveries(&mut pass, record, left).await?;
                continue;
            }
            let is_over =
                has_stopped_breaching(&record, evaluated_criteria_ids, breaching_by_criteria_id)
                    && is_auto_resolve_enabled(kind, &record, resolving.templates);
            if !is_over {
                pass.resolution.open.push(record);
                continue;
            }
            let of_many = (!record.rolled_up_fingerprints.is_empty()).then(|| {
                let criteria_id = record.created_criteria_id.as_deref().unwrap_or_default();
                let name = resolving.templates.criteria_names.get(criteria_id);
                resolved_root_cause(
                    record.rolled_up_fingerprints.len(),
                    name.map(String::as_str),
                )
            });
            let root_cause = of_many.as_deref().unwrap_or(resolving.root_cause);
            self.resolve_one(&mut pass, &record, root_cause).await?;
        }
        Ok(pass.resolution)
    }

    /// `resolveOpen*`: the record moves to the project's resolved state.
    async fn resolve_one(
        &self,
        pass: &mut ResolvingPass<'_>,
        record: &OpenRecord,
        root_cause: &str,
    ) -> Result<(), RecordsError> {
        let kind = pass.kind;
        let record_id = record.id;
        let resolving = pass.resolving;
        let resolved_state = pass
            .resolved_state
            .as_deref()
            .ok_or(RecordsError::NoResolvedState)?;
        let mut data = Map::new();
        data.insert(kind.timeline_record_column().to_string(), json!(record_id));
        data.insert(
            kind.timeline_state_column().to_string(),
            json!(resolved_state),
        );
        data.insert("projectId".to_string(), json!(resolving.project_id));
        if !root_cause.is_empty() {
            data.insert(
                "rootCause".to_string(),
                json!(format!("{}{root_cause}", kind.resolved_prefix())),
            );
        }
        if let Some(check) = pass.check.filter(|log| log.check.is_object()) {
            let of_many = &record.rolled_up_fingerprints;
            let series = fingerprint_of_a_series(record.series_fingerprint.as_deref())
                .filter(|_| of_many.is_empty());
            let first = of_many.iter().map(String::as_str).collect();
            let log = strip_screenshots_from_state_log(check.copy_for(series, &first));
            data.insert("stateChangeLog".to_string(), to_storable_json(&log));
        }
        match self.create(kind.timeline_table(), data, Map::new()).await {
            Ok(_) => {}
            Err(DbError::BadData(message)) if message == kind.same_state_message() => {
                let noun = kind.table();
                tracing::debug!(
                    "{record_id} - {noun} already in resolved state; skipping duplicate state timeline (concurrent race)."
                );
            }
            Err(error) => return Err(error.into()),
        }
        pass.resolution.resolved.push(record_id);
        Ok(())
    }

    /// `criteriaMetCreate*AndUpdateMonitorStatus`: opens a record of `kind`
    /// for each of the met criteria's templates that has none open (`open`:
    /// the records still open once resolved), unless the criteria opens
    /// none, the switch turns them off or a parent monitor suppresses them.
    /// A template that fails is skipped, as Node skips it.
    pub async fn open_for_criteria(
        &self,
        kind: RecordKind,
        opening: Opening<'_>,
        open: &[OpenRecord],
        suppression: &DependencySuppression,
    ) -> Vec<Uuid> {
        self.open_for_criteria_with_fingerprint(kind, opening, open, suppression, None, None)
            .await
    }

    /// Opens a record of `kind` for each template of `opening.criteria`, optionally
    /// scoped to a grouping `series_fingerprint` and template `series_labels`.
    pub async fn open_for_criteria_with_fingerprint(
        &self,
        kind: RecordKind,
        opening: Opening<'_>,
        open: &[OpenRecord],
        suppression: &DependencySuppression,
        series_fingerprint: Option<&str>,
        series_labels: Option<&Map<String, Value>>,
    ) -> Vec<Uuid> {
        self.open_for_criteria_with_series(
            kind,
            opening,
            open,
            suppression,
            series_fingerprint,
            series_labels,
            None,
        )
        .await
    }

    /// Opens a record of `kind` for each template of `opening.criteria`, scoped to a
    /// `series_fingerprint`, `series_labels`, and optional `series_context`.
    #[allow(clippy::too_many_arguments)]
    pub async fn open_for_criteria_with_series(
        &self,
        kind: RecordKind,
        opening: Opening<'_>,
        open: &[OpenRecord],
        suppression: &DependencySuppression,
        series_fingerprint: Option<&str>,
        series_labels: Option<&Map<String, Value>>,
        series_context: Option<&Map<String, Value>>,
    ) -> Vec<Uuid> {
        self.open_for_criteria_with_evidence(
            kind,
            opening,
            open,
            suppression,
            series_fingerprint,
            series_labels,
            series_context,
            None,
        )
        .await
    }

    /// Whether [`Self::open_for_criteria_with_evidence`] would attempt to create at least one
    /// new record of `kind` for `(criteria, series_fingerprint)` given `open` and `suppression`
    /// (Node's `getLabelsOfSeriesToOpen`, #10315, #15517). Used before a grouped create pass so
    /// batch series resource resolution reads only the series that will actually open a record.
    pub fn would_open_for_criteria(
        &self,
        kind: RecordKind,
        criteria: &Map<String, Value>,
        open: &[OpenRecord],
        suppression: &DependencySuppression,
        series_fingerprint: Option<&str>,
    ) -> bool {
        let series = SeriesToOpen::new(series_fingerprint, None, None, "");
        let own_records = OwnRecords::OfTheFirst;
        !self
            .records_to_open(kind, criteria, open, suppression, &[series], own_records)
            .is_empty()
    }

    /// Opens a record of `kind` for each template of `opening.criteria`, attaching
    /// full monitor evidence (`createdStateLog`, `monitorSummary`, `evaluationDetails`,
    /// `telemetryQuery`), affected resources, and network device owners (`#14433`).
    #[allow(clippy::too_many_arguments)]
    pub async fn open_for_criteria_with_evidence(
        &self,
        kind: RecordKind,
        opening: Opening<'_>,
        open: &[OpenRecord],
        suppression: &DependencySuppression,
        series_fingerprint: Option<&str>,
        series_labels: Option<&Map<String, Value>>,
        series_context: Option<&Map<String, Value>>,
        evidence: Option<&RecordEvidence<'_>>,
    ) -> Vec<Uuid> {
        let series = SeriesToOpen::new(series_fingerprint, series_labels, series_context, "");
        let mut opened = Vec::new();
        let (criteria, own_records) = (opening.criteria, OwnRecords::OfTheFirst);
        for record in
            self.records_to_open(kind, criteria, open, suppression, &[series], own_records)
        {
            let id = self
                .open_planned_record(kind, &opening, &record, evidence)
                .await;
            opened.extend(id);
        }
        opened
    }

    /// One template's record; `None` when Node skips it.
    pub(super) async fn open_one(
        &self,
        input: OpenOneInput<'_>,
    ) -> Result<Option<Uuid>, RecordsError> {
        let OpenOneInput {
            kind,
            opening,
            template,
            criteria_id,
            template_id,
            about,
            evidence,
        } = input;
        let monitor_id = opening.monitor_id;
        let project_id = opening.project_id;
        let noun = kind.noun();
        let Some(words) = words_of_record(kind, opening, template, about) else {
            return Ok(None);
        };
        let Some(severity) = self.severity(kind, opening, template).await? else {
            return Ok(None);
        };
        let (series_fingerprint, series_labels) = match about {
            About::One(series) => (series.fingerprint, series.labels),
            About::Rest(_) | About::AllSilent(_) => (None, None),
        };

        let mut data = Map::new();
        data.insert("title".to_string(), json!(words.title));
        data.insert("description".to_string(), json!(words.description));
        data.insert(kind.severity_column().to_string(), json!(severity));
        match kind {
            RecordKind::Incident => data.insert("monitors".to_string(), json!([monitor_id])),
            RecordKind::Alert => data.insert("monitorId".to_string(), json!(monitor_id)),
        };
        data.insert("projectId".to_string(), json!(project_id));
        data.insert("rootCause".to_string(), json!(words.root_cause));
        if let Some(criteria_id) = criteria_id {
            data.insert("createdCriteriaId".to_string(), json!(criteria_id));
        }
        if let (RecordKind::Incident, Some(template_id)) = (kind, template_id) {
            data.insert("createdIncidentTemplateId".to_string(), json!(template_id));
        }
        match about {
            About::One(_) => {
                if let Some(series) = series_fingerprint {
                    data.insert("seriesFingerprint".to_string(), json!(series));
                }
            }
            About::Rest(many) | About::AllSilent(many) => {
                let stands_for: Vec<&str> = many.iter().filter_map(|one| one.fingerprint).collect();
                data.insert(
                    "seriesFingerprint".to_string(),
                    json!(new_rollup_fingerprint()),
                );
                data.insert("rolledUpSeriesFingerprints".to_string(), json!(stands_for));
            }
        }
        if let Some(labels) = series_labels {
            data.insert("seriesLabels".to_string(), Value::Object(labels.clone()));
        }

        // Evidence columns (`#14433`): createdStateLog, monitorSummary, evaluationDetails,
        // telemetryQuery. Populated whenever evaluation evidence is attached
        // (`open_for_criteria_with_evidence`); left absent for legacy fixture calls to
        // `open_for_criteria(..., None)`.
        if let Some(ev) = evidence {
            let check = CheckToKeep {
                check: opening.check,
                monitor_type: &opening.monitor.monitor_type,
                configured_destination: ev.configured_destination,
                keeps_response_content: ev.keep_response_content,
            };
            let first = match about {
                About::One(_) => HashSet::new(),
                About::Rest(many) | About::AllSilent(many) => {
                    many.iter().filter_map(|one| one.fingerprint).collect()
                }
            };
            let stored_check =
                strip_screenshots_from_state_log(check.copy_for(series_fingerprint, &first));
            if stored_check.is_object() {
                data.insert(
                    "createdStateLog".to_string(),
                    to_storable_json(&stored_check),
                );
            }
            if let Some(summary) = &ev.monitor_summary {
                if summary.is_object() {
                    data.insert("monitorSummary".to_string(), to_storable_json(summary));
                }
            }
            // The filters' findings are of the check as a whole: the root cause of a series'
            // record says what was found of it.
            let is_described = series_fingerprint.is_none()
                || ONE_CHECK_PER_RECORD.contains(&opening.monitor.monitor_type.as_str());
            if let Some(details) = ev.evaluation_details.as_ref().filter(|_| is_described) {
                if details.is_object() {
                    data.insert("evaluationDetails".to_string(), to_storable_json(details));
                }
            }
            if let Some(tq) = &ev.telemetry_query {
                if tq.is_object() {
                    data.insert("telemetryQuery".to_string(), to_storable_json(tq));
                }
            }
        }

        // What the record is about (`SeriesResourceLinker`, `MonitorResourceContext`): what its
        // series' labels name, what the monitor's configuration names and what it was linked
        // to by hand, merged, each once; and the owners of the network device its step watches,
        // beside the template's own.
        let resources = self.resources_of(opening, series_labels).await;
        for (resource_kind, ids) in resources.non_empty() {
            data.insert(resource_kind.relation().to_string(), json!(ids));
        }
        let (extra_owner_users, extra_owner_teams) =
            opening.resources.device_owners(self, opening).await.clone();

        for (key, relation, table_name, model) in [
            (
                "onCallPolicyIds",
                "onCallDutyPolicies",
                "OnCallDutyPolicy",
                "on-call policy",
            ),
            ("labelIds", "labels", "Label", "label"),
        ] {
            let usable = self
                .usable_ids(kind, opening, template.get(key), table_name, model)
                .await?;
            data.insert(relation.to_string(), json!(usable));
        }
        // What a part of an OpenStack cloud takes with it, and whose that is
        // (`OpenStackAlertContext.describeSeries`), and what the rules on the projects and domains
        // it reaches add (`OpenStackScopedRules`): their labels beside the criteria's, now, so a
        // rule further along that matches on labels sees them; their owners once it exists.
        let open_stack_cloud = resources
            .ids(ResourceKind::OpenStackCloud)
            .first()
            .and_then(|id| Uuid::parse_str(id).ok());
        let open_stack_series = describe_series_with_clickhouse(
            &self.pool,
            self.clickhouse.as_ref(),
            project_id,
            open_stack_cloud,
            series_labels,
            opening.resources.monitor_steps(),
        )
        .await;
        if let Some(lines) = open_stack_series
            .as_ref()
            .map(AlertContext::to_markdown)
            .filter(|lines| !lines.is_empty())
        {
            let combined = if words.description.is_empty() {
                format!("{OPENSTACK_REACH_HEADING}\n\n{lines}")
            } else {
                format!(
                    "{}\n\n{OPENSTACK_REACH_HEADING}\n\n{lines}",
                    words.description
                )
            };
            data.insert("description".to_string(), json!(combined));
        }
        let reached = open_stack_series
            .as_ref()
            .map(AlertContext::projects_reached)
            .unwrap_or_default();
        let open_stack_rules = openstack_scoped_rules::read(
            &self.service,
            &self.pool,
            project_id,
            open_stack_cloud,
            &reached,
        )
        .await;
        openstack_scoped_rules::add_labels(&mut data, &open_stack_rules);
        data.insert("isCreatedAutomatically".to_string(), json!(true));
        if let (RecordKind::Incident, Some(shown)) =
            (kind, template.get("showIncidentOnStatusPage"))
        {
            data.insert("isVisibleOnStatusPage".to_string(), shown.clone());
        }
        if template.get("isPrivate") == Some(&Value::Bool(true)) {
            data.insert("isPrivate".to_string(), json!(true));
        }
        if let Some(probe_id) = stored_id(opening.check.get("probeId")) {
            data.insert("createdByProbeId".to_string(), json!(probe_id));
        }
        if let Some(notes) = words.notes {
            data.insert("remediationNotes".to_string(), json!(notes));
        }
        // Whoever asked to hear about a project this reaches, once they have seen who that tells
        // (`OpenStackProjectNotices.prepareForIncident`): decided now, written down by the
        // incident's first steps.
        let open_stack_notices = if kind == RecordKind::Incident {
            prepare_for_incident_in(
                &self.service,
                &self.pool,
                &IncidentOnAPart {
                    project_id,
                    cloud_id: open_stack_cloud,
                    is_private: template.get("isPrivate") == Some(&Value::Bool(true)),
                    series_labels,
                    monitor_steps: opening.resources.monitor_steps(),
                    now: Utc::now(),
                },
                open_stack_series.as_ref(),
            )
            .await
        } else {
            None
        };
        let misc = misc_data_props(
            kind,
            opening,
            template,
            &extra_owner_users,
            &extra_owner_teams,
            (&open_stack_rules, open_stack_notices),
        );
        let is_absence_check = opening.check.get("onlyCheckForIncomingRequestReceivedAt")
            == Some(&Value::Bool(true))
            || opening.check.get("onlyCheckRequestReceivedAt") == Some(&Value::Bool(true))
            || opening.check.get("onlyCheckForIncomingEmailReceivedAt") == Some(&Value::Bool(true));
        let received_at = if is_absence_check {
            None
        } else {
            OnCallPageTiming::monitor_data_received_at(opening.check)
                .or_else(ou_delivery_ledger::timing::current_monitor_data_received_at)
        };
        let created = ou_delivery_ledger::timing::run_as_monitor_triggered(
            received_at,
            self.create(kind.table(), data, misc),
        )
        .await?;
        let id = created
            .get("_id")
            .and_then(Value::as_str)
            .and_then(|id| Uuid::parse_str(id).ok());
        if let Some(record_id) = id {
            if let Err(err) = self
                .schedule_on_call_policies_if_unstarted(kind, project_id, record_id)
                .await
            {
                tracing::error!(
                    monitor_id = %monitor_id,
                    project_id = %project_id,
                    record_id = %record_id,
                    error = %err,
                    "Failed scheduling on-call policies for monitor-created {noun}"
                );
            }
        }
        Ok(id)
    }

    /// Checks whether ANY record of `kind` (open or resolved) already exists for
    /// `monitor_id` with the given `series_fingerprint` (used by Incoming Email
    /// `openForEveryEmail` to deduplicate retried deliveries).
    pub async fn has_any_record_for_fingerprint(
        &self,
        kind: RecordKind,
        monitor_id: Uuid,
        series_fingerprint: &str,
    ) -> Result<bool, RecordsError> {
        let of_monitor = match kind {
            RecordKind::Incident => {
                r#"EXISTS (SELECT 1 FROM "IncidentMonitor" m WHERE m."incidentId" = r."_id" AND m."monitorId" = $1)"#
            }
            RecordKind::Alert => r#"r."monitorId" = $1"#,
        };
        let found: Option<i32> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT 1 FROM "{table}" r
               WHERE {of_monitor} AND r."seriesFingerprint" = $2 AND r."deletedAt" IS NULL
               LIMIT 1"#,
            table = kind.table(),
        )))
        .bind(monitor_id)
        .bind(series_fingerprint)
        .fetch_optional(&self.pool)
        .await?;
        Ok(found.is_some())
    }

    /// Finds currently open records of `kind` matching any fingerprint in `fingerprints`
    /// (used by Incoming Email `openForEveryEmail` reply threading).
    pub async fn find_open_records_by_fingerprints(
        &self,
        kind: RecordKind,
        monitor_id: Uuid,
        unresolved: &[String],
        fingerprints: &[String],
    ) -> Result<Vec<OpenRecord>, RecordsError> {
        if fingerprints.is_empty() || unresolved.is_empty() {
            return Ok(Vec::new());
        }
        let unresolved_uuids: Vec<Uuid> = unresolved
            .iter()
            .filter_map(|id| Uuid::parse_str(id).ok())
            .collect();
        if unresolved_uuids.is_empty() {
            return Ok(Vec::new());
        }
        let (template, of_monitor) = match kind {
            RecordKind::Incident => (
                r#"r."createdIncidentTemplateId""#,
                r#"EXISTS (SELECT 1 FROM "IncidentMonitor" m WHERE m."incidentId" = r."_id" AND m."monitorId" = $1)"#,
            ),
            RecordKind::Alert => (r#"NULL::varchar"#, r#"r."monitorId" = $1"#),
        };
        let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"SELECT r."_id", r."createdCriteriaId", {template} AS "createdTemplateId",
                      r."seriesFingerprint", r."rolledUpSeriesFingerprints"
               FROM "{table}" r
               WHERE {of_monitor}
                 AND r."{state}" = ANY($2)
                 AND r."seriesFingerprint" = ANY($3)
                 AND r."deletedAt" IS NULL
               ORDER BY r."createdAt" DESC LIMIT $4"#,
            table = kind.table(),
            state = kind.current_state_column(),
        )))
        .bind(monitor_id)
        .bind(unresolved_uuids)
        .bind(fingerprints)
        .bind(OPEN_RECORDS_READ)
        .fetch_all(&self.pool)
        .await?;
        let records: Result<Vec<OpenRecord>, sqlx::Error> = rows.iter().map(open_record).collect();
        Ok(records?)
    }

    /// Counts records of `kind` opened from emails (`seriesFingerprint LIKE 'email:%'`)
    /// for `monitor_id` in the past hour (`MAX_OPENED_FROM_EMAILS_PER_HOUR`).
    pub async fn count_email_opened_in_last_hour(
        &self,
        kind: RecordKind,
        monitor_id: Uuid,
        now: DateTime<Utc>,
    ) -> Result<i64, RecordsError> {
        let cutoff = now - ChronoDuration::hours(1);
        let of_monitor = match kind {
            RecordKind::Incident => {
                r#"EXISTS (SELECT 1 FROM "IncidentMonitor" m WHERE m."incidentId" = r."_id" AND m."monitorId" = $1)"#
            }
            RecordKind::Alert => r#"r."monitorId" = $1"#,
        };
        let count: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT COUNT(*)::bigint FROM "{table}" r
               WHERE {of_monitor}
                 AND r."seriesFingerprint" LIKE 'email:%'
                 AND r."createdAt" >= $2
                 AND r."deletedAt" IS NULL"#,
            table = kind.table(),
        )))
        .bind(monitor_id)
        .bind(cutoff)
        .fetch_one(&self.pool)
        .await?;
        Ok(count)
    }

    /// Appends an email reply as an internal note on an open incident or alert.
    pub async fn add_email_reply_internal_note(
        &self,
        note: &EmailReplyNote<'_>,
    ) -> Result<(), RecordsError> {
        let EmailReplyNote {
            kind,
            project_id,
            record_id,
            email_from,
            email_subject,
            email_body,
            now,
        } = *note;
        let table = match kind {
            RecordKind::Incident => "IncidentInternalNote",
            RecordKind::Alert => "AlertInternalNote",
        };
        let mut lines = Vec::new();
        let from = email_from.map(str::trim).filter(|s| !s.is_empty());
        let subject = email_subject.map(str::trim).filter(|s| !s.is_empty());
        match (from, subject) {
            (Some(f), Some(s)) => lines.push(format!("**Email reply from `{f}` — {s}**")),
            (Some(f), None) => lines.push(format!("**Email reply from `{f}`**")),
            (None, Some(s)) => lines.push(format!("**Email reply — {s}**")),
            (None, None) => lines.push("**Email reply received**".to_string()),
        }
        if let Some(body) = email_body.map(str::trim).filter(|s| !s.is_empty()) {
            let truncated: String = body.chars().take(4000).collect();
            lines.push(String::new());
            lines.push(truncated);
        }
        let mut data = Map::new();
        data.insert("projectId".to_string(), json!(project_id));
        data.insert(kind.timeline_record_column().to_string(), json!(record_id));
        data.insert("note".to_string(), json!(lines.join("\n")));
        data.insert("postedAt".to_string(), json!(now.to_rfc3339()));
        self.create(table, data, Map::new()).await?;
        Ok(())
    }

    /// What a record is about besides its monitor: what its series' labels name
    /// (`linkSeriesResourcesToModel`, a name byte for byte), then what the monitor's
    /// configuration names and what it was linked to by hand (`attachResolvedResources`, read
    /// once for the evaluation), each merged, never overwritten. Best effort: a read that fails
    /// links nothing from it and never fails the record's create.
    pub(super) async fn resources_of(
        &self,
        opening: &Opening<'_>,
        series_labels: Option<&Map<String, Value>>,
    ) -> ResolvedResources {
        let mut about = ResolvedResources::default();
        if let Some(labels) = series_labels.filter(|labels| !labels.is_empty()) {
            if let Some(cached) = opening.resources.series_of(labels) {
                about.merge_all(&cached);
            } else {
                match series_resources(
                    &self.pool,
                    opening.project_id,
                    labels,
                    &opening.monitor.monitor_type,
                )
                .await
                {
                    Ok(of_series) => {
                        about.merge_all(&of_series);
                        opening.resources.cache_series(labels, of_series);
                    }
                    Err(error) => tracing::warn!(
                        monitor_id = %opening.monitor_id,
                        error = %error,
                        "could not read the resources a series' labels name; its record is linked to the monitor's"
                    ),
                }
            }
        }
        about.merge_all(opening.resources.configured(&self.pool, opening).await);
        about.merge_all(opening.resources.linked(&self.pool, opening).await);
        about
    }

    /// The users and teams who own these network devices in the project
    /// (`getOwnerUserIdsForDevice`, `getOwnerTeamIdsForDevice`), so the incidents and alerts
    /// of the monitor watching one are owned by them too (`#14433`).
    pub(super) async fn resolve_network_device_owners(
        &self,
        project_id: Uuid,
        device_ids: &[Uuid],
    ) -> (Vec<Uuid>, Vec<Uuid>) {
        let users = sqlx::query_scalar::<_, Uuid>(
            r#"SELECT DISTINCT "userId"
               FROM "NetworkDeviceOwnerUser"
               WHERE "projectId" = $1
                 AND "networkDeviceId" = ANY($2)
                 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(device_ids)
        .fetch_all(&self.pool)
        .await
        .unwrap_or_else(|err| {
            tracing::debug!(error = %err, "could not read NetworkDeviceOwnerUser rows");
            Vec::new()
        });

        let teams = sqlx::query_scalar::<_, Uuid>(
            r#"SELECT DISTINCT "teamId"
               FROM "NetworkDeviceOwnerTeam"
               WHERE "projectId" = $1
                 AND "networkDeviceId" = ANY($2)
                 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(device_ids)
        .fetch_all(&self.pool)
        .await
        .unwrap_or_else(|err| {
            tracing::debug!(error = %err, "could not read NetworkDeviceOwnerTeam rows");
            Vec::new()
        });

        (users, teams)
    }

    /// Fallback real on-call policy scheduling for monitor-opened incidents and alerts (`#14413`).
    ///
    /// When `PgService` has `ou-domain-incidents` hooks registered (the production server),
    /// `RecordHooks::on_create_success` already evaluates on-call rules, stamps
    /// `onCallPoliciesStartedAt`, and schedules real `OnCallDutyPolicyExecutionLog` rows, so this
    /// check exits immediately with zero duplicate work. When `MonitorRecords` runs against a
    /// `PgService` without those hooks, this claims `onCallPoliciesStartedAt` and schedules real
    /// (`is_test_page = false`) `OnCallDutyPolicyExecutionLog` rows for every attached policy so
    /// `OnCallDutyPolicyExecutionLog:ExecutePendingExecutions` immediately pages responders.
    pub(super) async fn schedule_on_call_policies_if_unstarted(
        &self,
        kind: RecordKind,
        project_id: Uuid,
        record_id: Uuid,
    ) -> Result<(), sqlx::Error> {
        let already_started: Option<bool> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT "onCallPoliciesStartedAt" IS NOT NULL
               FROM "{table}"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            table = kind.table(),
        )))
        .bind(record_id)
        .fetch_optional(&self.pool)
        .await?;
        if already_started != Some(false) {
            return Ok(());
        }

        let policy_ids: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT "onCallDutyPolicyId"
               FROM "{join}"
               WHERE "{rec_col}" = $1
               ORDER BY "onCallDutyPolicyId" ASC"#,
            join = kind.on_call_policy_join_table(),
            rec_col = kind.timeline_record_column(),
        )))
        .bind(record_id)
        .fetch_all(&self.pool)
        .await?;
        if policy_ids.is_empty() {
            return Ok(());
        }

        let policies: Vec<(Uuid, bool)> = sqlx::query_as(
            r#"SELECT "_id", COALESCE("isArchived", FALSE)
               FROM "OnCallDutyPolicy"
               WHERE "projectId" = $1
                 AND "_id" = ANY($2)
                 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(&policy_ids)
        .fetch_all(&self.pool)
        .await?;
        if policies.is_empty() {
            return Ok(());
        }

        let claimed: Option<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"UPDATE "{table}"
               SET "onCallPoliciesStartedAt" = now(),
                   "updatedAt" = now()
               WHERE "_id" = $1
                 AND "onCallPoliciesStartedAt" IS NULL
                 AND "deletedAt" IS NULL
               RETURNING "_id""#,
            table = kind.table(),
        )))
        .bind(record_id)
        .fetch_optional(&self.pool)
        .await?;
        if claimed.is_none() {
            return Ok(());
        }

        let existing_runs_rows: Vec<(Uuid, Uuid, Option<String>)> =
            sqlx::query_as(sqlx::AssertSqlSafe(format!(
                r#"SELECT "_id", "onCallDutyPolicyId", "status"
                   FROM "OnCallDutyPolicyExecutionLog"
                   WHERE "{triggered_col}" = $1
                     AND "onCallDutyPolicyId" IS NOT NULL
                     AND "deletedAt" IS NULL"#,
                triggered_col = kind.triggered_by_column(),
            )))
            .bind(record_id)
            .fetch_all(&self.pool)
            .await?;
        let mut existing_runs: HashSet<Uuid> = HashSet::with_capacity(existing_runs_rows.len());
        for (existing_run_id, existing_policy_id, existing_status) in existing_runs_rows {
            existing_runs.insert(existing_policy_id);
            if existing_status.as_deref() == Some("Waiting") {
                self.run_feed.recover_waiting_run(existing_run_id).await;
            }
        }

        let insert_sql = format!(
            r#"INSERT INTO "OnCallDutyPolicyExecutionLog" (
                   "_id", "projectId", "onCallDutyPolicyId", "{triggered_col}",
                   "status", "statusMessage", "userNotificationEventType",
                   "lastExecutedEscalationRuleOrder", "executeNextEscalationRuleInMinutes",
                   "onCallPolicyExecutionRepeatCount", "pagingStartsAt",
                   "isObserverPage", "testPageWalksEscalation",
                   "version", "createdByActorType", "createdAt", "updatedAt"
               )
               VALUES (
                   $1, $2, $3, $4,
                   $5, $6, $7,
                   0, 0,
                   1, CASE WHEN $8 THEN now() ELSE NULL END,
                   FALSE, FALSE,
                   1, 'System', now(), now()
               )"#,
            triggered_col = kind.triggered_by_column(),
        );

        let archived_by_id: HashMap<Uuid, bool> = policies.into_iter().collect();
        for policy_id in policy_ids {
            if existing_runs.contains(&policy_id) {
                continue;
            }
            let Some(&is_archived) = archived_by_id.get(&policy_id) else {
                continue;
            };
            let (status, status_message, schedule_now) = if is_archived {
                (
                    "Error",
                    "Not executed: this on-call policy is archived, so it paged no one. Unarchive it to use it again.",
                    false,
                )
            } else {
                ("Scheduled", "Scheduled for execution.", true)
            };
            let run_id = Uuid::new_v4();
            let scheduled = sqlx::query(sqlx::AssertSqlSafe(insert_sql.as_str()))
                .bind(run_id)
                .bind(project_id)
                .bind(policy_id)
                .bind(record_id)
                .bind(status)
                .bind(status_message)
                .bind(kind.notification_event_type())
                .bind(schedule_now)
                .execute(&self.pool)
                .await;
            if scheduled.is_ok() {
                if !is_archived {
                    self.service.reach_milestone_in_background(
                        project_id.to_string(),
                        ActivationMilestone::FirstOnCallPolicyExecuted,
                        None,
                    );
                }
                self.run_feed
                    .tell_run(run_id, OnCallRunFeedNews::Created)
                    .await;
            } else {
                // A run that never started pages nobody: counted for OneUptime Health >
                // Delivery and Admin Health, and for whoever runs OneUptime
                // (`OnCallPolicyStartFailures.report`): a policy a record holds pages as
                // responders.
                ou_delivery_ledger::count_policy_run_not_started(Some(project_id.to_string()));
                ou_runtime::app_metrics::notification::count_policy_start_failure(
                    false,
                    Some(match kind {
                        RecordKind::Incident => {
                            ou_runtime::app_metrics::notification::TriggerType::Incident
                        }
                        RecordKind::Alert => {
                            ou_runtime::app_metrics::notification::TriggerType::Alert
                        }
                    }),
                );
            }
            scheduled?;
        }

        Ok(())
    }

    /// The template's severity when the project has it, else the project's
    /// first (`ProjectScopedReferenceValidator.isUsableInProject`, then the
    /// default Node falls back to); `None`, logged, when it has none.
    pub(super) async fn severity(
        &self,
        kind: RecordKind,
        opening: &Opening<'_>,
        template: &Map<String, Value>,
    ) -> Result<Option<Uuid>, RecordsError> {
        let (monitor_id, project_id, noun) = (opening.monitor_id, opening.project_id, kind.noun());
        let wanted = template
            .get(kind.severity_column())
            .and_then(id_text)
            .filter(|id| !id.is_empty());
        if let Some(wanted) = wanted {
            if let Some(id) = self
                .usable(kind.severity_table(), &wanted, project_id)
                .await?
            {
                return Ok(Some(id));
            }
            let criteria_name = opening.criteria_name();
            tracing::error!(
                "{monitor_id} - Criteria \"{criteria_name}\" references {noun} severity {wanted}, which does not belong to project {project_id}. Falling back to this project's default severity."
            );
        }
        let first: Option<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT "_id" FROM "{}" WHERE "projectId" = $1 AND "isArchived" = false AND "deletedAt" IS NULL
               ORDER BY "order" ASC, "createdAt" ASC, "_id" ASC LIMIT 1"#,
            kind.severity_table()
        )))
        .bind(project_id)
        .fetch_optional(&self.pool)
        .await?;
        if first.is_none() {
            let criteria_name = opening.criteria_name();
            tracing::error!(
                "{monitor_id} - Cannot create {noun}: project {project_id} has no {noun} severity configured. Skipping {noun} creation for criteria \"{criteria_name}\"."
            );
        }
        Ok(first)
    }

    /// The row of `table_name` with id `id` in the project, as Node asks for
    /// it (an id PostgreSQL does not read as one fails the read).
    pub(super) async fn usable(
        &self,
        table_name: &str,
        id: &str,
        project_id: Uuid,
    ) -> Result<Option<Uuid>, RecordsError> {
        let found = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT "_id" FROM "{table_name}" WHERE "_id" = $1::uuid AND "projectId" = $2 AND "deletedAt" IS NULL"#
        )))
        .bind(id)
        .bind(project_id)
        .fetch_optional(&self.pool)
        .await?;
        Ok(found)
    }

    /// `getCriteriaIdsUsableInProject`: each id once, and only those the
    /// project has; the rest are named in an error and left out.
    pub(super) async fn usable_ids(
        &self,
        kind: RecordKind,
        opening: &Opening<'_>,
        ids: Option<&Value>,
        table_name: &str,
        model: &str,
    ) -> Result<Vec<Uuid>, RecordsError> {
        let mut seen = HashSet::new();
        let mut usable = Vec::new();
        let mut dropped = Vec::new();
        for id in items(ids).iter().filter_map(id_text) {
            let key = js_trim(&id).to_lowercase();
            if key.is_empty() || !seen.insert(key.clone()) {
                continue;
            }
            let found = if is_uuid(&key) {
                self.usable(table_name, &key, opening.project_id).await?
            } else {
                None
            };
            match found {
                Some(found) => usable.push(found),
                None => dropped.push(id),
            }
        }
        if !dropped.is_empty() {
            let (monitor_id, project_id, noun) =
                (opening.monitor_id, opening.project_id, kind.noun());
            let criteria_name = opening.criteria_name();
            let dropped = dropped.join(", ");
            tracing::error!(
                "{monitor_id} - Criteria \"{criteria_name}\" references {model} {dropped}, which does not exist in project {project_id}. Creating the {noun} without it."
            );
        }
        Ok(usable)
    }

    /// The parents whose status keeps the monitor from opening records.
    pub async fn dependency_suppression(
        &self,
        monitor_id: Uuid,
    ) -> Result<DependencySuppression, RecordsError> {
        let parents = sqlx::query(
            r#"SELECT m."_id", m."name", s."_id" AS "statusId", s."name" AS "statusName",
                      COALESCE(s."isOfflineState", false) AS "isOfflineState",
                      EXISTS (SELECT 1 FROM "MonitorDependency" back
                              WHERE back."monitorId" = m."_id" AND back."dependsOnMonitorId" = $1) AS "isMutualCycle"
               FROM "Monitor" m
               LEFT JOIN "MonitorStatus" s ON s."_id" = m."currentMonitorStatusId" AND s."deletedAt" IS NULL
               WHERE m."deletedAt" IS NULL AND m."_id" <> $1
                 AND m."_id" IN (SELECT "dependsOnMonitorId" FROM "MonitorDependency" WHERE "monitorId" = $1)
               ORDER BY m."createdAt" DESC LIMIT $2"#,
        )
        .bind(monitor_id)
        .bind(OPEN_RECORDS_READ)
        .fetch_all(&self.pool)
        .await?;
        let configured: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT d."monitorStatusId" FROM "MonitorDependencySuppressionStatus" d
               JOIN "MonitorStatus" s ON s."_id" = d."monitorStatusId" AND s."deletedAt" IS NULL
               WHERE d."monitorId" = $1"#,
        )
        .bind(monitor_id)
        .fetch_all(&self.pool)
        .await?;
        let mut suppression = DependencySuppression::default();
        for parent in parents {
            let parent_id: Uuid = parent.try_get("_id")?;
            let name: Option<String> = parent.try_get("name")?;
            if parent.try_get::<bool, _>("isMutualCycle")? {
                let name = name.as_deref().unwrap_or("undefined");
                tracing::warn!(
                    "{monitor_id} - Monitor dependency cycle detected at evaluation time with parent {parent_id} (\"{name}\"). The parent is ignored for suppression so alerts still fire. Remove one side of the cycle."
                );
                continue;
            }
            let status: Option<Uuid> = parent.try_get("statusId")?;
            let suppresses = if configured.is_empty() {
                parent.try_get::<bool, _>("isOfflineState")?
            } else {
                status.is_some_and(|status| configured.contains(&status))
            };
            if suppresses {
                let status_name: Option<String> = parent.try_get("statusName")?;
                suppression.suppressing_parents.push(SuppressingParent {
                    monitor_id: parent_id,
                    monitor_name: name
                        .filter(|name| !name.is_empty())
                        .unwrap_or_else(|| "Unnamed monitor".to_string()),
                    status_name: status_name
                        .filter(|name| !name.is_empty())
                        .unwrap_or_else(|| "Offline".to_string()),
                });
            }
        }
        Ok(suppression)
    }
}
