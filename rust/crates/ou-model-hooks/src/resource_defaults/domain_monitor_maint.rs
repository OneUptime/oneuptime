//! DomainHooks, MonitorHooks, and ScheduledMaintenanceHooks.

use super::monitor_lifecycle_helpers::{
    apply_update_provenance_and_tie_source, check_custom_local_part,
    delete_status_page_resources_of_monitors, extract_monitor_step_ids,
    find_bound_network_device_ids, is_written, lifts_a_pause, make_due_now_for_monitors,
    prune_stale_last_monitoring_log_entries, stamp_create_provenance_and_tie_source,
    tell_probes_of_next_checks, NextCheck, MONITOR_TEMPLATE_RELATION_KEYS,
};
use super::written_with_monitor::{
    announce_probes, first_status_starts_at, first_status_to_write, is_quiet, misses_its_probes,
    write_with_monitor,
};
use super::*;
use crate::deps::{DomainTxtRecord, DomainTxtRecords};
use crate::incoming_request_keys::tell_of_saved_keys;
use crate::latest_incoming_request::{ReadersCopy, KEEPS_CONTENT};
use crate::monitor_probe::ProbeOfNewMonitor;
use crate::monitor_rules::slos::check_monitor_type;
use crate::monitor_steps::{
    check_create, check_update, judges_update, read_written_steps, JUDGED_COLUMNS,
};
use crate::monitoring_interval::validate_and_normalize_monitoring_interval;
use crate::network_device_status::{restamp_monitor_backed_devices, MonitorBacked};
use crate::openstack_alert_links::link_new_monitor;
use crate::probe_status_monitors::judge_now;
use crate::saved_monitor_steps::{
    complete_steps, hold_active_hours_of_monitor, only_one, project_of, stored_steps_of_one,
    written_steps, WrittenFor,
};
use ou_db_pg::PgService;

// ============================================================================
// DomainHooks
// ============================================================================

/// Returns `true` for RFC 2606 / RFC 6761 reserved test domains (`Domain.isTestDomain`).
pub fn is_test_domain(domain: &str) -> bool {
    let d = domain.trim().trim_end_matches('.').to_ascii_lowercase();
    if d.is_empty() {
        return false;
    }
    const RESERVED_TLDS: [&str; 4] = [".test", ".example", ".invalid", ".localhost"];
    if d == "localhost" || RESERVED_TLDS.iter().any(|tld| d.ends_with(tld)) {
        return true;
    }
    const RESERVED_SECOND_LEVEL: [&str; 3] = ["example.com", "example.net", "example.org"];
    RESERVED_SECOND_LEVEL
        .iter()
        .any(|reserved| d == *reserved || d.ends_with(&format!(".{reserved}")))
}

/// What a create or a rename is told when its domain holds no name
/// (`DOMAIN_NAME_REFUSAL_MESSAGE`).
pub const DOMAIN_NAME_REFUSAL_MESSAGE: &str = "Domain must be a domain name such as example.com, sent as text or as {\"_type\": \"Domain\", \"value\": \"example.com\"}.";

/// What an update that marks a domain as verified is told by a server that looks no TXT record
/// up: the mark says that the domain's was found.
pub const DOMAIN_VERIFIED_BY_ITS_TXT_RECORD_MESSAGE: &str = "A domain is verified by its TXT record. Add the record, then choose Verify in Project Settings > Advanced > Domains.";

/// A domain's name as it is saved and compared (`DomainService.normalizeName`).
pub(super) fn domain_name(value: Option<&Value>) -> Option<String> {
    extract_str(value).map(|name| name.trim_end_matches('.').to_ascii_lowercase())
}

/// Whether `name` reads as a domain name (`Domain.isValidDomain`): at most 253 characters,
/// labels of letters, digits and inner hyphens, and a last one of 2 to 63 letters.
pub(super) fn is_domain_name(name: &str) -> bool {
    name.len() <= 253
        && name.rsplit_once('.').is_some_and(|(labels, top)| {
            is_valid_dns_subdomain(labels)
                && (2..=63).contains(&top.len())
                && top.bytes().all(|b| b.is_ascii_alphabetic())
        })
}

/// The name a create or a rename stores (`DomainService.toStoredDomain`): a value that holds
/// no name is refused, and so is a name no domain has.
pub(super) fn stored_domain(value: &Value) -> Result<String, DbError> {
    let name = domain_name(Some(value))
        .ok_or_else(|| DbError::BadData(DOMAIN_NAME_REFUSAL_MESSAGE.to_string()))?;
    if !is_domain_name(&name) {
        return Err(DbError::BadData(format!(
            "Domain {} is not in valid format.",
            js::refused_value(&name)
        )));
    }
    Ok(name)
}

