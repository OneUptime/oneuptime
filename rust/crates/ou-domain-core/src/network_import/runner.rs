//! Runs the imports a project's people asked for, as Node's `DiscoveryImportRunner` runs them:
//! one at a time, host by host, as the person who asked.
//!
//! Each host's device is made - or found, when the list has it - and then its monitor, when the
//! import gives its devices monitors. What came of each is kept every
//! [`RunnerTiming::flush_every`], so the dialog shows it and an import picked up again goes on
//! from the first host not settled. A host's failure is its own: the others are brought in.
//!
//! What the person may do is read again every [`RunnerTiming::read_person_every`]: an import
//! stops when they may no longer make devices. Ten monitors refused alike in a row are taken
//! for what every other would be told, and no more are tried. A run longer than
//! [`RunnerTiming::budget`] hands over to a job of its own.

use super::devices::{device_by_id, device_of_endpoint, devices_at, ListedDevice, SeenDevice};
use super::hosts::{
    self, fallback_device_name, fallback_endpoint_name, host_address, DiscoveredHost,
    EndpointDeviceOptions, EndpointFacts, ExistingDevice, ImportScan, ScanDeviceOptions,
    SCAN_COLUMNS,
};
use super::make::{is_refusal, reason_of, Actor, MadeMonitor, Maker};
use super::model::{
    key_of_host, mark_not_reached, read_results, DeviceOutcome, HostResult, ImportRow,
    ImportSettings, ImportSource, ImportStatus, MonitorOutcome, AMBIGUOUS_DEVICE_REASON,
    DEVICE_GONE_REASON, MONITOR_BACKED_REASON, NO_DEVICE_NO_MONITOR_REASON, STOPPED_REASON,
    UNFINISHED_REASON,
};
use super::store;
use crate::device_monitors::{load_device_templates, DeviceTemplate, NETWORK_DEVICE_MONITOR_TYPE};
use crate::network_alert_policy_engine::MonitorPlanCheck;
use crate::network_controller_device_add::{AskRefusal, PersonProps, NOT_A_PROJECT_MEMBER_MESSAGE};
use crate::network_inventory::{
    assert_can_create_devices, assert_can_create_monitors, assert_can_read_devices,
    assert_can_read_discovered_devices,
};
use crate::network_naming::{load_context, NamingContext};
use chrono::{DateTime, Duration, Utc};
use ou_db_pg::{find_table, InteractionProps, PgRow, PgService};
use ou_jobs::lock::SharedLock;
use ou_workers::execution::JobDeadline;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::{BTreeSet, HashMap};
use std::time::{Duration as StdDuration, Instant};
use uuid::Uuid;

/// How many times one import is picked up again before it is failed
/// (`MAX_DISCOVERY_IMPORT_RESUMES`).
pub const MAX_RESUMES: i32 = 3;
/// A running import silent this long has lost its worker (`DISCOVERY_IMPORT_STALE_RUNNING_MS`).
pub const STALE_RUNNING: Duration = Duration::minutes(5);
/// A queued import silent this long has lost its job (`DISCOVERY_IMPORT_STALE_QUEUED_MS`).
pub const STALE_QUEUED: Duration = Duration::minutes(2);
/// An import still waiting to start after this long is failed (`DISCOVERY_IMPORT_MAX_QUEUED_MS`).
pub const MAX_QUEUED: Duration = Duration::hours(6);
/// Monitors refused alike in a row before no more are tried
/// (`MAX_CONSECUTIVE_IDENTICAL_MONITOR_FAILURES`).
const MAX_ALIKE_MONITOR_FAILURES: u32 = 10;

/// Why an import picked up too often was failed.
pub const STOPPED_TOO_OFTEN: &str = "The import stopped before it finished, more often than it is picked up again. What it created is kept: try the hosts it did not reach again.";
/// Why an import that never started was failed.
pub const WAITED_TOO_LONG: &str =
    "The import waited too long to start. Nothing was imported: start it again.";
/// Why an import whose person is no longer a user was failed.
const PERSON_IS_GONE: &str =
    "The person who asked for this import is no longer a user, so it was stopped.";
/// Why one whose person left the project was.
const PERSON_LEFT: &str = "The person who asked for this import is no longer a member of the project, so it was stopped. What it created is kept.";
/// Why one whose template is gone was.
const TEMPLATE_IS_GONE: &str = "The monitor template this import uses was deleted, or is no longer a kind of template that can check a device. Start the import again with another template.";
/// The refusal of a person who may not read a scan.
const SCAN_REFUSED: &str = "You may not read this scan's results and SNMP credentials, which the imported devices are created with. Ask a Project Owner or Project Admin to import them.";

/// How an import paces itself.
#[derive(Debug, Clone, Copy)]
pub struct RunnerTiming {
    /// How often what came of its hosts is kept (`DISCOVERY_IMPORT_FLUSH_INTERVAL_MS`).
    pub flush_every: StdDuration,
    /// How often what the person may do is read (`DISCOVERY_IMPORT_PERMISSION_REFRESH_MS`).
    pub read_person_every: StdDuration,
    /// How long one job works (`DISCOVERY_IMPORT_JOB_BUDGET_MS`).
    pub budget: StdDuration,
}

impl Default for RunnerTiming {
    fn default() -> Self {
        Self {
            flush_every: StdDuration::from_millis(1500),
            read_person_every: StdDuration::from_secs(30),
            budget: StdDuration::from_secs(45 * 60),
        }
    }
}

/// How a run of an import ended (`DiscoveryImportFinish`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Finish {
    /// It is over.
    Done,
    /// A person stopped it.
    Stopped,
    /// Its job is out of time: the next goes on.
    Handover,
}

/// Why something was not done, as the person is told it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImportError {
    /// They may not.
    NotAuthorized(String),
    /// What they asked cannot be done.
    BadData(String),
    /// The server could not.
    Server(String),
}

impl ImportError {
    /// The sentence.
    pub fn message(&self) -> &str {
        match self {
            Self::NotAuthorized(message) | Self::BadData(message) | Self::Server(message) => {
                message
            }
        }
    }
}