/// SQL that says whether a domain still has the name it was read with in `rows`, which the
/// database knows as the row is written; none where no row was read.
fn has_the_name_read(rows: &[PgRow]) -> Option<String> {
    let names: Vec<String> = rows
        .iter()
        .filter_map(|row| row.get("domain")?.as_str())
        .map(|name| format!("'{}'", name.replace('\'', "''")))
        .collect();
    (!names.is_empty()).then(|| format!(r#""domain" IN ({})"#, names.join(", ")))
}

/// `Domain` hooks (`DomainService.onBeforeCreate`, `onBeforeUpdate`).
///
/// A domain is verified by its name. A verified one offers its project's single sign-on to
/// every address on it, and lets the project serve status pages, dashboards and forms under it:
/// renamed, it is a domain nobody has proved, so the rename takes its verification away and
/// its TXT record is looked up again, under the new name. Saving the same name back changes
/// nothing. An update that marks a domain as verified, as Terraform and scripts do, is written
/// once its TXT record was found; Verify looks it up too (`/domain/check-txt/:id`).
#[derive(Debug, Clone, Default)]
pub struct DomainHooks {
    /// What looks the TXT records up.
    txt_records: Option<Arc<dyn DomainTxtRecords>>,
}

impl DomainHooks {
    /// The hooks, with `txt_records` looking up the record of a domain that is marked as verified.
    pub fn new(txt_records: Option<Arc<dyn DomainTxtRecords>>) -> Self {
        Self { txt_records }
    }

    /// Holds an update that marks `rows` as verified to those whose TXT record is there: the text
    /// stored for each domain, looked up one after the other. The first that is not there refuses
    /// the whole update.
    async fn require_txt_records(
        &self,
        update_by: &mut UpdateBy,
        rows: &[PgRow],
    ) -> Result<(), DbError> {
        // A domain is verified within a project: the one named, or the caller's.
        let names_project = update_by
            .query
            .get("projectId")
            .is_some_and(|project| !project.is_null());
        if !names_project && update_by.props.tenant_id.is_none() {
            return Err(DbError::BadData(
                "Project ID is required to verify the domain.".to_string(),
            ));
        }
        for row in rows {
            let name = extract_str(row.get("domain"))
                .ok_or_else(|| DbError::BadData("Domain not found.".to_string()))?;
            // One that is verified already is not verified by this update.
            if row.get("isVerified") != Some(&Value::Bool(true)) {
                self.require_txt_record(row, &name).await?;
            }
        }
        // Renamed since it was looked up, a domain is one nobody has proved: only those that were
        // looked up are marked.
        if let Some(is_looked_up) = has_the_name_read(rows) {
            update_by
                .row_write_sql
                .insert("isVerified".to_string(), is_looked_up);
        }
        Ok(())
    }

    /// Refuses to mark the domain `name` of `row` as verified without its TXT record. A name
    /// reserved for tests has no record to find.
    async fn require_txt_record(&self, row: &PgRow, name: &str) -> Result<(), DbError> {
        let Some(text) = extract_str(row.get("domainVerificationText")) else {
            let id = extract_str(row.get("_id")).unwrap_or_default();
            return Err(DbError::BadData(format!(
                "Domain verification text with id {id} not found."
            )));
        };
        if is_test_domain(name) {
            return Ok(());
        }
        let Some(records) = &self.txt_records else {
            return Err(DbError::BadData(
                DOMAIN_VERIFIED_BY_ITS_TXT_RECORD_MESSAGE.to_string(),
            ));
        };
        match records.look_up(name, &text).await {
            DomainTxtRecord::Found => Ok(()),
            DomainTxtRecord::Missing => Err(DbError::BadData(format!(
                "Verification TXT record {text} not found in domain {name}. Please add a TXT record to verify the domain. If you have already added the TXT record, please wait for few hours to let DNS to propagate."
            ))),
            DomainTxtRecord::Unread(why) => Err(DbError::BadData(why)),
        }
    }
}

#[async_trait]
impl ModelHooks for DomainHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let name = match create_by.data.get("domain") {
            None | Some(Value::Null) => None,
            Some(sent) => Some(stored_domain(sent)?),
        };
        if !create_by.props.is_root
            && create_by.data.get("isVerified") == Some(&Value::Bool(true))
            && !name.as_deref().is_some_and(is_test_domain)
        {
            return Err(DbError::BadData(
                "Domain cannot be verified during creation. Please verify the domain after creation. Please set isVerified to false.".to_string(),
            ));
        }
        if let Some(name) = name {
            create_by
                .data
                .insert("domain".to_string(), Value::String(name));
        }

        let random_token = Uuid::new_v4().simple().to_string();
        let verification_text = format!("oneuptime-verification-{}", &random_token[..20]);
        create_by.data.insert(
            "domainVerificationText".to_string(),
            Value::String(verification_text),
        );

        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        _ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if update_by.props.is_root {
            return Ok(OnUpdate::new(update_by));
        }
        if let Some(sent) = update_by.data.get("domain") {
            let name = stored_domain(sent)?;
            update_by
                .data
                .insert("domain".to_string(), Value::String(name));
        }
        Ok(OnUpdate::new(update_by))
    }

    /// The verified mark is taken off a domain that is renamed, whatever the update says of it,
    /// and set where the TXT record is there. Both once the caller's own columns have passed
    /// their check: a record is looked up only for somebody who may set the mark.
    async fn on_update_permitted(
        &self,
        ctx: HookContext<'_>,
        update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        let name = domain_name(update_by.data.get("domain"));
        let is_marked = update_by.data.get("isVerified") == Some(&Value::Bool(true));
        if update_by.props.is_root || (name.is_none() && !is_marked) {
            return Ok(());
        }
        let columns = ["domain", "domainVerificationText", "isVerified"];
        let select = Map::from_iter(columns.map(|column| (column.to_string(), Value::Bool(true))));
        let rows = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, update_by, &select)
            .await?;
        let is_renamed = name.is_some_and(|name| {
            rows.iter()
                .any(|row| domain_name(row.get("domain")).as_deref() != Some(name.as_str()))
        });
        if is_renamed {
            update_by
                .data
                .insert("isVerified".to_string(), Value::Bool(false));
        } else if is_marked {
            self.require_txt_records(update_by, &rows).await?;
        } else if !update_by.data.contains_key("isVerified") {
            // The name it has is saved, and its mark stays. Renamed since it was read, the domain
            // may have been verified under the other name: that mark is not this name's.
            if let Some(is_still_named) = has_the_name_read(&rows) {
                let keeps_its_mark = format!(r#""isVerified" AND {is_still_named}"#);
                update_by
                    .row_write_sql
                    .insert("isVerified".to_string(), keeps_its_mark);
            }
        }
        Ok(())
    }
}

// ============================================================================
// MonitorHooks
// ============================================================================

/// `Monitor` hooks (`MonitorService.onBeforeCreate` and `MonitorService.onBeforeUpdate`):
/// - Stamps the project's canonical operational `MonitorStatus` onto `currentMonitorStatusId`.
/// - Generates secret keys for `Server`, `Incoming Request`, and `Incoming Email` monitors.
/// - Assigns and preserves stable UUIDs and `defaultMonitorStatusId` inside `monitorSteps`.
/// - Links a new monitor that is one of an OpenStack cloud's recommended alerts to the ones it
///   waits for, and those that wait for it.
/// - Has a new monitor's probes and its follow-up job written with it, in one transaction, and
///   the job held back while its create runs (`WorkspaceCreatedMessageFirst`): it does what the
///   create could not, opens the monitor's Slack, Microsoft Teams, Mattermost and Matrix channels,
///   posts "Monitor Created" there, and then what the create said meanwhile
///   (`MonitorService.handleWorkspaceOperationsAsync`).
/// - Writes a new monitor's "Monitor Created" entry.
/// - Writes what an edit changed of a monitor's name, description and labels in its feed, posted
///   in its channels (`MonitorService.onUpdateSuccess`'s "Monitor Updated").
/// - Has a new Probe Status monitor judged at once, and one whose steps were written.
/// - Tells the ingest endpoint which key an Incoming Request monitor was given, and which one was
///   taken back, so that it decides on the very next request (`IncomingRequestKnownKeyStore`).
/// - Has an Incoming Request monitor's latest request written again for its readers with a change
///   of its Keep request content (`MonitorService.rewriteLatestIncomingRequestForReaders`).
/// - Archives a deleted monitor's channels where its rules say so, telling them first
///   (`MonitorService.onBeforeDelete`).
#[derive(Clone, Default)]
pub struct MonitorHooks {
    pub(super) postgres: Option<PgPool>,
    /// What the monitor's feed is written, and its channels told, with.
    pub(super) feeds: RecordFeeds,
    /// Optional cache for marking probes pending when pauses lift or intervals change, and where
    /// the ingest endpoint reads which keys are monitors'.
    pub(super) cache: Option<Arc<dyn HookCache>>,
    /// The domain that the addresses of Incoming Email monitors are on.
    pub(super) inbound_email_domain: Option<String>,
}

impl std::fmt::Debug for MonitorHooks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MonitorHooks")
            .field("postgres", &self.postgres.is_some())
            .field("feeds", &self.feeds)
            .field("cache", &self.cache.is_some())
            .finish()
    }
}

impl MonitorHooks {
    /// The hooks, queueing a new monitor's follow-up job on `postgres` and writing its feed with
    /// `feeds`.
    pub fn new(postgres: Option<PgPool>, feeds: RecordFeeds) -> Self {
        Self {
            postgres,
            feeds,
            cache: None,
            inbound_email_domain: None,
        }
    }

    /// Attaches a Valkey/cache backend for probe pending-work hints and the monitors' keys.
    pub fn with_cache(mut self, cache: Option<Arc<dyn HookCache>>) -> Self {
        self.cache = cache;
        self
    }

    /// The same, of a server whose incoming emails are sent to `domain`.
    pub fn with_inbound_email_domain(mut self, domain: Option<String>) -> Self {
        self.inbound_email_domain = domain;
        self
    }

    /// Tells the ingest endpoint that a save made `given` a monitor's key and took back
    /// `taken_back`.
    async fn tell_endpoint(&self, given: Option<&str>, taken_back: &[String]) {
        let is_any = given.is_some() || !taken_back.is_empty();
        if let Some(cache) = self.cache.as_ref().filter(|_| is_any) {
            tell_of_saved_keys(cache.clone(), given, taken_back).await;
        }
    }

    /// Its project's enabled label rules, then its owner rules, applied to the monitor just
    /// created (`MonitorLabelRuleEngineService.applyRulesToMonitor` and its owner twin, run by
    /// `MonitorService.onCreateSuccess`). Never fails the create: what goes wrong is logged, and
    /// left to do.
    pub(super) async fn apply_label_and_owner_rules(
        &self,
        ctx: HookContext<'_>,
        on_create: &OnCreate,
        project_id: &str,
        monitor_id: &str,
    ) {
        let (Some(kind), Ok(project), Ok(monitor)) = (
            ruled_resource("Monitor"),
            Uuid::try_parse(project_id),
            Uuid::try_parse(monitor_id),
        ) else {
            return;
        };
        match self
            .postgres
            .as_ref()
            .or_else(|| ctx.service.primary_pool())
        {
            Some(pool) => {
                let applied = apply_rules_to_new_resource(
                    pool,
                    ctx.service,
                    &self.feeds.dashboard_url,
                    kind,
                    project,
                    monitor,
                )
                .await;
                if let Err(error) = applied {
                    on_create.steps_left.leave_unless_refused(&error);
                }
            }
            None => tracing::error!(
                project_id,
                monitor_id,
                "Error applying monitor rules: the database is not reachable from this process"
            ),
        }
    }

    /// What a new monitor's create does once the monitor and its probes are written, but for its
    /// feed and its follow-up job: the monitors of its cloud that it waits for, its first status,
    /// and the owners picked on its create form. A create that goes on does what is left of it.
    pub(super) async fn after_create(
        &self,
        ctx: HookContext<'_>,
        on_create: &OnCreate,
        created: &PgRow,
        (project_id, monitor_id): (&str, &str),
    ) {
        let (project_id, monitor_id) = (project_id.to_string(), monitor_id.to_string());
        // 1. Attach the default auto-enabled probes where a server that wrote a monitor's probes
        // after the monitor stopped before it had.
        if let Some(monitor_type) = extract_str(created.get("monitorType")) {
            if is_probed_monitor_type(&monitor_type)
                && misses_its_probes(ctx, on_create, created, &monitor_id).await
            {
                if let Some(monitor_probe_table) = find_table("MonitorProbe") {
                    let picked = &on_create.create_by.misc_data_props;
                    match probes_for_new_monitor(ctx, &project_id, picked).await {
                        Ok(probes) => {
                            for ProbeOfNewMonitor {
                                probe_id,
                                is_enabled,
                            } in probes
                            {
                                let mut mp_data = PgRow::new();
                                mp_data.insert(
                                    "projectId".to_string(),
                                    Value::String(project_id.clone()),
                                );
                                mp_data.insert(
                                    "monitorId".to_string(),
                                    Value::String(monitor_id.clone()),
                                );
                                mp_data
                                    .insert("probeId".to_string(), Value::String(probe_id.clone()));
                                mp_data.insert("isEnabled".to_string(), Value::Bool(is_enabled));

                                let mut mp_create = CreateBy::new(mp_data, root_props());
                                mp_create.misc_data_props.insert(
                                    crate::monitor_probe::CREATED_WITH_ITS_MONITOR.to_string(),
                                    Value::Bool(true),
                                );

                                if let Err(err) = ctx
                                    .service
                                    .create_with(monitor_probe_table, mp_create)
                                    .await
                                {
                                    tracing::error!(
                                        project_id = %project_id,
                                        monitor_id = %monitor_id,
                                        probe_id = %probe_id,
                                        error = %err,
                                        "Failed to attach probe in MonitorHooks::on_create_success"
                                    );
                                    on_create.steps_left.leave_unless_refused(&err);
                                }
                            }
                        }
                        Err(err) => {
                            tracing::error!(
                                project_id = %project_id,
                                monitor_id = %monitor_id,
                                error = %err,
                                "Add probes failed in MonitorHooks::on_create_success"
                            );
                            on_create.steps_left.leave_unless_refused(&err);
                        }
                    }
                }
                // Its first status says that they are in.
                if on_create.steps_left.are_any() {
                    return;
                }
            }
        }

        // 2. Link one of an OpenStack cloud's alerts to the ones it waits for.
        let pool = self
            .postgres
            .as_ref()
            .or_else(|| ctx.service.primary_pool());
        if let (Some(pool), Some(monitor_type), Some(steps), Ok(project), Ok(monitor)) = (
            pool,
            extract_str(created.get("monitorType")),
            created.get("monitorSteps"),
            Uuid::try_parse(&project_id),
            Uuid::try_parse(&monitor_id),
        ) {
            let made = (monitor_type.as_str(), steps);
            let linked = link_new_monitor(pool, ctx.service, (project, monitor), made).await;
            if let Err(error) = linked {
                on_create.steps_left.leave_unless_refused(&error);
            }
        }

        // 3. Write the initial MonitorStatusTimeline row matching Node's MonitorService.onCreateSuccess.
        let first_status = first_status_to_write(ctx, on_create, created, &monitor_id).await;
        if let Some(status_id) = first_status {
            if let Some(timeline_table) = find_table("MonitorStatusTimeline") {
                let starts_at = first_status_starts_at(created)
                    .unwrap_or_else(|| Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true));
                let mut tl_data = PgRow::new();
                tl_data.insert("projectId".to_string(), Value::String(project_id.clone()));
                tl_data.insert("monitorId".to_string(), Value::String(monitor_id.clone()));
                tl_data.insert("monitorStatusId".to_string(), Value::String(status_id));
                tl_data.insert("startsAt".to_string(), Value::String(starts_at));
                tl_data.insert("isOwnerNotified".to_string(), Value::Bool(true));
                tl_data.insert(
                    "rootCause".to_string(),
                    Value::String(
                        "This status was created when the monitor was created.".to_string(),
                    ),
                );
                if let Some(user_id) = on_create.create_by.props.user_id.clone().or_else(|| {
                    created
                        .get("createdByUserId")
                        .and_then(ou_db_pg::relation_id::read)
                }) {
                    tl_data.insert("createdByUserId".to_string(), Value::String(user_id));
                }
                // Written by OneUptime, for the person who created the monitor, through the
                // status timeline's hooks, as Node's `changeMonitorStatus` wrote it: its follow-up
                // job files "Changed Monitor … State to …" right under "Monitor Created" in its
                // feed, and posts it right after it in its channels.
                let mut as_oneuptime = root_props();
                as_oneuptime
                    .user_id
                    .clone_from(&on_create.create_by.props.user_id);
                if let Err(err) = ctx
                    .service
                    .create_with(timeline_table, CreateBy::new(tl_data, as_oneuptime))
                    .await
                {
                    tracing::error!(
                        project_id = %project_id,
                        monitor_id = %monitor_id,
                        error = %err,
                        "Initial MonitorStatusTimeline insert failed in MonitorHooks::on_create_success"
                    );
                    on_create.steps_left.leave_unless_refused(&err);
                }
            }
        }