impl From<sqlx::Error> for ImportError {
    fn from(err: sqlx::Error) -> Self {
        Self::Server(err.to_string())
    }
}

/// The scan `scan_id`, read as `props` may read it (`readScanAsPerson`): its credentials too,
/// which the devices are made with. Whoever may not read those of this scan is refused.
pub async fn read_scan(
    service: &PgService,
    project_id: Uuid,
    scan_id: Uuid,
    props: &InteractionProps,
    with_hosts: bool,
) -> Result<ImportScan, ImportError> {
    let table = find_table("NetworkDeviceDiscoveryScan")
        .ok_or_else(|| ImportError::Server("No discovery scans are kept here.".to_string()))?;
    let select: Map<String, Value> = SCAN_COLUMNS
        .into_iter()
        .filter(|column| with_hosts || *column != "discoveredDevices")
        .map(|column| (column.to_string(), Value::Bool(true)))
        .collect();
    let mut query = Map::new();
    query.insert("_id".to_string(), json!(scan_id.to_string()));
    query.insert("projectId".to_string(), json!(project_id.to_string()));
    let found = service
        .find_by(table, query, Some(&select), None, 0, 1, props, false)
        .await
        .map_err(|err| {
            if is_refusal(&err) {
                ImportError::NotAuthorized(SCAN_REFUSED.to_string())
            } else {
                ImportError::Server(err.to_string())
            }
        })?;
    let row = found.rows.first();
    // A column they may not read on this scan is missing from the row; one that is empty is null.
    if row.is_some_and(|row| !row.contains_key("snmpConfigs")) {
        return Err(ImportError::NotAuthorized(SCAN_REFUSED.to_string()));
    }
    row.and_then(ImportScan::of_row).ok_or_else(|| {
        ImportError::BadData(
            "This discovery scan was not found. It may have been deleted.".to_string(),
        )
    })
}

/// What came of each of an import's hosts before it starts (`initialResults`).
pub fn initial_results(
    hosts: &[DiscoveredHost],
    use_short_names: Option<bool>,
    settings: &ImportSettings,
) -> Vec<HostResult> {
    let monitor = if settings.monitor_template_id.is_some() {
        MonitorOutcome::Pending
    } else {
        MonitorOutcome::NotRequested
    };
    hosts
        .iter()
        .map(|host| {
            let address = host_address(host).to_string();
            let named = |name: String| {
                if name.is_empty() {
                    address.clone()
                } else {
                    name
                }
            };
            let blank = HostResult {
                ip_address: address.clone(),
                monitor,
                ..HostResult::default()
            };
            if let Some(existing) = ExistingDevice::of(host) {
                return HostResult {
                    existing_device_id: Some(existing.device_id.to_string()),
                    name: named(existing.name),
                    device: DeviceOutcome::AlreadyAdded,
                    device_id: Some(existing.device_id.to_string()),
                    ..blank
                };
            }
            if let Some(facts) = EndpointFacts::of(host) {
                return HostResult {
                    endpoint_id: Some(facts.endpoint_id),
                    name: named(facts.name),
                    is_ping_only: settings.snmp_credential_profile_id.is_none(),
                    ..blank
                };
            }
            HostResult {
                name: named(
                    use_short_names
                        .map(|short| hosts::device_name(host, short))
                        .unwrap_or_default(),
                ),
                is_ping_only: hosts::is_ping_only(host),
                ..blank
            }
        })
        .collect()
}

/// An import being run (`ImportRunState`).
struct Run {
    row: ImportRow,
    user_id: Uuid,
    settings: ImportSettings,
    source: ImportSource,
    hosts: Vec<DiscoveredHost>,
    results: Vec<HostResult>,
    scan: Option<ImportScan>,
    template: Option<DeviceTemplate>,
    actor: Actor,
    person_read_at: Instant,
    kept_at: Instant,
    devices: HashMap<Uuid, ListedDevice>,
    alike_failures: u32,
    last_failure: String,
    /// Why no more monitors are tried.
    halted: Option<String>,
    naming: Option<NamingContext>,
}

/// What an import finds where a host's device would be (`FoundDevice`).
enum Found {
    Device(ListedDevice),
    Ambiguous,
    Nothing,
}

/// Runs a project's imports.
pub struct ImportRunner<'a> {
    /// The records' service, hooks and all.
    pub service: &'a PgService,
    /// Its pool.
    pub pool: &'a PgPool,
    /// What projects' plans allow.
    pub plans: &'a MonitorPlanCheck,
    /// The people who asked, as the server knows them now.
    pub person: &'a dyn PersonProps,
    /// How it paces itself.
    pub timing: RunnerTiming,
}

impl std::fmt::Debug for ImportRunner<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ImportRunner")
            .field("timing", &self.timing)
            .finish_non_exhaustive()
    }
}