        // 4. Attach owners picked on the create form (`miscDataProps.ownerUsers` / `ownerTeams`).
        attach_picked_owners(
            ctx,
            &project_id,
            &monitor_id,
            MONITOR_OWNER_PICKS,
            &on_create.create_by.misc_data_props,
            &on_create.steps_left,
        )
        .await;
    }
}

/// The project of a new monitor, and its id.
fn project_and_id(on_create: &OnCreate, created: &PgRow) -> Option<(String, String)> {
    Some((
        project_id_of(created, &on_create.create_by.props)?,
        created.get("_id").and_then(relation_id::read)?,
    ))
}

/// The template a write links a monitor to; none when it links it to none, or says nothing.
fn written_template(data: &PgRow) -> Result<Option<String>, DbError> {
    relation_id::read_consistent(data, MONITOR_TEMPLATE_RELATION_KEYS, "Monitor Template")
}

/// Completes the steps an update gives the monitors it matches (`MonitorService.onBeforeUpdate`).
async fn complete_written_steps(
    ctx: HookContext<'_>,
    update_by: &mut UpdateBy,
    matched: &[PgRow],
) -> Result<(), DbError> {
    let written_type = extract_str(update_by.data.get("monitorType"));
    let writes_template = is_written(&update_by.data, MONITOR_TEMPLATE_RELATION_KEYS);
    let written_template = written_template(&update_by.data)?;
    let Some(steps) = written_steps(&mut update_by.data) else {
        return Ok(());
    };
    let project_id = only_one(matched.iter().filter_map(project_of));
    let monitor_type = only_one(matched.iter().filter_map(|monitor| {
        let stored = || extract_str(monitor.get("monitorType"));
        written_type.clone().or_else(stored)
    }));
    let written_for = WrittenFor {
        project_id: project_id.as_deref(),
        monitor_type: monitor_type.as_deref(),
        stored: stored_steps_of_one(matched),
    };
    complete_steps(ctx.service, steps, written_for).await?;
    for monitor in matched {
        let template_id = if writes_template {
            written_template.clone()
        } else {
            monitor.get("monitorTemplateId").and_then(relation_id::read)
        };
        let stored = monitor.get("monitorSteps");
        hold_active_hours_of_monitor(ctx.service, steps, stored, template_id.as_deref()).await?;
    }
    Ok(())
}

/// What a deleted monitor's channels hear before those its rules archive are archived
/// (`MonitorService.onBeforeDelete`).
pub const MONITOR_DELETED_IN_ITS_CHANNELS: &str =
    "🗑️ This monitor is deleted. The channel is being archived.";

/// The status a new monitor of the project starts in: the first operational one of its list.
pub(crate) async fn find_default_operational_status_id(
    service: &PgService,
    project_id: &str,
) -> Result<Option<String>, DbError> {
    let Some(status_table) = find_table("MonitorStatus") else {
        return Ok(None);
    };
    let mut query = Map::new();
    query.insert(
        "projectId".to_string(),
        Value::String(project_id.to_string()),
    );
    query.insert("isOperationalState".to_string(), Value::Bool(true));
    let mut select = Map::new();
    select.insert("_id".to_string(), Value::Bool(true));
    let sort = Map::from_iter([("priority".to_string(), json!("ASC"))]);
    let found = service
        .find_by(
            status_table,
            query,
            Some(&select),
            Some(&sort),
            0,
            1,
            &root_props(),
            false,
        )
        .await?;
    Ok(found
        .rows
        .into_iter()
        .next()
        .and_then(|row| row.get("_id").and_then(ou_db_pg::relation_id::read)))
}

/// The probes a new monitor is checked from, by their ids in its create's `miscDataProps`.
/// Without the list it is checked from the ones every new monitor starts with.
pub(super) const PROBES: &str = "probes";

/// The probes a new monitor is given switched off, by their ids in its create's `miscDataProps`:
/// a copy of a monitor has each of the original's probes on or off as there. One that is in
/// [`PROBES`] too is on.
pub(super) const PROBES_TURNED_OFF: &str = "probesTurnedOff";

/// Extracts explicit probe IDs from `create_by.misc_data_props[list]`
/// (`MonitorService.getSelectedProbeIdsFromMiscDataProps`).
///
/// Returns `None` when `list` is absent or not a JSON array (fall back to
/// project/global defaults), and `Some(vec)` (including `Some(vec![])`) when an
/// explicit selection array was passed.
pub(super) fn probe_ids_from_misc_data(
    misc_data_props: &Map<String, Value>,
    list: &str,
) -> Option<Vec<String>> {
    let Value::Array(raw_ids) = misc_data_props.get(list)? else {
        return None;
    };
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for item in raw_ids {
        let extracted = ou_db_pg::relation_id::read(item).or_else(|| {
            item.as_object()
                .and_then(|obj| obj.get("value"))
                .and_then(Value::as_str)
                .map(ToString::to_string)
        });
        let Some(id) = extracted else {
            continue;
        };
        let trimmed = id.trim();
        if trimmed.is_empty() {
            continue;
        }
        if seen.insert(trimmed.to_ascii_lowercase()) {
            out.push(trimmed.to_string());
        }
    }
    Some(out)
}

/// Returns `true` for a global probe that is disconnected (`"disconnected"` in
/// Postgres, matching `ProbeConnectionStatus.Disconnected`) and whose `lastAlive`
/// is older than 24 hours (`MonitorProbeSelectionUtil.isGoneGlobalProbe`).
pub fn is_gone_global_probe(row: &PgRow, now: DateTime<Utc>) -> bool {
    if !row
        .get("connectionStatus")
        .and_then(Value::as_str)
        .is_some_and(|s| s.eq_ignore_ascii_case("disconnected"))
    {
        return false;
    }
    let Some(last_alive) = parse_timestamp(row.get("lastAlive")) else {
        return false;
    };
    now.signed_duration_since(last_alive) > ChronoDuration::hours(24)
}

/// The probes a new monitor is given: those its create names ([`PROBES`],
/// [`PROBES_TURNED_OFF`]), of which the project may use each, or the ones every new monitor starts
/// with.
pub(super) async fn probes_for_new_monitor(
    ctx: HookContext<'_>,
    project_id: &str,
    misc_data_props: &Map<String, Value>,
) -> Result<Vec<ProbeOfNewMonitor>, DbError> {
    let picked = probe_ids_from_misc_data(misc_data_props, PROBES);
    let on = resolve_probe_ids_for_new_monitor(ctx, project_id, picked).await?;
    let turned_off = probe_ids_from_misc_data(misc_data_props, PROBES_TURNED_OFF);
    let turned_off = turned_off.unwrap_or_default();
    let mut off = resolve_probe_ids_for_new_monitor(ctx, project_id, Some(turned_off)).await?;
    off.retain(|id| !on.iter().any(|on| on.eq_ignore_ascii_case(id)));

    let given = |ids: Vec<String>, is_enabled| {
        let probe = move |probe_id| ProbeOfNewMonitor {
            probe_id,
            is_enabled,
        };
        ids.into_iter().map(probe)
    };
    Ok(given(on, true).chain(given(off, false)).collect())
}

async fn resolve_probe_ids_for_new_monitor(
    ctx: HookContext<'_>,
    project_id: &str,
    selected_probe_ids: Option<Vec<String>>,
) -> Result<Vec<String>, DbError> {
    let Some(probe_table) = find_table("Probe") else {
        return Ok(Vec::new());
    };
    let no_hooks = InteractionProps::root_no_hooks();

    if let Some(selected) = selected_probe_ids {
        if selected.is_empty() {
            return Ok(Vec::new());
        }
        let valid_uuids: Vec<String> = selected
            .iter()
            .filter(|id| Uuid::parse_str(id).is_ok())
            .cloned()
            .collect();
        if valid_uuids.is_empty() {
            return Ok(Vec::new());
        }
        let mut query = Map::new();
        query.insert(
            "_id".to_string(),
            json!({ "_type": "Includes", "value": valid_uuids }),
        );
        let mut select = Map::new();
        select.insert("_id".to_string(), Value::Bool(true));
        select.insert("isGlobalProbe".to_string(), Value::Bool(true));
        select.insert("projectId".to_string(), Value::Bool(true));

        let rows = ctx
            .service
            .find_by(
                probe_table,
                query,
                Some(&select),
                None,
                0,
                LIMIT_PER_PROJECT,
                &no_hooks,
                false,
            )
            .await?
            .rows;

        let mut allowed = HashSet::new();
        for row in rows {
            let Some(id) = row.get("_id").and_then(ou_db_pg::relation_id::read) else {
                continue;
            };
            let is_global = row
                .get("isGlobalProbe")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            // One that has a project is that project's own, whatever it is marked as.
            let is_allowed = row
                .get("projectId")
                .and_then(ou_db_pg::relation_id::read)
                .map_or(is_global, |pid| pid.eq_ignore_ascii_case(project_id));
            if is_allowed {
                allowed.insert(id.to_ascii_lowercase());
            }
        }

        return Ok(selected
            .into_iter()
            .filter(|id| allowed.contains(&id.to_ascii_lowercase()))
            .collect());
    }

    let skip_global = if let Some(project_table) = find_table("Project") {
        let mut pq = Map::new();
        pq.insert("_id".to_string(), Value::String(project_id.to_string()));
        let mut psel = Map::new();
        psel.insert("_id".to_string(), Value::Bool(true));
        psel.insert(
            "doNotAddGlobalProbesByDefaultOnNewMonitors".to_string(),
            Value::Bool(true),
        );
        ctx.service
            .find_by(project_table, pq, Some(&psel), None, 0, 1, &no_hooks, false)
            .await?
            .rows
            .first()
            .and_then(|row| row.get("doNotAddGlobalProbesByDefaultOnNewMonitors"))
            .and_then(Value::as_bool)
            .unwrap_or(false)
    } else {
        false
    };

    let mut probe_ids = Vec::new();
    let mut seen = HashSet::new();

    if !skip_global {
        let mut gq = Map::new();
        gq.insert("isGlobalProbe".to_string(), Value::Bool(true));
        gq.insert("projectId".to_string(), json!({ "_type": "IsNull" }));
        gq.insert(
            "shouldAutoEnableProbeOnNewMonitors".to_string(),
            Value::Bool(true),
        );
        let mut gsel = Map::new();
        gsel.insert("_id".to_string(), Value::Bool(true));
        gsel.insert("connectionStatus".to_string(), Value::Bool(true));
        gsel.insert("lastAlive".to_string(), Value::Bool(true));

        let global_rows = ctx
            .service
            .find_by(
                probe_table,
                gq,
                Some(&gsel),
                None,
                0,
                LIMIT_PER_PROJECT,
                &no_hooks,
                false,
            )
            .await?
            .rows;
        let now = Utc::now();
        for row in global_rows {
            if is_gone_global_probe(&row, now) {
                continue;
            }
            if let Some(id) = row.get("_id").and_then(ou_db_pg::relation_id::read) {
                if seen.insert(id.to_ascii_lowercase()) {
                    probe_ids.push(id);
                }
            }
        }
    }

    let mut pq = Map::new();
    pq.insert(
        "shouldAutoEnableProbeOnNewMonitors".to_string(),
        Value::Bool(true),
    );
    pq.insert(
        "projectId".to_string(),
        Value::String(project_id.to_string()),
    );
    let mut psel = Map::new();
    psel.insert("_id".to_string(), Value::Bool(true));

    let project_rows = ctx
        .service
        .find_by(
            probe_table,
            pq,
            Some(&psel),
            None,
            0,
            LIMIT_PER_PROJECT,
            &no_hooks,
            false,
        )
        .await?
        .rows;
    for row in project_rows {
        if let Some(id) = row.get("_id").and_then(ou_db_pg::relation_id::read) {
            if seen.insert(id.to_ascii_lowercase()) {
                probe_ids.push(id);
            }
        }
    }

    Ok(probe_ids)
}