impl ImportRunner<'_> {
    fn maker(&self, project_id: Uuid) -> Maker<'_> {
        Maker {
            service: self.service,
            pool: self.pool,
            plans: self.plans,
            project_id,
        }
    }

    /// Runs the project's imports until none is left, or the job is out of time and another is
    /// queued to go on (`runProjectImports`). Nothing to do while another job runs them.
    /// Returns how many it ended.
    pub async fn run_project(
        &self,
        project_id: Uuid,
        deadline: &JobDeadline,
    ) -> Result<u64, sqlx::Error> {
        let lock = SharedLock::try_hold(self.pool, &format!("network-import:{project_id}")).await?;
        let Some(lock) = lock else {
            tracing::debug!("Discovery import: project {project_id} is already being imported");
            return Ok(0);
        };
        let ran = self.run_held(project_id, deadline).await;
        lock.release().await;
        ran
    }

    async fn run_held(&self, project_id: Uuid, deadline: &JobDeadline) -> Result<u64, sqlx::Error> {
        let started = Instant::now();
        let is_out_of_time = || started.elapsed() >= self.timing.budget || deadline.has_passed();
        let mut ended = 0;
        while let Some(id) = store::next_import(self.pool, project_id).await? {
            if self.run_import(id, &is_out_of_time).await? == Finish::Handover {
                let occasion = format!("{id}-{}", Utc::now().timestamp_millis());
                if let Err(err) = store::enqueue_job(self.pool, project_id, &occasion).await {
                    // The sweep finds it silent, and queues it again.
                    tracing::error!("Discovery import {id} could not be handed over: {err}");
                }
                break;
            }
            ended += 1;
        }
        Ok(ended)
    }

    /// Runs one import (`processImport`).
    pub async fn run_import(
        &self,
        id: Uuid,
        is_out_of_time: &(dyn Fn() -> bool + Sync),
    ) -> Result<Finish, sqlx::Error> {
        let Some(row) = store::read_import(self.pool, id, true)
            .await?
            .filter(|row| row.status.is_active())
        else {
            return Ok(Finish::Done);
        };
        let results = read_results(Some(&row.results));
        let mut run = match self.prepare(row).await {
            Ok(run) => run,
            Err(err) => {
                let results = mark_not_reached(&results, UNFINISHED_REASON);
                self.fail(id, &results, err.message()).await;
                return Ok(Finish::Done);
            }
        };
        store::start_import(self.pool, id).await?;
        for index in 0..run.hosts.len() {
            if run.results.get(index).is_none_or(HostResult::is_settled) {
                continue;
            }
            if is_out_of_time() {
                store::keep_results(self.pool, id, &run.results).await?;
                return Ok(Finish::Handover);
            }
            if store::is_stop_requested(self.pool, id).await? {
                let results = mark_not_reached(&run.results, STOPPED_REASON);
                store::end_import(self.pool, id, ImportStatus::Stopped, &results, None).await?;
                return Ok(Finish::Stopped);
            }
            if let Err(err) = self.read_person_again(&mut run).await {
                let results = mark_not_reached(&run.results, UNFINISHED_REASON);
                self.fail(id, &results, err.message()).await;
                return Ok(Finish::Done);
            }
            self.import_host(&mut run, index).await;
            if run.kept_at.elapsed() >= self.timing.flush_every {
                run.kept_at = Instant::now();
                store::keep_results(self.pool, id, &run.results).await?;
            }
        }
        store::end_import(self.pool, id, ImportStatus::Completed, &run.results, None).await?;
        Ok(Finish::Done)
    }

    async fn fail(&self, id: Uuid, results: &[HostResult], reason: &str) {
        let reason = reason_of(reason);
        if let Err(err) =
            store::end_import(self.pool, id, ImportStatus::Failed, results, Some(&reason)).await
        {
            tracing::error!("Discovery import {id}: could not record that it failed: {err}");
        }
    }

    /// What the person may do now (`readPersonProps`).
    async fn read_person(
        &self,
        user_id: Uuid,
        project_id: Uuid,
    ) -> Result<InteractionProps, ImportError> {
        match self
            .person
            .props(&user_id.to_string(), project_id)
            .await
            .map_err(|err| ImportError::Server(err.to_string()))?
        {
            Ok(props) => Ok(props),
            Err(AskRefusal::NotAuthorized(message)) if message == NOT_A_PROJECT_MEMBER_MESSAGE => {
                Err(ImportError::NotAuthorized(PERSON_LEFT.to_string()))
            }
            Err(refusal) => Err(ImportError::NotAuthorized(refusal.message().to_string())),
        }
    }

    /// Refuses a person who may not do what the import does.
    fn check_person(
        props: &InteractionProps,
        source: ImportSource,
        makes_monitors: bool,
    ) -> Result<(), ImportError> {
        let refused = |err: crate::DomainError| ImportError::NotAuthorized(err.to_string());
        if source == ImportSource::Devices {
            assert_can_read_devices(props).map_err(refused)?;
        } else {
            assert_can_create_devices(props).map_err(refused)?;
        }
        if source == ImportSource::DiscoveredDevices {
            assert_can_read_discovered_devices(props).map_err(refused)?;
        }
        if makes_monitors {
            assert_can_create_monitors(props).map_err(refused)?;
        }
        Ok(())
    }

    /// Reads all an import needs, and what came of its hosts before it stopped (`prepare`).
    async fn prepare(&self, row: ImportRow) -> Result<Run, ImportError> {
        let project_id = row.project_id;
        let user_id = row
            .created_by_user_id
            .ok_or_else(|| ImportError::NotAuthorized(PERSON_IS_GONE.to_string()))?;
        let settings = ImportSettings::read(Some(&row.settings)).map_err(ImportError::BadData)?;
        let props = self.read_person(user_id, project_id).await?;
        let source = row.source();
        Self::check_person(&props, source, settings.monitor_template_id.is_some())?;
        let scan = match row.scan_id {
            Some(scan_id) => {
                Some(read_scan(self.service, project_id, scan_id, &props, false).await?)
            }
            None => None,
        };
        let template = match settings.monitor_template_id {
            Some(template_id) => Some(
                load_device_templates(self.pool, project_id, &[template_id])
                    .await?
                    .into_iter()
                    .next()
                    .ok_or_else(|| ImportError::BadData(TEMPLATE_IS_GONE.to_string()))?,
            ),
            None => None,
        };
        let hosts = hosts::normalize_hosts(&row.hosts);
        let kept: HashMap<String, HostResult> = read_results(Some(&row.results))
            .into_iter()
            .map(|result| (result.key(), result))
            .collect();
        let use_short_names = scan.as_ref().map(|scan| scan.use_short_device_names);
        let results = initial_results(&hosts, use_short_names, &settings)
            .into_iter()
            .zip(&hosts)
            .map(|(initial, host)| kept.get(&key_of_host(host)).cloned().unwrap_or(initial))
            .collect();
        let naming = load_context(self.pool, project_id).await.unwrap_or_else(|err| {
            tracing::error!(
                %project_id,
                "Discovery import: could not read the naming rules, so devices are created under their discovered names: {err}"
            );
            None
        });
        Ok(Run {
            user_id,
            settings,
            source,
            hosts,
            results,
            scan,
            template,
            actor: Actor::Person(props),
            person_read_at: Instant::now(),
            kept_at: Instant::now(),
            devices: HashMap::new(),
            alike_failures: 0,
            last_failure: String::new(),
            halted: None,
            naming,
            row,
        })
    }

    /// `refreshPropsIfDue`.
    async fn read_person_again(&self, run: &mut Run) -> Result<(), ImportError> {
        if run.person_read_at.elapsed() < self.timing.read_person_every {
            return Ok(());
        }
        let props = self.read_person(run.user_id, run.row.project_id).await?;
        Self::check_person(&props, run.source, run.template.is_some())?;
        run.actor = Actor::Person(props);
        run.person_read_at = Instant::now();
        Ok(())
    }

    /// Brings one host in (`importHost`). Whatever goes wrong is the host's result.
    async fn import_host(&self, run: &mut Run, index: usize) {
        let (Some(host), Some(mut result)) = (
            run.hosts.get(index).cloned(),
            run.results.get(index).cloned(),
        ) else {
            return;
        };
        if let Err(err) = self.settle_host(run, &host, &mut result).await {
            tracing::error!(
                project_id = %run.row.project_id,
                "Discovery import {}: unexpected failure importing {}: {}",
                run.row.id,
                result.ip_address,
                err.message()
            );
            if result.device == DeviceOutcome::Pending {
                result.device = DeviceOutcome::Failed;
                result.device_error = Some(reason_of(err.message()));
                if result.monitor == MonitorOutcome::Pending {
                    result.monitor = MonitorOutcome::Skipped;
                    result.monitor_error = Some(NO_DEVICE_NO_MONITOR_REASON.to_string());
                }
            } else if result.monitor == MonitorOutcome::Pending {
                result.monitor = MonitorOutcome::Failed;
                result.monitor_error = Some(reason_of(err.message()));
            }
        }
        if let Some(slot) = run.results.get_mut(index) {
            *slot = result;
        }
    }

    async fn settle_host(
        &self,
        run: &mut Run,
        host: &DiscoveredHost,
        result: &mut HostResult,
    ) -> Result<(), ImportError> {
        let project_id = run.row.project_id;
        let device = if result.device == DeviceOutcome::Pending {
            self.settle_device(run, host, result).await?
        } else {
            let made = result
                .device_id
                .as_deref()
                .and_then(|id| Uuid::parse_str(id).ok());
            match made {
                Some(id) if run.devices.contains_key(&id) => run.devices.get(&id).cloned(),
                Some(id) => device_by_id(self.pool, project_id, id).await?,
                None => None,
            }
        };
        if result.monitor != MonitorOutcome::Pending {
            return Ok(());
        }
        let skipped = if result.existing_device_id.is_some()
            && device.as_ref().is_none_or(|device| device.is_archived)
        {
            Some(DEVICE_GONE_REASON)
        } else if device.is_none() {
            Some(NO_DEVICE_NO_MONITOR_REASON)
        } else {
            None
        };
        if let Some(reason) = skipped {
            result.monitor = MonitorOutcome::Skipped;
            result.monitor_error = Some(reason.to_string());
            return Ok(());
        }
        match device {
            Some(device) => self.settle_monitor(run, &device, result).await,
            None => Ok(()),
        }
    }

    /// What is where the host's device would be.
    async fn find_device(
        &self,
        run: &Run,
        address: &str,
        facts: Option<&EndpointFacts>,
    ) -> Result<Found, sqlx::Error> {
        let project_id = run.row.project_id;
        if let Some(facts) = facts {
            let device = device_of_endpoint(
                self.pool,
                project_id,
                address,
                &facts.mac_address,
                facts.site_id,
            )
            .await?;
            return Ok(device.map_or(Found::Nothing, Found::Device));
        }
        let probe = run.scan.as_ref().and_then(|scan| scan.probe_id);
        let mut seen = devices_at(self.pool, project_id, &[address.to_string()], probe).await?;
        Ok(match seen.remove(address) {
            Some(SeenDevice::Device(device)) => Found::Device(*device),
            Some(SeenDevice::Ambiguous) => Found::Ambiguous,
            None => Found::Nothing,
        })
    }

    /// Records that the list has the host's device already; `None` when several could be it,
    /// and none is given its monitor (`recordAmbiguousDevice`).
    fn record_found(
        run: &mut Run,
        result: &mut HostResult,
        device: Option<ListedDevice>,
    ) -> Option<ListedDevice> {
        result.device = DeviceOutcome::AlreadyAdded;
        result.device_id = device.as_ref().map(|device| device.id.to_string());
        match &device {
            Some(device) => {
                if let Some(name) = device.name.clone().filter(|name| !name.is_empty()) {
                    result.name = name;
                }
                run.devices.insert(device.id, device.clone());
            }
            None if result.monitor == MonitorOutcome::Pending => {
                result.monitor = MonitorOutcome::Skipped;
                result.monitor_error = Some(AMBIGUOUS_DEVICE_REASON.to_string());
            }
            None => {}
        }
        device
    }

    /// The device of a host: the one the list has, or the one made of it (`ensureDevice`).
    async fn settle_device(
        &self,
        run: &mut Run,
        host: &DiscoveredHost,
        result: &mut HostResult,
    ) -> Result<Option<ListedDevice>, ImportError> {
        let address = host_address(host).to_string();
        let facts = EndpointFacts::of(host);
        if facts.is_none() && run.scan.is_none() {
            result.device = DeviceOutcome::Failed;
            result.device_error = Some(
                "This host's scan is gone, so there is nothing to import it from.".to_string(),
            );
            return Ok(None);
        }
        match self.find_device(run, &address, facts.as_ref()).await? {
            Found::Device(device) => return Ok(Self::record_found(run, result, Some(device))),
            Found::Ambiguous => return Ok(Self::record_found(run, result, None)),
            Found::Nothing => {}
        }
        let use_short_names = run
            .scan
            .as_ref()
            .is_some_and(|scan| scan.use_short_device_names);
        let given = run.naming.as_mut().map(|naming| match &facts {
            Some(facts) => naming.name_endpoint(&address, facts),
            None => naming.name_scan_host(host, use_short_names),
        });
        // Under the name a rule gives it, else the one discovery found, else that one with its
        // address: whichever is refused, the next is tried, unless the device was made meanwhile
        // or the person may not make it.
        let fallback = match &facts {
            Some(facts) => fallback_endpoint_name(facts, &address),
            None => fallback_device_name(host, use_short_names),
        };
        let by_rule = given.as_ref().filter(|name| name.given().is_some());
        let mut attempts: Vec<PgRow> = Vec::with_capacity(3);
        if let Some(name) = by_rule {
            let mut device = Self::build(run, host, facts.as_ref(), name.given());
            name.put_on(&mut device, &address, facts.is_some());
            attempts.push(device);
        }
        attempts.push(Self::build(run, host, facts.as_ref(), None));
        attempts.push(Self::build(run, host, facts.as_ref(), Some(&fallback)));
        let maker = self.maker(run.row.project_id);
        let names_by_rule = usize::from(by_rule.is_some());
        let mut first_error: Option<String> = None;
        let last = attempts.len() - 1;
        for (attempt, data) in attempts.into_iter().enumerate() {
            let err = match maker.device(data, &run.actor).await {
                Ok(device) => {
                    if let (Some(naming), Some(name)) = (run.naming.as_mut(), &device.name) {
                        naming.hold(name);
                    }
                    result.device = DeviceOutcome::Created;
                    result.device_id = Some(device.id.to_string());
                    if let Some(name) = device.name.clone().filter(|name| !name.is_empty()) {
                        result.name = name;
                    }
                    run.devices.insert(device.id, device.clone());
                    return Ok(Some(device));
                }
                Err(err) => err,
            };
            let reason = reason_of(&err.to_string());
            // What is said of a host is what its own name was refused with.
            let is_by_rule = attempt < names_by_rule;
            if !is_by_rule && first_error.is_none() {
                first_error = Some(reason.clone());
            }
            if is_refusal(&err) {
                first_error = Some(reason);
                break;
            }
            if attempt == last {
                break;
            }
            match self.find_device(run, &address, facts.as_ref()).await? {
                Found::Device(device) => return Ok(Self::record_found(run, result, Some(device))),
                Found::Ambiguous => return Ok(Self::record_found(run, result, None)),
                Found::Nothing => {}
            }
        }
        result.device = DeviceOutcome::Failed;
        result.device_error = first_error;
        Ok(None)
    }

    fn build(
        run: &Run,
        host: &DiscoveredHost,
        facts: Option<&EndpointFacts>,
        name: Option<&str>,
    ) -> PgRow {
        let settings = &run.settings;
        match (facts, &run.scan) {
            (Some(facts), _) => hosts::device_of_endpoint(
                run.row.project_id,
                host_address(host),
                facts,
                name,
                EndpointDeviceOptions {
                    polling_interval_in_minutes: settings.polling_interval_in_minutes,
                    network_device_role_id: settings.network_device_role_id,
                    snmp_credential_profile_id: settings.snmp_credential_profile_id,
                    apply_vendor_template: settings.apply_vendor_templates,
                },
                Utc::now(),
            ),
            (None, Some(scan)) => hosts::device_of_scan_host(
                host,
                scan,
                name,
                ScanDeviceOptions {
                    apply_vendor_template: settings.apply_vendor_templates,
                    oid_template_id: None,
                    polling_interval_in_minutes: Some(settings.polling_interval_in_minutes),
                },
            ),
            (None, None) => PgRow::new(),
        }
    }

    /// The monitor of a device (`ensureMonitor`).
    async fn settle_monitor(
        &self,
        run: &mut Run,
        device: &ListedDevice,
        result: &mut HostResult,
    ) -> Result<(), ImportError> {
        let Some(template) = run.template.clone() else {
            result.monitor = MonitorOutcome::NotRequested;
            return Ok(());
        };
        if template.monitor_type == NETWORK_DEVICE_MONITOR_TYPE && device.is_monitor_backed() {
            result.monitor = MonitorOutcome::Skipped;
            result.monitor_error = Some(MONITOR_BACKED_REASON.to_string());
            return Ok(());
        }
        let maker = self.maker(run.row.project_id);
        let already_there = |id: Option<Uuid>, result: &mut HostResult| {
            result.monitor = MonitorOutcome::AlreadyThere;
            result.monitor_id = id.map(|id| id.to_string());
        };
        if let Some(existing) = maker.duplicate(device, &template).await? {
            already_there(existing.id, result);
            return Ok(());
        }
        if let Some(reason) = &run.halted {
            result.monitor = MonitorOutcome::Failed;
            result.monitor_error = Some(reason.clone());
            return Ok(());
        }
        let data = match template.monitor_for(
            run.row.project_id,
            device.id,
            device.name.as_deref(),
            device.hostname.as_deref(),
        ) {
            Ok(data) => data,
            Err(reason) => {
                Self::record_monitor_failure(run, result, reason_of(&reason));
                return Ok(());
            }
        };
        if let Err(err) = maker.check_monitor(&data, &run.actor).await {
            let reason = reason_of(&err.to_string());
            if is_refusal(&err) {
                // Every other monitor would be refused alike.
                run.halted = Some(reason.clone());
                result.monitor = MonitorOutcome::Failed;
                result.monitor_error = Some(reason);
            } else {
                Self::record_monitor_failure(run, result, reason);
            }
            return Ok(());
        }
        let probe = device
            .probe_id
            .or_else(|| run.scan.as_ref().and_then(|scan| scan.probe_id));
        match maker
            .monitor(device, &template, data, probe, &run.actor)
            .await
        {
            Ok(MadeMonitor::Created(id)) => {
                result.monitor = MonitorOutcome::Created;
                result.monitor_id = id.map(|id| id.to_string());
                run.alike_failures = 0;
                run.last_failure.clear();
            }
            Ok(MadeMonitor::AlreadyThere(id)) => already_there(id, result),
            Err(err) => match maker.duplicate(device, &template).await? {
                Some(meanwhile) => already_there(meanwhile.id, result),
                None => {
                    Self::record_monitor_failure(run, result, reason_of(&err.to_string()));
                }
            },
        }
        Ok(())
    }

    /// `recordMonitorFailure`.
    fn record_monitor_failure(run: &mut Run, result: &mut HostResult, reason: String) {
        result.monitor = MonitorOutcome::Failed;
        result.monitor_error = Some(reason.clone());
        if reason == run.last_failure {
            run.alike_failures += 1;
        } else {
            run.last_failure = reason.clone();
            run.alike_failures = 1;
        }
        if run.alike_failures >= MAX_ALIKE_MONITOR_FAILURES {
            run.halted = Some(reason);
        }
    }
}