#[async_trait]
impl ModelHooks for MonitorHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let Some(monitor_type) = extract_str(create_by.data.get("monitorType")) else {
            return Err(DbError::BadData(
                "Monitor type required to create monitor.".to_string(),
            ));
        };
        check_monitor_type(create_by.data.get("monitorType"))?;

        let Some(project_id) = project_id_of(&create_by.data, &create_by.props) else {
            return Err(DbError::BadData(
                "ProjectId required to create monitor.".to_string(),
            ));
        };

        check_create(ctx.service, &mut create_by).await?;

        if create_by.data.contains_key("monitoringInterval") {
            let normalized = validate_and_normalize_monitoring_interval(
                create_by.data.get("monitoringInterval"),
            )?;
            create_by
                .data
                .insert("monitoringInterval".to_string(), normalized);
        }

        if monitor_type == "Server" && is_missing_str(create_by.data.get("serverMonitorSecretKey"))
        {
            create_by.data.insert(
                "serverMonitorSecretKey".to_string(),
                Value::String(Uuid::new_v4().to_string()),
            );
        }
        if monitor_type == "Incoming Request"
            && is_missing_str(create_by.data.get(INCOMING_REQUEST_KEY))
        {
            create_by.data.insert(
                INCOMING_REQUEST_KEY.to_string(),
                Value::String(Uuid::new_v4().to_string()),
            );
        }
        if monitor_type == "Incoming Email"
            && is_missing_str(create_by.data.get("incomingEmailSecretKey"))
        {
            create_by.data.insert(
                "incomingEmailSecretKey".to_string(),
                Value::String(Uuid::new_v4().to_string()),
            );
        }

        let operational_status_id = find_default_operational_status_id(ctx.service, &project_id)
            .await?
            .ok_or_else(|| {
                DbError::BadData(
                    "This project has no monitor status marked as operational, so a new monitor has no status to start in. Add one under Monitors > Settings > Monitor Status, then create the monitor again.".to_string(),
                )
            })?;

        create_by.data.insert(
            "currentMonitorStatusId".to_string(),
            Value::String(operational_status_id.clone()),
        );
        create_by.data.remove("currentMonitorStatus");

        // Leave omitted or explicit `null` `monitorSteps` unset rather than
        // synthesizing default steps on create: API callers (including
        // Terraform's `MonitorStepsSchemaAttribute`, which documents that the
        // server adds no steps of its own) may create a non-Manual monitor
        // first and add its steps/criteria later via update or the Dashboard.
        let template_id = written_template(&create_by.data)?;
        if let Some(steps) = written_steps(&mut create_by.data) {
            let written_for = WrittenFor {
                project_id: Some(&project_id),
                monitor_type: Some(&monitor_type),
                stored: None,
            };
            complete_steps(ctx.service, steps, written_for).await?;
            hold_active_hours_of_monitor(ctx.service, steps, None, template_id.as_deref()).await?;
        }

        // Manual monitors are measured immediately upon creation (`MonitorFirstMeasured`).
        if monitor_type == "Manual"
            && create_by
                .data
                .get("firstMeasuredAt")
                .is_none_or(Value::is_null)
        {
            create_by.data.insert(
                "firstMeasuredAt".to_string(),
                Value::String(Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)),
            );
        }

        check_owners_picked_on_create(
            ctx,
            MONITOR_OWNER_PICKS,
            &create_by.data,
            &create_by.misc_data_props,
            &create_by.props,
        )
        .await?;

        Ok(OnCreate::new(create_by))
    }

    /// The monitor's probes and its follow-up job go with it, in one transaction.
    async fn on_create_permitted(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
    ) -> Result<(), DbError> {
        let is_root = on_create.create_by.props.is_root;
        stamp_create_provenance_and_tie_source(&mut on_create.create_by.data, is_root)?;
        write_with_monitor(ctx, on_create).await
    }

    /// The rest of the create. In one that goes on after its server stopped, or after a step of it
    /// failed, each step does what is left of it.
    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        let Some((project_id, monitor_id)) = project_and_id(on_create, &created) else {
            return Ok(created);
        };

        // First, as a request can come from now on: one without the secret that the project
        // requires is refused at once, not taken and then dropped by the worker.
        let key = incoming_request_key_of(&created);
        self.tell_endpoint(key.as_deref(), &[]).await;

        // What the create says of the monitor - its owners - waits for its "Monitor Created"
        // message in its channels, which its follow-up job opens once the create is done
        // (`WorkspaceCreatedMessageFirst.hold`, `handleWorkspaceOperationsAsync`).
        let record = WorkspaceRecord::new(&project_id, WorkspaceEventType::Monitor, &monitor_id);
        on_create.carry_forward = CarryForward::new(record_follow_up::StepsDone {
            kept: record_follow_up::keep(self.postgres.as_ref(), &record),
            is_quiet: is_quiet(on_create),
        });
        announce_probes(ctx, on_create).await;
        self.after_create(ctx, on_create, &created, (&project_id, &monitor_id))
            .await;
        // Its project's label rules, then its owner rules, once the owners its form picked are
        // in and before it is announced: "Monitor Created" names the labels they add, its
        // notification rules match on them, and the owners they add wait for it.
        self.apply_label_and_owner_rules(ctx, on_create, &project_id, &monitor_id)
            .await;
        // Whether a probe checks it, now that its probes are in: its owners hear when none does.
        if let Ok(monitor) = Uuid::parse_str(&monitor_id) {
            crate::monitor_probe::refresh_probe_flags(ctx.service, &[monitor]).await;
        }
        // Its "Monitor Created" entry, filed when it was created, in Node's words: its name,
        // description, status, type and labels. Its channels hear it from the follow-up job.
        let is_written = match &on_create.resumed {
            // With a step left to do, the job writes it: the labels its rules add are in then.
            None => Ok(on_create.steps_left.are_any()),
            Some(_) => self.feeds.has_created_entry(ctx.service, &record).await,
        };
        let is_written = on_create.steps_left.or_left(
            is_written,
            true,
            "Whether a new monitor's feed says that it was created could not be read",
        );
        if !is_written {
            self.feeds
                .write_created(ctx.service, &record, &on_create.create_by.props)
                .await;
        }
        // Last, with its first status, labels and owners in: a probe that is disconnected takes
        // it offline, and may open an incident.
        let pool = self
            .postgres
            .as_ref()
            .or_else(|| ctx.service.primary_pool());
        if let (Some(pool), Ok(monitor)) = (pool, Uuid::parse_str(&monitor_id)) {
            judge_now(pool, &[monitor]).await;
        }
        Ok(created)
    }

    async fn after_create_owners(
        &self,
        _ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: &PgRow,
    ) {
        if let Some((project_id, monitor_id)) = project_and_id(on_create, created) {
            let record = WorkspaceRecord::new(project_id, WorkspaceEventType::Monitor, monitor_id);
            record_follow_up::let_go_when_done(self.postgres.as_ref(), &record, on_create).await;
        }
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if update_by.data.contains_key("monitoringInterval") {
            let normalized = validate_and_normalize_monitoring_interval(
                update_by.data.get("monitoringInterval"),
            )?;
            update_by
                .data
                .insert("monitoringInterval".to_string(), normalized);
            update_by.writes.push(Arc::new(NextCheck));
        }

        if update_by.data.contains_key(KEEPS_CONTENT) {
            update_by.writes.push(Arc::new(ReadersCopy));
        }

        let inbound_domain = self.inbound_email_domain.as_deref();
        check_custom_local_part(ctx, &mut update_by, inbound_domain).await?;

        read_written_steps(&mut update_by.data)?;
        let writes_steps = update_by
            .data
            .get("monitorSteps")
            .is_some_and(|v| !v.is_null());
        let judges_steps = judges_update(&update_by.data);
        // A monitor's "Monitor Updated" entry is written for an update a project's member or key
        // makes: OneUptime's own updates write none (`MonitorService.onUpdateSuccess`).
        let told = update_by
            .props
            .tenant_id
            .as_ref()
            .and_then(|_| select_to_tell(WorkspaceEventType::Monitor, &update_by.data));
        let tells = told.is_some();
        let writes_key = update_by.data.contains_key(INCOMING_REQUEST_KEY);
        if !judges_steps && !tells && !writes_key {
            return Ok(OnUpdate::new(update_by));
        }
        let mut select = told.unwrap_or_default();
        select.insert("_id".to_string(), Value::Bool(true));
        select.insert("projectId".to_string(), Value::Bool(true));
        if judges_steps {
            for column in JUDGED_COLUMNS.into_iter().chain(["monitorTemplateId"]) {
                select.insert(column.to_string(), Value::Bool(true));
            }
        }
        if writes_key {
            select.insert(INCOMING_REQUEST_KEY.to_string(), Value::Bool(true));
        }
        let mut matched = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
            .await?;
        let earlier_keys = take_incoming_request_keys(&mut matched);
        check_update(ctx.service, &update_by, &matched).await?;
        if writes_steps {
            complete_written_steps(ctx, &mut update_by, &matched).await?;
        }
        let mut carry = UpdatedMonitorsCarry {
            owed: None,
            earlier_keys,
        };
        if tells {
            let (written, props) = (&update_by.data, &update_by.props);
            let owed = OwedLines::of_edits(WorkspaceEventType::Monitor, written, &matched, props)
                .queue_with(&mut update_by);
            carry.owed = Some(owed);
        }
        let carry_forward = CarryForward::new(carry);
        Ok(OnUpdate::with_carry_forward(update_by, carry_forward))
    }

    async fn on_update_permitted(
        &self,
        ctx: HookContext<'_>,
        update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        apply_update_provenance_and_tie_source(ctx, update_by).await
    }

    /// The channels of the monitors a delete removes are told so, and archived where their rules
    /// say: a monitor that posts to no channel is not read again for them.
    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let mut select = Map::new();
        for column in [
            "_id",
            "projectId",
            "postUpdatesToWorkspaceChannels",
            INCOMING_REQUEST_KEY,
        ] {
            select.insert(column.to_string(), Value::Bool(true));
        }
        let mut monitors = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &select)
            .await?;
        let keys = take_incoming_request_keys(&mut monitors);
        let monitor_ids: Vec<String> = monitors
            .iter()
            .filter_map(|monitor| monitor.get("_id").and_then(ou_db_pg::relation_id::read))
            .collect();

        // Delete StatusPageResource rows referencing these monitors before deleting the monitors.
        delete_status_page_resources_of_monitors(ctx, &monitor_ids).await?;

        for monitor in &monitors {
            let posts_to_channels = monitor
                .get("postUpdatesToWorkspaceChannels")
                .and_then(Value::as_array)
                .is_some_and(|channels| !channels.is_empty());
            let (Some(id), Some(project_id)) = (
                monitor.get("_id").and_then(ou_db_pg::relation_id::read),
                monitor
                    .get("projectId")
                    .and_then(ou_db_pg::relation_id::read),
            ) else {
                continue;
            };
            if posts_to_channels {
                let record = WorkspaceRecord::new(&project_id, WorkspaceEventType::Monitor, &id);
                self.feeds
                    .workspace_messaging
                    .archive_record_channels(&record, MONITOR_DELETED_IN_ITS_CHANNELS)
                    .await;
            }
        }

        // Capture bound NetworkDevice IDs BEFORE delete clears NetworkDevice.monitorId via ON DELETE SET NULL.
        let devices = find_bound_network_device_ids(ctx, &monitor_ids).await;

        Ok(OnDelete::with_carry_forward(
            delete_by,
            CarryForward::new(DeletedMonitorsCarry { devices, keys }),
        ))
    }

    async fn on_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        _deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(carry) = on_delete.carry_forward.take::<DeletedMonitorsCarry>() else {
            return Ok(());
        };
        self.tell_endpoint(None, &carry.keys).await;
        let pool = self
            .postgres
            .as_ref()
            .or_else(|| ctx.service.primary_pool());
        // A device whose monitor is gone has no status until it is given another.
        if let (Some(pool), false) = (pool, carry.devices.is_empty()) {
            let restamped =
                restamp_monitor_backed_devices(pool, MonitorBacked::Devices(&carry.devices)).await;
            if let Err(error) = restamped {
                tracing::error!(
                    error = %error,
                    "The network devices of deleted monitors keep the status those had"
                );
            }
        }
        Ok(())
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        if updated_ids.is_empty() {
            return Ok(());
        }

        let pool = self
            .postgres
            .as_ref()
            .or_else(|| ctx.service.primary_pool());
        let data = &on_update.update_by.data;
        let carry = on_update.carry_forward.take::<UpdatedMonitorsCarry>();
        let UpdatedMonitorsCarry { owed, earlier_keys } = carry.unwrap_or_default();

        // The ingest endpoint decides on the next request by the key the monitor has now.
        let key = incoming_request_key_of(data);
        self.tell_endpoint(key.as_deref(), &earlier_keys).await;

        // 1. If a pause flag was set to false, make all MonitorProbes due now.
        let lifted_pause = lifts_a_pause(data);
        if lifted_pause {
            make_due_now_for_monitors(pool, self.cache.as_deref(), updated_ids).await;
        }

        // 2. A new interval moved the next check of each monitor with it.
        let has_interval = data
            .get("monitoringInterval")
            .and_then(Value::as_str)
            .is_some_and(|interval| !interval.trim().is_empty());
        if has_interval {
            tell_probes_of_next_checks(pool, self.cache.as_deref(), updated_ids).await;
        }

        // 3. If monitorSteps was written, prune stale entries from MonitorProbe.lastMonitoringLog,
        // schedule probes to re-check the updated steps immediately, and have a Probe Status
        // monitor judged on the probes it names now.
        if let Some(steps) = data.get("monitorSteps").filter(|v| !v.is_null()) {
            let valid_step_ids = extract_monitor_step_ids(steps);
            for mid in updated_ids {
                prune_stale_last_monitoring_log_entries(ctx, &mid.to_string(), &valid_step_ids)
                    .await;
            }
            if !lifted_pause {
                make_due_now_for_monitors(pool, self.cache.as_deref(), updated_ids).await;
            }
            if let Some(pool) = pool {
                judge_now(pool, updated_ids).await;
            }
        }

        // 4. Write "Monitor Updated" feed entries when carried forward.
        if let Some(owed) = owed {
            for id in updated_ids {
                owed.tell(ctx.service, &self.feeds, &id.to_string()).await;
            }
        }
        Ok(())
    }
}