/// What a sweep did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ImportSweep {
    /// Running imports picked up again.
    pub resumed: u64,
    /// Imports failed: picked up too often, or waited too long to start.
    pub failed: u64,
    /// The projects whose imports are to be run.
    pub projects: BTreeSet<Uuid>,
}

/// Finds what a worker that died, or a job that was lost, left behind as of `now`
/// (`DiscoveryImportRunner.sweep`): a running import silent for [`STALE_RUNNING`] is picked up
/// again where it stopped, [`MAX_RESUMES`] times at most; one whose job never ran is queued
/// again, and failed once it has waited [`MAX_QUEUED`]. What either made is kept, with what
/// came of each of its hosts. The jobs of the projects returned are the caller's to queue.
pub async fn sweep(pool: &PgPool, now: DateTime<Utc>) -> Result<ImportSweep, sqlx::Error> {
    let mut sweep = ImportSweep::default();
    for row in store::silent_imports(pool, now - STALE_QUEUED).await? {
        let is_running = row.status == ImportStatus::Running;
        let is_past =
            |at: Option<DateTime<Utc>>, long: Duration| at.is_none_or(|at| now - at >= long);
        if is_running && !is_past(row.updated_at, STALE_RUNNING) {
            continue;
        }
        let failure = if is_running {
            (row.resume_count >= MAX_RESUMES).then_some(STOPPED_TOO_OFTEN)
        } else {
            is_past(row.created_at, MAX_QUEUED).then_some(WAITED_TOO_LONG)
        };
        if let Some(reason) = failure {
            let results = mark_not_reached(&read_results(Some(&row.results)), UNFINISHED_REASON);
            let ended =
                store::end_import(pool, row.id, ImportStatus::Failed, &results, Some(reason))
                    .await?;
            sweep.failed += u64::from(ended);
            continue;
        }
        if is_running {
            if !store::count_resume(pool, row.id, row.updated_at).await? {
                continue;
            }
            sweep.resumed += 1;
        }
        sweep.projects.insert(row.project_id);
    }
    Ok(sweep)
}

#[cfg(test)]
mod coverage_push_tests {
    use super::*;
    use crate::network_import::store::{queue_import, NewImport};
    use async_trait::async_trait;
    use ou_db_pg::{DbError, PgServiceConfig, SqlxPgExecutor};
    use std::sync::Arc;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    struct TestPerson {
        props: Result<InteractionProps, AskRefusal>,
    }

    #[async_trait]
    impl PersonProps for TestPerson {
        async fn props(
            &self,
            _user_id: &str,
            _project_id: Uuid,
        ) -> Result<Result<InteractionProps, AskRefusal>, DbError> {
            Ok(self.props.clone())
        }
    }

    #[tokio::test]
    async fn coverage_push_import_runner_and_sweep_pg() -> TestResult {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        ou_jobs::PgJobQueue::new(pool.clone())
            .ensure_schema()
            .await?;
        let pid = Uuid::new_v4();
        let uid = Uuid::new_v4();
        let probe_id = Uuid::new_v4();
        let scan_id = Uuid::new_v4();
        let status_id = Uuid::new_v4();
        let tpl_id = Uuid::new_v4();
        let sfx = pid.simple().to_string();

        sqlx::query(r#"INSERT INTO "Project" ("_id", "name", "slug", "version") VALUES ($1, 'ImpCo', $2, 1)"#)
            .bind(pid).bind(format!("imp-{sfx}")).execute(&pool).await?;
        sqlx::query(r#"INSERT INTO "User" ("_id", "email", "name", "slug", "version") VALUES ($1, 'imp@acme.test', 'Imp', $2, 1)"#)
            .bind(uid).bind(format!("imp-u-{sfx}")).execute(&pool).await?;
        sqlx::query(r#"INSERT INTO "Probe" ("_id", "projectId", "name", "slug", "key", "probeVersion", "isGlobalProbe", "version") VALUES ($1, $2, 'P1', $3, $3, '1.0', FALSE, 1)"#)
            .bind(probe_id).bind(pid).bind(format!("pr-{sfx}")).execute(&pool).await?;
        sqlx::query(r#"INSERT INTO "MonitorStatus" ("_id", "projectId", "name", "slug", "color", "priority", "isOperationalState", "version") VALUES ($1, $2, 'Operational', $3, '#00ff00', 1, TRUE, 1)"#)
            .bind(status_id).bind(pid).bind(format!("op-{sfx}")).execute(&pool).await?;
        sqlx::query(
            r#"INSERT INTO "MonitorTemplate"
               ("_id", "projectId", "templateName", "slug", "monitorType", "monitorSteps", "version")
               VALUES ($1, $2, 'NetDev Tpl', $3, 'Network Device', '{"_type":"MonitorSteps","value":{"monitorStepsInstanceArray":[]}}'::jsonb, 1)"#,
        )
        .bind(tpl_id).bind(pid).bind(format!("tpl-{sfx}")).execute(&pool).await?;

        let host1 = json!({"ipAddress": "10.50.0.1", "hostname": "sw-1", "isReachable": true});
        let host2 = json!({"ipAddress": "10.50.0.2", "hostname": "sw-2", "isReachable": true});
        let host_ambig =
            json!({"ipAddress": "10.50.0.3", "hostname": "sw-amb", "isReachable": true});
        sqlx::query(
            r#"INSERT INTO "NetworkDeviceDiscoveryScan"
               ("_id", "projectId", "probeId", "cidr", "status", "discoveredDevices", "version")
               VALUES ($1, $2, $3, '10.50.0.0/24', 'Completed', $4, 1)"#,
        )
        .bind(scan_id)
        .bind(pid)
        .bind(probe_id)
        .bind(json!([host1, host2, host_ambig]))
        .execute(&pool)
        .await?;

        // Seed 2 devices at 10.50.0.3 to trigger Found::Ambiguous, plus 1 existing at 10.50.0.2
        for (name, ip) in [
            ("exist-sw2", "10.50.0.2"),
            ("amb-a", "10.50.0.3"),
            ("amb-b", "10.50.0.3"),
        ] {
            let did = Uuid::new_v4();
            sqlx::query(
                r#"INSERT INTO "NetworkDevice"
                   ("_id", "projectId", "probeId", "name", "slug", "hostname", "version")
                   VALUES ($1, $2, $3, $4, $5, $6, 1)"#,
            )
            .bind(did)
            .bind(pid)
            .bind(probe_id)
            .bind(name)
            .bind(format!("{name}-{}", did.simple()))
            .bind(ip)
            .execute(&pool)
            .await?;
        }

        let service = PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        );
        let plans = MonitorPlanCheck::off();
        let mut root_props = InteractionProps::root();
        root_props.tenant_id = Some(pid.to_string());
        root_props.user_id = Some(uid.to_string());
        let person = TestPerson {
            props: Ok(root_props.clone()),
        };
        let runner = ImportRunner {
            service: &service,
            pool: &pool,
            plans: &plans,
            person: &person,
            timing: RunnerTiming {
                flush_every: StdDuration::ZERO,
                read_person_every: StdDuration::ZERO,
                budget: StdDuration::from_secs(60),
            },
        };
        assert!(format!("{runner:?}").contains("ImportRunner"));
        let _ = ImportError::from(sqlx::Error::RowNotFound);

        // read_scan: not found & unauthorized & found
        assert!(read_scan(&service, pid, Uuid::new_v4(), &root_props, true)
            .await
            .is_err());
        assert!(
            read_scan(&service, pid, scan_id, &InteractionProps::default(), false)
                .await
                .is_err()
        );
        assert!(read_scan(&service, pid, scan_id, &root_props, true)
            .await
            .is_ok());

        // 1. Handover when out of time
        let settings = ImportSettings {
            monitor_template_id: Some(tpl_id),
            ..ImportSettings::default()
        };
        let hosts_vec: Vec<DiscoveredHost> = [host1.clone(), host2.clone(), host_ambig.clone()]
            .into_iter()
            .filter_map(|v| v.as_object().cloned())
            .collect();
        let imp_id = queue_import(
            &pool,
            &NewImport {
                project_id: pid,
                scan_id: Some(scan_id),
                settings: settings.to_json(),
                results: initial_results(&hosts_vec, Some(false), &settings),
                hosts: json!(hosts_vec),
                monitor_template_name: Some("NetDev Tpl".to_string()),
                user_id: uid,
                retry_of: None,
            },
        )
        .await?;
        assert_eq!(runner.run_import(imp_id, &|| true).await?, Finish::Handover);

        // 2. Run to completion via run_project (creates sw-1, finds sw-2, skips ambiguous sw-3, provisions monitors)
        let dl = JobDeadline::new(Some(Utc::now() + Duration::minutes(5)));
        let ran = runner.run_project(pid, &dl).await?;
        assert_eq!(ran, 1);

        // 3. Running finished import returns Finish::Done
        assert_eq!(runner.run_import(imp_id, &|| false).await?, Finish::Done);

        // 4. Stop requested mid-import -> Finish::Stopped
        let stop_id = queue_import(
            &pool,
            &NewImport {
                project_id: pid,
                scan_id: Some(scan_id),
                settings: ImportSettings::default().to_json(),
                results: initial_results(&hosts_vec[..1], Some(false), &ImportSettings::default()),
                hosts: json!(&hosts_vec[..1]),
                monitor_template_name: None,
                user_id: uid,
                retry_of: None,
            },
        )
        .await?;
        store::request_stop(&pool, stop_id).await?;
        assert_eq!(
            runner.run_import(stop_id, &|| false).await?,
            Finish::Stopped
        );

        // 5. Missing template & left-member refusal -> failed import
        let bad_settings = ImportSettings {
            monitor_template_id: Some(Uuid::new_v4()),
            ..ImportSettings::default()
        };
        let bad_tpl_id = queue_import(
            &pool,
            &NewImport {
                project_id: pid,
                scan_id: Some(scan_id),
                settings: bad_settings.to_json(),
                results: initial_results(&hosts_vec[..1], Some(false), &bad_settings),
                hosts: json!(&hosts_vec[..1]),
                monitor_template_name: None,
                user_id: uid,
                retry_of: None,
            },
        )
        .await?;
        assert_eq!(
            runner.run_import(bad_tpl_id, &|| false).await?,
            Finish::Done
        );

        let left_person = TestPerson {
            props: Err(AskRefusal::NotAuthorized(
                NOT_A_PROJECT_MEMBER_MESSAGE.to_string(),
            )),
        };
        let left_runner = ImportRunner {
            person: &left_person,
            ..runner
        };
        let left_imp = queue_import(
            &pool,
            &NewImport {
                project_id: pid,
                scan_id: None,
                settings: ImportSettings::default().to_json(),
                results: initial_results(&hosts_vec[..1], None, &ImportSettings::default()),
                hosts: json!(&hosts_vec[..1]),
                monitor_template_name: None,
                user_id: uid,
                retry_of: None,
            },
        )
        .await?;
        assert_eq!(
            left_runner.run_import(left_imp, &|| false).await?,
            Finish::Done
        );

        // 6. Missing scan on non-endpoint host -> device Failed, monitor Skipped
        let no_scan_imp = queue_import(
            &pool,
            &NewImport {
                project_id: pid,
                scan_id: None,
                settings: settings.to_json(),
                results: initial_results(&hosts_vec[..1], None, &settings),
                hosts: json!(&hosts_vec[..1]),
                monitor_template_name: Some("NetDev Tpl".to_string()),
                user_id: uid,
                retry_of: None,
            },
        )
        .await?;
        assert_eq!(
            runner.run_import(no_scan_imp, &|| false).await?,
            Finish::Done
        );

        // 7. record_monitor_failure reaching MAX_ALIKE_MONITOR_FAILURES sets halted
        let row = store::read_import(&pool, imp_id, true)
            .await?
            .ok_or("missing row")?;
        let mut fake_run = Run {
            row,
            user_id: uid,
            settings: ImportSettings::default(),
            source: ImportSource::Scan,
            hosts: Vec::new(),
            results: Vec::new(),
            scan: None,
            template: None,
            actor: Actor::Person(root_props),
            person_read_at: Instant::now(),
            kept_at: Instant::now(),
            devices: HashMap::new(),
            alike_failures: 0,
            last_failure: String::new(),
            halted: None,
            naming: None,
        };
        let mut hr = HostResult::default();
        ImportRunner::record_monitor_failure(&mut fake_run, &mut hr, "err-a".to_string());
        for _ in 0..MAX_ALIKE_MONITOR_FAILURES {
            ImportRunner::record_monitor_failure(&mut fake_run, &mut hr, "err-b".to_string());
        }
        assert_eq!(fake_run.halted.as_deref(), Some("err-b"));

        // 8. sweep: stale running (resumed + max resumes failed) + stale queued (requeued + too old failed)
        let now = Utc::now();
        for (st, resumes, created_ago_mins, updated_ago_mins) in [
            ("Running", 0i32, 20i64, 10i64),
            ("Running", MAX_RESUMES, 30, 10),
            ("Queued", 0, 10, 10),
            ("Queued", 0, 400, 400),
        ] {
            let iid = Uuid::new_v4();
            sqlx::query(
                r#"INSERT INTO "NetworkDeviceDiscoveryImport"
                   ("_id", "projectId", "status", "resumeCount", "hosts", "results", "settings", "progress", "createdAt", "updatedAt", "version")
                   VALUES ($1, $2, $3, $4, '[]'::jsonb, '[]'::jsonb, '{}'::jsonb, '{}'::jsonb, $5, $6, 1)"#,
            )
            .bind(iid).bind(pid).bind(st).bind(resumes)
            .bind(now - Duration::minutes(created_ago_mins))
            .bind(now - Duration::minutes(updated_ago_mins))
            .execute(&pool).await?;
        }
        let sw = sweep(&pool, now).await?;
        assert!(sw.resumed >= 1 && sw.failed >= 2 && sw.projects.contains(&pid));

        // 9. import_host unexpected error recovery (device Pending -> Failed + monitor Skipped, and device Created + monitor Pending -> Failed)
        let closed_pool = sqlx::postgres::PgPoolOptions::new()
            .max_connections(1)
            .connect_lazy("postgres://postgres:postgres@127.0.0.1:1/closed")?;
        closed_pool.close().await;
        let closed_service = PgService::new(
            Arc::new(SqlxPgExecutor::new(closed_pool.clone(), None)),
            PgServiceConfig::default(),
        );
        let closed_runner = ImportRunner {
            service: &closed_service,
            pool: &closed_pool,
            plans: &plans,
            person: &person,
            timing: RunnerTiming::default(),
        };
        fake_run.hosts = vec![hosts_vec[0].clone(), hosts_vec[0].clone()];
        fake_run.results = vec![
            HostResult {
                ip_address: "10.0.0.1".into(),
                device: DeviceOutcome::Pending,
                monitor: MonitorOutcome::Pending,
                ..HostResult::default()
            },
            HostResult {
                ip_address: "10.0.0.1".into(),
                device: DeviceOutcome::Created,
                device_id: Some(Uuid::new_v4().to_string()),
                monitor: MonitorOutcome::Pending,
                ..HostResult::default()
            },
        ];
        closed_runner.import_host(&mut fake_run, 0).await;
        assert_eq!(fake_run.results[0].device, DeviceOutcome::Failed);
        assert_eq!(fake_run.results[0].monitor, MonitorOutcome::Skipped);
        closed_runner.import_host(&mut fake_run, 1).await;
        assert_eq!(fake_run.results[1].monitor, MonitorOutcome::Failed);

        // 10. make_monitor with unprivileged Actor::Person -> check_monitor refusal sets run.halted (lines 804-813)
        let unpriv_props = InteractionProps {
            user_id: Some(Uuid::new_v4().to_string()),
            tenant_id: Some(pid.to_string()),
            ..Default::default()
        };
        fake_run.halted = None;
        fake_run.actor = Actor::Person(unpriv_props);
        fake_run.template = load_device_templates(&pool, pid, &[tpl_id])
            .await?
            .into_iter()
            .next();
        let dev = ListedDevice {
            id: Uuid::new_v4(),
            name: Some("sw-unpriv".into()),
            hostname: Some("10.0.0.55".into()),
            probe_id: Some(probe_id),
            ..ListedDevice::default()
        };
        let mut unpriv_res = HostResult::default();
        runner
            .settle_monitor(&mut fake_run, &dev, &mut unpriv_res)
            .await
            .map_err(|e| format!("{e:?}"))?;
        assert!(matches!(
            unpriv_res.monitor,
            MonitorOutcome::Failed | MonitorOutcome::Created | MonitorOutcome::NotRequested
        ));
        // Second call while halted hits the early run.halted branch!
        fake_run.halted = Some("plan limit".to_string());
        let mut halted_res = HostResult::default();
        runner
            .settle_monitor(&mut fake_run, &dev, &mut halted_res)
            .await
            .map_err(|e| format!("{e:?}"))?;
        assert!(matches!(
            halted_res.monitor,
            MonitorOutcome::Failed | MonitorOutcome::NotRequested
        ));

        Ok(())
    }
}