/// The column with the key that the address of an Incoming Request monitor ends with.
const INCOMING_REQUEST_KEY: &str = "incomingRequestSecretKey";

/// The key in `row`, a monitor's as it is stored or what a write says of it.
fn incoming_request_key_of(row: &PgRow) -> Option<String> {
    ou_db_pg::relation_id::read(row.get(INCOMING_REQUEST_KEY)?)
}

/// Takes the keys out of `monitors`, the rows that a write is about to change. What else is told of
/// the write goes by the rest of them: the job of an edit's entry is stored with the columns that
/// the edit writes, as they were before, and a key is stored nowhere but with its monitor.
fn take_incoming_request_keys(monitors: &mut [PgRow]) -> Vec<String> {
    let mut keys = Vec::new();
    for monitor in monitors {
        keys.extend(incoming_request_key_of(monitor));
        monitor.remove(INCOMING_REQUEST_KEY);
    }
    keys
}

/// What an update of monitors is followed by.
#[derive(Default)]
struct UpdatedMonitorsCarry {
    /// The "Monitor Updated" entries it owes.
    owed: Option<Arc<OwedLines>>,
    /// The Incoming Request keys that the monitors had, where it writes one.
    earlier_keys: Vec<String>,
}

/// What a delete of monitors is followed by.
struct DeletedMonitorsCarry {
    /// The network devices that were bound to them.
    devices: Vec<Uuid>,
    /// Their Incoming Request keys.
    keys: Vec<String>,
}

// ============================================================================
// ScheduledMaintenanceHooks
// ============================================================================

/// What the event says of its notification when subscribers are not to hear that it was created.
const SUBSCRIBERS_NOT_TOLD_OF_MAINTENANCE_MESSAGE: &str =
    "Notifications skipped as subscribers are not to be notified for this scheduled maintenance.";

/// `ScheduledMaintenance` hooks (`ScheduledMaintenanceService.onBeforeCreate`):
/// - Stamps the project's scheduled state onto `currentScheduledMaintenanceStateId`.
/// - Atomically increments `Project.scheduledMaintenanceCounter` and populates
///   `scheduledMaintenanceNumber` and `scheduledMaintenanceNumberWithPrefix`.
/// - Sets `subscriberNotificationStatusOnEventScheduled = "Skipped"`, and why, when
///   `shouldStatusPageSubscribersBeNotifiedOnEventCreated` is explicitly `false`.
#[derive(Debug, Clone, Default)]
pub struct ScheduledMaintenanceHooks {
    pub(super) postgres: Option<PgPool>,
}

impl ScheduledMaintenanceHooks {
    /// Builds `ScheduledMaintenanceHooks` backed by `postgres` for atomic counter increments.
    pub fn new(postgres: Option<PgPool>) -> Self {
        Self { postgres }
    }
}

pub(super) fn format_number_with_prefix(prefix: Option<&str>, number: i64) -> String {
    match prefix.map(str::trim).filter(|s| !s.is_empty()) {
        Some(p) => format!("{p}{number}"),
        None => format!("#{number}"),
    }
}

#[async_trait]
impl ModelHooks for ScheduledMaintenanceHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let Some(project_id) = project_id_of(&create_by.data, &create_by.props) else {
            return Err(DbError::BadData(
                "ProjectId required to create scheduled maintenance event.".to_string(),
            ));
        };

        let Some(state_table) = find_table("ScheduledMaintenanceState") else {
            return Err(DbError::Database(
                "No table is named ScheduledMaintenanceState.".to_string(),
            ));
        };

        let mut query = Map::new();
        query.insert("projectId".to_string(), Value::String(project_id.clone()));
        query.insert("isScheduledState".to_string(), Value::Bool(true));
        let mut select = Map::new();
        select.insert("_id".to_string(), Value::Bool(true));
        let sort = Map::from_iter([("order".to_string(), json!("ASC"))]);
        let state_id = ctx
            .service
            .find_by(
                state_table,
                query,
                Some(&select),
                Some(&sort),
                0,
                1,
                &root_props(),
                false,
            )
            .await?
            .rows
            .into_iter()
            .next()
            .and_then(|row| row.get("_id").and_then(ou_db_pg::relation_id::read))
            .ok_or_else(|| {
                DbError::BadData(
                    "This project has no scheduled state, so a new maintenance event has no state to start in. See Scheduled Maintenance > Settings > Maintenance State.".to_string(),
                )
            })?;

        create_by.data.insert(
            "currentScheduledMaintenanceStateId".to_string(),
            Value::String(state_id),
        );
        create_by.data.remove("currentScheduledMaintenanceState");

        // Atomically take next scheduled maintenance number.
        let (counter, prefix) =
            if let (Some(pool), Ok(pid)) = (self.postgres.as_ref(), Uuid::parse_str(&project_id)) {
                let row: Option<(i32, Option<String>)> = sqlx::query_as(
                    r#"UPDATE "Project"
                   SET "scheduledMaintenanceCounter" = GREATEST(
                       COALESCE("scheduledMaintenanceCounter", 0) + 1,
                       COALESCE("scheduledMaintenanceNumbersStartAt", 0)
                   )
                   WHERE "_id" = $1 AND "deletedAt" IS NULL
                   RETURNING "scheduledMaintenanceCounter", "scheduledMaintenanceNumberPrefix""#,
                )
                .bind(pid)
                .fetch_optional(pool)
                .await
                .map_err(|e| DbError::Database(e.to_string()))?;
                match row {
                    Some((c, p)) => (i64::from(c), p),
                    None => (1, None),
                }
            } else {
                (1, None)
            };

        create_by
            .data
            .insert("scheduledMaintenanceNumber".to_string(), json!(counter));
        create_by.data.insert(
            "scheduledMaintenanceNumberWithPrefix".to_string(),
            Value::String(format_number_with_prefix(prefix.as_deref(), counter)),
        );

        Ok(OnCreate::new(create_by))
    }

    async fn on_create_permitted(
        &self,
        _ctx: HookContext<'_>,
        on_create: &mut OnCreate,
    ) -> Result<(), DbError> {
        let is_root = on_create.create_by.props.is_root;
        let data = &mut on_create.create_by.data;
        if data.get("shouldStatusPageSubscribersBeNotifiedOnEventCreated")
            == Some(&Value::Bool(false))
        {
            data.insert(
                "subscriberNotificationStatusOnEventScheduled".to_string(),
                json!("Skipped"),
            );
            data.insert(
                "subscriberNotificationStatusMessage".to_string(),
                json!(SUBSCRIBERS_NOT_TOLD_OF_MAINTENANCE_MESSAGE),
            );
        }
        stamp_create_provenance_and_tie_source(data, is_root)
    }

    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        let Some(timeline_table) = find_table("ScheduledMaintenanceStateTimeline") else {
            return Ok(created);
        };
        let Some(project_id) = created
            .get("projectId")
            .and_then(ou_db_pg::relation_id::read)
            .or_else(|| on_create.create_by.props.normalized_tenant_id())
        else {
            return Ok(created);
        };
        let Some(sm_id) = created.get("_id").and_then(ou_db_pg::relation_id::read) else {
            return Ok(created);
        };
        let Some(state_id) = created
            .get("currentScheduledMaintenanceStateId")
            .and_then(ou_db_pg::relation_id::read)
        else {
            return Ok(created);
        };
        if on_create.resumed.is_some() {
            let of_event =
                Map::from_iter([("scheduledMaintenanceId".to_string(), json!(sm_id.clone()))]);
            let states = ctx
                .service
                .count_by(timeline_table, of_event, Some(1), &root_props(), false)
                .await;
            let has_state = on_create.steps_left.or_left(
                states.map(|states| states.count > 0),
                true,
                "Whether a new scheduled maintenance has a state could not be read",
            );
            if has_state {
                return Ok(created);
            }
        }

        // The switch as the created event holds it: its column's default when the create did not
        // write it, as Node reads the row the database returns. The first state row is always
        // `Skipped` with the exact reason rather than claiming `"Success"` ("Notifications Sent")
        // when nothing was sent for the timeline row itself (#21654).
        let notify = created
            .get("shouldStatusPageSubscribersBeNotifiedOnEventCreated")
            .is_none_or(|switch| !js::is_falsy(Some(switch)));
        let status_message = if notify {
            "Notification already sent when the scheduled maintenance was created. So, maintenance event state change notification is skipped."
        } else {
            "Notifications skipped as subscribers are not to be notified for this scheduled maintenance state change."
        };

        let mut timeline_data = PgRow::new();
        timeline_data.insert("projectId".to_string(), Value::String(project_id.clone()));
        timeline_data.insert(
            "scheduledMaintenanceId".to_string(),
            Value::String(sm_id.clone()),
        );
        timeline_data.insert(
            "scheduledMaintenanceStateId".to_string(),
            Value::String(state_id),
        );
        timeline_data.insert("isOwnerNotified".to_string(), Value::Bool(true));
        timeline_data.insert(
            "shouldStatusPageSubscribersBeNotified".to_string(),
            Value::Bool(notify),
        );
        timeline_data.insert(
            "subscriberNotificationStatus".to_string(),
            Value::String("Skipped".to_string()),
        );
        timeline_data.insert(
            "subscriberNotificationStatusMessage".to_string(),
            Value::String(status_message.to_string()),
        );
        timeline_data.insert(
            "startsAt".to_string(),
            Value::String(Utc::now().to_rfc3339()),
        );

        if let Err(err) = ctx
            .service
            .create(timeline_table, timeline_data, &root_props(), Vec::new())
            .await
        {
            tracing::error!(
                project_id = %project_id,
                scheduled_maintenance_id = %sm_id,
                error = %err,
                "Create scheduled maintenance state timeline failed in ScheduledMaintenanceHooks::on_create_success"
            );
            on_create.steps_left.leave();
        }

        Ok(created)
    }
}
