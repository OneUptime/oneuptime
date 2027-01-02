//! Making a cloud's status page, the private page of one of its projects, and what backs them
//! (Node's `Server/Utils/OpenStack/OpenStackStatusPages.ts`): ordinary pages, monitors, monitor
//! groups and objectives, made with the rights of whoever asked, so each stays editable where
//! it always is.
//!
//! Nothing is made that the person asking has not been shown: a make holds the plan's key, and
//! is refused when the plan has changed since.

use super::openstack_notices::OpenStackNoticeActionCtx;
use super::*;
use futures::TryStreamExt;
use ou_cache::redis_semaphore::{LockRequest, Semaphore};
use ou_db_pg::unique_constraints::NUMBERS_TAKEN_NAME_KEY;
use ou_db_pg::{extract_uuid, CreateBy, PgService};
use ou_model_hooks::js;
use ou_model_hooks::monitor_fingerprint::{monitor_steps, step_fingerprint};
use ou_openstack::status_page_plan::{
    in_region, project_page_plan, status_page_plan, CloudRegion, ExistingMonitor, PlannedGroup,
    PlannedMonitor, PlannedRow, ProjectHolding, ProjectPagePlan, StatusPagePlan,
    PROJECT_PAGE_KINDS,
};
use serde::Deserialize;
use std::future::Future;
use std::sync::LazyLock;
use std::time::Duration;

const CLOUD_HAS_CHANGED: &str =
    "This cloud has changed since you looked. Look at what this would make again.";
const NO_SERVICES_SEEN: &str =
    "OneUptime sees none of this cloud's services yet, so there is nothing to put on a page.";
const DEFAULTS_MISSING: &str =
    "This project is missing a monitor status or a severity to make monitors with.";
const PROJECT_NOT_IN_CLOUD: &str = "OneUptime does not see this project in the cloud.";
const PROJECT_HAS_A_PAGE: &str = "This project already has its own page.";
const MAKE_IS_RUNNING: &str =
    "OneUptime is still making something else for this cloud. Try again in a minute.";
/// How long a cloud stays locked when the server that makes something for it stops.
const MAKE_LOCK_TIMEOUT: Duration = Duration::from_secs(5 * 60);
/// The most monitors a plan looks through for those it can use.
const MONITORS_READ: usize = 20_000;

/// A check from outside a cloud, without which some templates have nothing to read.
#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Check {
    Api,
    Lifecycle,
}

/// A template behind a cloud's status page, and the monitor the Dashboard's catalog makes of it.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Template {
    template_id: String,
    name: String,
    description: String,
    requires_check: Option<Check>,
    /// Its cloud, statuses and severities are placeholders ([`filled`]).
    monitor_steps: Value,
}

/// `openstack_status_pages.json`, which the catalog's own code writes:
/// `packages/Common/Tests/Types/OpenStack/RustOpenStackStatusPagesGuard.test.ts`.
#[derive(Deserialize)]
struct Catalog {
    templates: Vec<Template>,
}

static CATALOG: LazyLock<Result<Catalog, serde_json::Error>> =
    LazyLock::new(|| serde_json::from_str(include_str!("openstack_status_pages.json")));

fn templates() -> Result<&'static [Template], DomainError> {
    match &*CATALOG {
        Ok(catalog) => Ok(&catalog.templates),
        Err(error) => Err(DomainError::Internal(format!(
            "The monitors behind an OpenStack cloud's status page cannot be read: {error}"
        ))),
    }
}

/// The statuses and severities a monitor is made with.
#[derive(Default)]
struct Defaults {
    online: String,
    offline: String,
    incident_severity: String,
    alert_severity: String,
}

/// A template's steps for a cloud, each id in them a new one.
fn filled(steps: &Value, cloud_name: &str, defaults: &Defaults) -> Value {
    match steps {
        Value::Object(fields) => fields
            .iter()
            .map(|(key, value)| {
                let value = if key == "id" && value.is_string() {
                    json!(Uuid::new_v4().to_string())
                } else {
                    filled(value, cloud_name, defaults)
                };
                (key.clone(), value)
            })
            .collect::<Map<String, Value>>()
            .into(),
        Value::Array(items) => items
            .iter()
            .map(|item| filled(item, cloud_name, defaults))
            .collect::<Vec<Value>>()
            .into(),
        Value::String(text) => text
            .replace("{{online}}", &defaults.online)
            .replace("{{offline}}", &defaults.offline)
            .replace("{{incidentSeverity}}", &defaults.incident_severity)
            .replace("{{alertSeverity}}", &defaults.alert_severity)
            // Last: a cloud may be called anything.
            .replace("{{cloud}}", cloud_name)
            .into(),
        other => other.clone(),
    }
}

/// The step's own fields, inside its envelope.
fn fields_of(step: &mut Value) -> Option<&mut Map<String, Value>> {
    step.get_mut("value")?.as_object_mut()
}

/// The steps of a planned monitor, exactly as Recommendations makes them, for its region alone
/// (`buildMonitor`).
fn steps_for(
    template: &Template,
    plan: &PlannedMonitor,
    cloud_name: &str,
    defaults: &Defaults,
) -> Value {
    let mut steps = filled(&template.monitor_steps, cloud_name, defaults);
    for step in steps
        .pointer_mut("/value/monitorStepsInstanceArray")
        .and_then(Value::as_array_mut)
        .into_iter()
        .flatten()
        .filter_map(fields_of)
    {
        if let (Some(region_name), Some(filters)) = (
            &plan.region_name,
            step.get_mut("openstackMonitor")
                .and_then(|monitor| monitor.get_mut("resourceFilters"))
                .and_then(Value::as_object_mut),
        ) {
            filters.insert("regionName".to_string(), json!(region_name));
        }
        // Another monitor already opens the incident for this failure: this one says which
        // region's row it is.
        if plan.incidents_opened_by.is_some() {
            for criteria in step
                .get_mut("monitorCriteria")
                .and_then(|criteria| criteria.pointer_mut("/value/monitorCriteriaInstanceArray"))
                .and_then(Value::as_array_mut)
                .into_iter()
                .flatten()
                .filter_map(fields_of)
            {
                criteria.insert("createIncidents".to_string(), json!(false));
                criteria.insert("createAlerts".to_string(), json!(false));
            }
        }
    }
    steps
}

/// What tells the monitors of a cloud that were made from its templates.
struct KnownMonitors<'a> {
    cloud_name: &'a str,
    /// What each template's steps watch, and the template.
    templates: Vec<(Vec<String>, &'static Template)>,
}

impl<'a> KnownMonitors<'a> {
    fn of(cloud_name: &'a str, templates: &'static [Template]) -> Self {
        let watched = |template: &'static Template| {
            let steps = filled(&template.monitor_steps, cloud_name, &Defaults::default());
            let watches = monitor_steps(Some(&steps))
                .iter()
                .filter_map(step_fingerprint)
                .collect();
            (watches, template)
        };
        Self {
            cloud_name,
            templates: templates.iter().map(watched).collect(),
        }
    }

    /// The template a monitor was made from: by what it watches, whatever it is called, or by
    /// the template's name in its own, for one that somebody has tuned since. A second monitor
    /// beside either would open a second incident for the same failure.
    fn template_of(&self, name: &str, steps: &[Value]) -> Option<&'static Template> {
        let watches: Vec<String> = steps.iter().filter_map(step_fingerprint).collect();
        let by_watch = self
            .templates
            .iter()
            .find(|(watched, _)| watched.iter().any(|each| watches.contains(each)));
        let by_name = || {
            let name = name.strip_prefix(self.cloud_name)?.strip_prefix(" - ")?;
            self.templates.iter().find(|(_, template)| {
                name.strip_prefix(template.name.as_str())
                    .is_some_and(|rest| rest.is_empty() || rest.starts_with(" ("))
            })
        };
        by_watch.or_else(by_name).map(|(_, template)| *template)
    }

    /// The monitor as one a row can use, or none when it does not say whether one of this
    /// cloud's services works (`readExistingMonitors`).
    fn usable(&self, id: Uuid, name: &str, steps: Option<&Value>) -> Option<ExistingMonitor> {
        let steps = monitor_steps(steps);
        let read: Vec<&Value> = steps
            .iter()
            .filter_map(|step| step.pointer("/value/openstackMonitor"))
            .collect();
        let cloud = read
            .iter()
            .filter_map(|settings| settings.get("cloudIdentifier")?.as_str())
            .find(|cloud| !cloud.is_empty());
        if cloud != Some(self.cloud_name) {
            return None;
        }
        let mut region_name = None;
        for (filter, value) in read
            .iter()
            .filter_map(|settings| settings.get("resourceFilters")?.as_object())
            .flatten()
            .filter(|(_, value)| !js::is_falsy(Some(value)))
        {
            // One narrowed to a host or a project says nothing of the whole service.
            if filter != "regionName" {
                return None;
            }
            region_name = Some(js::to_string(value));
        }
        Some(ExistingMonitor {
            id: id.to_string(),
            name: name.to_string(),
            template_id: self.template_of(name, steps)?.template_id.clone(),
            region_name,
        })
    }
}

fn unread(what: &'static str) -> impl Fn(sqlx::Error) -> DomainError {
    move |error| DomainError::ServiceUnavailable(format!("Could not read {what}: {error}"))
}

/// The cloud's regions, each with the services it has an API of (`readRegions`).
async fn read_regions(ctx: &OpenStackNoticeActionCtx<'_>) -> Result<Vec<CloudRegion>, DomainError> {
    let apis: Vec<(Option<String>, Option<String>)> = sqlx::query_as(
        r#"SELECT NULLIF("regionName", ''), "name" FROM "OpenStackResource"
           WHERE "projectId" = $1 AND "openStackCloudId" = $2 AND "kind" = 'Api'
             AND "deletedAt" IS NULL"#,
    )
    .bind(ctx.pid)
    .bind(ctx.cid)
    .fetch_all(ctx.pool)
    .await
    .map_err(unread("the cloud's services"))?;
    let mut regions: BTreeMap<Option<String>, BTreeSet<String>> = BTreeMap::new();
    for (region_name, api_name) in apis {
        regions.entry(region_name).or_default().extend(api_name);
    }
    Ok(regions
        .into_iter()
        .map(|(region_name, api_names)| CloudRegion {
            region_name,
            api_names,
        })
        .collect())
}

/// The project's monitors that a row can use, of those the person asking may read.
async fn read_existing_monitors(
    ctx: &OpenStackNoticeActionCtx<'_>,
) -> Result<Vec<ExistingMonitor>, DomainError> {
    let of_openstack = Map::from_iter([("monitorType".to_string(), json!("OpenStack"))]);
    let readable: Vec<Uuid> = rbac::visible_ids_if_permitted(
        ctx.state,
        "Monitor",
        ctx.project_id,
        ctx.props,
        Some(of_openstack),
        MONITORS_READ,
    )
    .await?
    .into_iter()
    .flatten()
    .collect();
    let known = KnownMonitors::of(ctx.cloud_name, templates()?);
    // One that is turned off or archived says nothing any more. What they check can be long: each
    // is read once the one before it is gone.
    let mut monitors = sqlx::query_as::<_, (Uuid, Option<String>, Option<Value>)>(
        r#"SELECT "_id", "name", "monitorSteps" FROM "Monitor"
           WHERE "projectId" = $1 AND "_id" = ANY($2)
             AND "disableActiveMonitoring" IS NOT TRUE AND "isArchived" IS NOT TRUE
             AND "deletedAt" IS NULL
           ORDER BY "createdAt" ASC"#,
    )
    .bind(ctx.pid)
    .bind(&readable)
    .fetch(ctx.pool)
    .map_err(unread("the project's monitors"));
    let mut existing = Vec::new();
    while let Some((id, name, steps)) = monitors.try_next().await? {
        existing.extend(known.usable(id, name.as_deref().unwrap_or(""), steps.as_ref()));
    }
    Ok(existing)
}

/// What making a page for the cloud would do (`readPlan`).
async fn read_plan(ctx: &OpenStackNoticeActionCtx<'_>) -> Result<StatusPagePlan, DomainError> {
    let checks: Option<(Option<bool>, Option<bool>)> = sqlx::query_as(
        r#"SELECT "isApiCheckEnabled", "isLifecycleCheckEnabled" FROM "OpenStackCloudCheck"
           WHERE "projectId" = $1 AND "openStackCloudId" = $2 AND "deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(ctx.pid)
    .bind(ctx.cid)
    .fetch_optional(ctx.pool)
    .await
    .map_err(unread("the cloud's checks"))?;
    let (is_api_check_on, is_lifecycle_check_on) = checks.unwrap_or_default();
    let templates = templates()?;
    Ok(status_page_plan(
        ctx.cloud_name,
        &read_regions(ctx).await?,
        &read_existing_monitors(ctx).await?,
        |template_id| {
            let template = templates
                .iter()
                .find(|template| template.template_id == template_id)?;
            let is_offered = match template.requires_check {
                None => true,
                Some(Check::Api) => is_api_check_on == Some(true),
                Some(Check::Lifecycle) => is_lifecycle_check_on == Some(true),
            };
            is_offered.then_some(template.name.as_str())
        },
    ))
}

/// What a person was shown, as one text: a make is held to it.
fn key_of(ctx: &OpenStackNoticeActionCtx<'_>, plan: &StatusPagePlan) -> String {
    let mut hasher = Sha256::new();
    hasher.update(ctx.cid.as_bytes());
    hasher.update(json!(plan).to_string().as_bytes());
    hex::encode(hasher.finalize())
}

/// The plan the person asking has seen, or a refusal when it has changed since.
async fn read_seen_plan(ctx: &OpenStackNoticeActionCtx<'_>) -> Result<StatusPagePlan, DomainError> {
    let seen = body_opt_str(ctx.payload, "planKey")
        .ok_or_else(|| DomainError::BadData("planKey is required.".to_string()))?;
    let plan = read_plan(ctx).await?;
    if seen != key_of(ctx, &plan) {
        return Err(DomainError::BadData(CLOUD_HAS_CHANGED.to_string()));
    }
    Ok(plan)
}

/// Runs a make while no other runs for its cloud (`oneAtATime`): two clicks must not make two of
/// anything. The second reads what the first made, and is refused.
async fn one_at_a_time<T>(
    ctx: &OpenStackNoticeActionCtx<'_>,
    make: impl Future<Output = Result<T, DomainError>>,
) -> Result<T, DomainError> {
    let valkey = ctx.state.cache.as_deref().and_then(|c| c.as_valkey());
    let semaphore = Semaphore::from_backend(valkey);
    let lock = match semaphore
        .lock(LockRequest {
            lock_timeout: Some(MAKE_LOCK_TIMEOUT),
            ..LockRequest::new("OpenStackStatusPages", ctx.cid_str)
        })
        .await
    {
        Ok(lock) => Some(lock),
        Err(error) if error.is_timeout() => {
            return Err(DomainError::BadData(MAKE_IS_RUNNING.to_string()))
        }
        Err(error) => {
            tracing::warn!(%error, "Could not lock an OpenStack cloud to make its status pages; making them unlocked.");
            None
        }
    };
    let made = make.await;
    if let Some(lock) = &lock {
        if let Err(error) = semaphore.release(lock).await {
            tracing::warn!(%error, "Could not unlock an OpenStack cloud after making its status pages.");
        }
    }
    made
}

/// Refuses, before anything is made, a person who may not make one of these.
fn assert_may_make(ctx: &OpenStackNoticeActionCtx<'_>, tables: &[&str]) -> Result<(), DomainError> {
    tables.iter().try_for_each(|table| {
        check_dynamic_model_permission(table, ctx.props, DatabaseRequestType::Create)
    })
}

/// Makes the records of a page, each through the project's service, with the rights and the
/// plan of the person who asked.
struct Maker<'a> {
    ctx: &'a OpenStackNoticeActionCtx<'a>,
    service: Arc<PgService>,
    props: InteractionProps,
}

/// The id of each monitor of a plan, by its template and its region.
type MonitorIds<'p> = HashMap<(&'p str, Option<&'p str>), Uuid>;

fn place_of(monitor: &PlannedMonitor) -> (&str, Option<&str>) {
    (monitor.template_id, monitor.region_name.as_deref())
}

impl<'a> Maker<'a> {
    async fn of(ctx: &'a OpenStackNoticeActionCtx<'a>) -> Result<Maker<'a>, DomainError> {
        Ok(Self {
            ctx,
            service: rbac::pg_service_for(ctx.state, ctx.pool),
            props: rbac::enriched_props(ctx.pool, ctx.props, ctx.project_id).await?,
        })
    }

    async fn create(&self, table: &str, create_by: CreateBy) -> Result<Uuid, DomainError> {
        let known = find_table(table)
            .ok_or_else(|| DomainError::Internal(format!("No table {table} is known.")))?;
        let made = self.service.create_with(known, create_by).await?;
        Ok(extract_uuid(
            made.record.get("_id").unwrap_or(&Value::Null),
        )?)
    }

    /// Makes a record of the project, and answers its id.
    async fn make(&self, table: &str, record: Value) -> Result<Uuid, DomainError> {
        self.create(table, self.of_project(record)).await
    }

    /// [`Self::make`] of a record whose name OneUptime picked: numbered, not refused, when the
    /// name is taken.
    async fn make_named(&self, table: &str, record: Value) -> Result<Uuid, DomainError> {
        let mut create_by = self.of_project(record);
        create_by
            .misc_data_props
            .insert(NUMBERS_TAKEN_NAME_KEY.to_string(), json!(true));
        self.create(table, create_by).await
    }

    fn of_project(&self, record: Value) -> CreateBy {
        let mut data = match record {
            Value::Object(fields) => fields,
            _ => Map::new(),
        };
        data.insert("projectId".to_string(), json!(self.ctx.project_id));
        CreateBy::new(data, self.props.clone())
    }

    /// Takes away again what an unfinished make has left. The server does it: who may make a
    /// record may not always delete one.
    async fn take_away(&self, table: &str, id: Uuid) {
        let Some(known) = find_table(table) else {
            return;
        };
        if let Err(error) = self
            .service
            .delete_one_by_id(known, id, false, &InteractionProps::root())
            .await
        {
            tracing::error!(%error, "Could not take away {table} {id}, which an unfinished status page of an OpenStack cloud has left.");
        }
    }

    /// The project's own statuses and severities (`readProjectDefaults`), the archived left
    /// out: no monitor may be made with one.
    async fn read_defaults(&self) -> Result<Defaults, DomainError> {
        type Id = Option<Uuid>;
        let read: (Id, Id, Id, Id) = sqlx::query_as(
            r#"SELECT
                 (SELECT "_id" FROM "MonitorStatus"
                  WHERE "projectId" = $1 AND "isOperationalState" AND "isArchived" IS NOT TRUE
                    AND "deletedAt" IS NULL
                  ORDER BY "priority" ASC, "createdAt" ASC LIMIT 1),
                 (SELECT "_id" FROM "MonitorStatus"
                  WHERE "projectId" = $1 AND "isOfflineState" AND "isArchived" IS NOT TRUE
                    AND "deletedAt" IS NULL
                  ORDER BY "priority" ASC, "createdAt" ASC LIMIT 1),
                 (SELECT "_id" FROM "IncidentSeverity"
                  WHERE "projectId" = $1 AND "isArchived" IS NOT TRUE AND "deletedAt" IS NULL
                  ORDER BY "order" ASC, "createdAt" ASC LIMIT 1),
                 (SELECT "_id" FROM "AlertSeverity"
                  WHERE "projectId" = $1 AND "isArchived" IS NOT TRUE AND "deletedAt" IS NULL
                  ORDER BY "order" ASC, "createdAt" ASC LIMIT 1)"#,
        )
        .bind(self.ctx.pid)
        .fetch_one(self.ctx.pool)
        .await
        .map_err(unread("the project's statuses and severities"))?;
        let (Some(online), Some(offline), Some(incident_severity), Some(alert_severity)) = read
        else {
            return Err(DomainError::BadData(DEFAULTS_MISSING.to_string()));
        };
        Ok(Defaults {
            online: online.to_string(),
            offline: offline.to_string(),
            incident_severity: incident_severity.to_string(),
            alert_severity: alert_severity.to_string(),
        })
    }

    /// Makes those of the monitors that are not there yet, and answers the id of each and how
    /// many were made (`makeMissingMonitors`).
    async fn make_missing_monitors<'p>(
        &self,
        monitors: Vec<&'p PlannedMonitor>,
    ) -> Result<(MonitorIds<'p>, usize), DomainError> {
        let mut ids: MonitorIds<'p> = HashMap::new();
        let mut missing = Vec::new();
        for monitor in monitors {
            match monitor.existing_monitor_id.as_deref().map(Uuid::parse_str) {
                Some(Ok(id)) => {
                    ids.insert(place_of(monitor), id);
                }
                _ => missing.push(monitor),
            }
        }
        if missing.is_empty() {
            return Ok((ids, 0));
        }
        let defaults = self.read_defaults().await?;
        for plan in &missing {
            let template = templates()?
                .iter()
                .find(|template| template.template_id == plan.template_id)
                .ok_or_else(|| {
                    DomainError::BadData(format!(
                        "There is no template to make {} from.",
                        plan.name
                    ))
                })?;
            let id = self
                .make_named(
                    "Monitor",
                    json!({
                        "name": plan.name,
                        "description": template.description,
                        "monitorType": "OpenStack",
                        "monitorSteps": steps_for(template, plan, self.ctx.cloud_name, &defaults),
                    }),
                )
                .await?;
            ids.insert(place_of(plan), id);
        }
        Ok((ids, missing.len()))
    }

    /// What backs a row (`backRow`): its one monitor, or for several a monitor group of them,
    /// which reads as its worst one. `groups` are those that are there already, by name.
    async fn back_row(
        &self,
        group: &PlannedGroup,
        row: &PlannedRow,
        ids: &MonitorIds<'_>,
        groups: &HashMap<String, Uuid>,
    ) -> Result<(&'static str, Uuid), DomainError> {
        let members: Vec<Uuid> = row
            .monitors
            .iter()
            .filter_map(|monitor| ids.get(&place_of(monitor)).copied())
            .collect();
        if let [only] = members.as_slice() {
            return Ok(("monitorId", *only));
        }
        let name = row_name(self.ctx.cloud_name, group, row);
        if let Some(id) = groups.get(&name) {
            return Ok(("monitorGroupId", *id));
        }
        let id = self
            .make_named("MonitorGroup", json!({ "name": name }))
            .await?;
        for monitor in members {
            let member = json!({ "monitorGroupId": id, "monitorId": monitor });
            if let Err(error) = self.make("MonitorGroupResource", member).await {
                // The next make finds the group by its name, and would use half of one.
                self.take_away("MonitorGroup", id).await;
                return Err(error);
            }
        }
        Ok(("monitorGroupId", id))
    }

    /// Makes a region of a page.
    async fn make_page_group(
        &self,
        page_id: Uuid,
        name: &str,
        order: usize,
    ) -> Result<Uuid, DomainError> {
        self.make(
            "StatusPageGroup",
            json!({
                "statusPageId": page_id,
                "name": name,
                "order": order,
                "isExpandedByDefault": true,
                "showCurrentStatus": true,
            }),
        )
        .await
    }

    /// Makes a row of a page, backed by `(column, id)`.
    async fn make_page_row(
        &self,
        (page_id, group_id): (Uuid, Uuid),
        service: &str,
        order: usize,
        (backed_by, id): (&str, Uuid),
    ) -> Result<(), DomainError> {
        self.make(
            "StatusPageResource",
            json!({
                "statusPageId": page_id,
                "statusPageGroupId": group_id,
                "displayName": service,
                "order": order,
                "showCurrentStatus": true,
                "showStatusHistoryChart": true,
                "showUptimePercent": true,
                backed_by: id,
            }),
        )
        .await
        .map(|_| ())
    }

    /// Fills the page of a cloud: its monitors, regions and rows. Answers how many monitors
    /// were made.
    async fn fill_cloud_page(
        &self,
        page_id: Uuid,
        plan: &StatusPagePlan,
        groups: &HashMap<String, Uuid>,
    ) -> Result<usize, DomainError> {
        let monitors = rows_of(plan).flat_map(|(_, row)| &row.monitors).collect();
        let (ids, made) = self.make_missing_monitors(monitors).await?;
        for (group, order) in plan.groups.iter().zip(1..) {
            let group_id = self.make_page_group(page_id, &group.name, order).await?;
            for (row, order) in group.rows.iter().zip(1..) {
                let backing = self.back_row(group, row, &ids, groups).await?;
                self.make_page_row((page_id, group_id), row.service, order, backing)
                    .await?;
            }
        }
        Ok(made)
    }

    /// Fills the page of a project: a region with a row for each service the project uses in
    /// it, each row a monitor of its own that OneUptime turns, and the notice that tells the
    /// page. The monitors made are noted in `monitors`, also when it fails.
    async fn fill_project_page(
        &self,
        page_id: Uuid,
        os_project_id: &str,
        plan: &ProjectPagePlan,
        monitors: &mut Vec<Uuid>,
    ) -> Result<(), DomainError> {
        let mut groups: Vec<(Option<&str>, Uuid)> = Vec::new();
        let mut rows = Vec::new();
        for (row, order) in plan.rows.iter().zip(1..) {
            let region_name = row.region_name.as_deref();
            let made = groups.iter().find(|(region, _)| *region == region_name);
            let group_id = match made {
                Some((_, id)) => *id,
                None => {
                    let name = region_name.unwrap_or(&plan.name);
                    let id = self
                        .make_page_group(page_id, name, groups.len() + 1)
                        .await?;
                    groups.push((region_name, id));
                    id
                }
            };
            let monitor_id = self
                .make_named(
                    "Monitor",
                    json!({
                        "name": row.monitor_name,
                        "description": "A row of an OpenStack project's private status page. OneUptime turns it red while a failure reaches this project.",
                        "monitorType": "Manual",
                    }),
                )
                .await?;
            monitors.push(monitor_id);
            let backing = ("monitorId", monitor_id);
            self.make_page_row((page_id, group_id), row.service, order, backing)
                .await?;
            rows.push(json!({
                "regionName": region_name,
                "service": row.service,
                "monitorId": monitor_id,
            }));
        }
        // Whoever made it has seen who it tells, which is nobody until they add a private user
        // to the page. So it starts on, and is turned off like any other notice.
        let tells = NoticeAddress {
            status_page_id: Some(page_id),
            ..NoticeAddress::default()
        };
        let mut notice = self.of_project(json!({
            "openStackCloudId": self.ctx.cid_str,
            "openStackProjectId": os_project_id,
            "statusPageId": page_id,
            "statusPageRows": rows,
            "isEnabled": true,
            "previewSeenAt": now_of(self.ctx.state).to_rfc3339_opts(SecondsFormat::Millis, true),
            "previewSeenByUserId": self.props.user_id,
            "previewedRecipient": tells.recipient(),
        }));
        notice.props = InteractionProps::root();
        self.create("OpenStackProjectNotice", notice).await?;
        Ok(())
    }
}

/// The rows of a plan, each with its region.
fn rows_of(plan: &StatusPagePlan) -> impl Iterator<Item = (&PlannedGroup, &PlannedRow)> {
    plan.groups
        .iter()
        .flat_map(|group| group.rows.iter().map(move |row| (group, row)))
}

/// What the monitor group behind a row, and its objective, are called.
fn row_name(cloud_name: &str, group: &PlannedGroup, row: &PlannedRow) -> String {
    in_region(
        &format!("{cloud_name} - {}", row.service),
        group.region_name.as_deref(),
    )
}

/// The project's records of these names, by name.
async fn read_named(
    ctx: &OpenStackNoticeActionCtx<'_>,
    table: &'static str,
    names: &[String],
) -> Result<HashMap<String, Uuid>, DomainError> {
    let named: Vec<(String, Uuid)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        r#"SELECT "name", "_id" FROM "{table}"
           WHERE "projectId" = $1 AND "name" = ANY($2) AND "deletedAt" IS NULL"#
    )))
    .bind(ctx.pid)
    .bind(names)
    .fetch_all(ctx.pool)
    .await
    .map_err(unread("what is there already"))?;
    Ok(named.into_iter().collect())
}

/// `POST /openstack-project-notice/status-page-plan/:cloudId`
pub(super) async fn answer_status_page_plan(
    ctx: &OpenStackNoticeActionCtx<'_>,
) -> Result<Json<Value>, DomainError> {
    let plan = read_plan(ctx).await?;
    Ok(Json(json!({ "plan": plan, "planKey": key_of(ctx, &plan) })))
}

/// `POST /openstack-project-notice/make-status-page/:cloudId` (`makeStatusPage`).
pub(super) async fn make_status_page(
    ctx: &OpenStackNoticeActionCtx<'_>,
) -> Result<Json<Value>, DomainError> {
    one_at_a_time(ctx, async {
        let plan = read_seen_plan(ctx).await?;
        if plan.groups.is_empty() {
            return Err(DomainError::BadData(NO_SERVICES_SEEN.to_string()));
        }
        let names: Vec<String> = rows_of(&plan)
            .filter(|(_, row)| row.monitors.len() > 1)
            .map(|(group, row)| row_name(ctx.cloud_name, group, row))
            .collect();
        let groups = read_named(ctx, "MonitorGroup", &names).await?;
        assert_may_make(
            ctx,
            &["StatusPage", "StatusPageGroup", "StatusPageResource"],
        )?;
        if plan.monitors_to_make > 0 {
            assert_may_make(ctx, &["Monitor"])?;
        }
        if names.iter().any(|name| !groups.contains_key(name)) {
            assert_may_make(ctx, &["MonitorGroup", "MonitorGroupResource"])?;
        }

        let name = body_opt_str(ctx.payload, "name").unwrap_or(&plan.name);
        let maker = Maker::of(ctx).await?;
        // The page first: a plan that holds no more pages is refused with no monitor made.
        let page_id = maker
            .make(
                "StatusPage",
                json!({
                    "name": name,
                    "pageTitle": name,
                    // Who may read it is theirs to widen, once they have read what it says.
                    "isPublicStatusPage": ctx.payload.get("isPublic") == Some(&json!(true)),
                }),
            )
            .await?;
        match maker.fill_cloud_page(page_id, &plan, &groups).await {
            Ok(made) => Ok(Json(
                json!({ "statusPageId": page_id, "monitorsMade": made }),
            )),
            Err(error) => {
                // Half a page tells people less than no page. The monitors that were made for
                // it stay, and the next make uses them.
                maker.take_away("StatusPage", page_id).await;
                Err(error)
            }
        }
    })
    .await
}

/// `POST /openstack-project-notice/make-objectives/:cloudId` (`makeObjectives`): for each row,
/// the uptime of its monitors and of what a check from outside says of it. Those monitors read
/// what their alerts read, so an objective cannot disagree with what paged.
pub(super) async fn make_objectives(
    ctx: &OpenStackNoticeActionCtx<'_>,
) -> Result<Json<Value>, DomainError> {
    one_at_a_time(ctx, async {
        let plan = read_seen_plan(ctx).await?;
        let names: Vec<String> = rows_of(&plan)
            .map(|(group, row)| row_name(ctx.cloud_name, group, row))
            .collect();
        let there = read_named(ctx, "ServiceLevelObjective", &names).await?;
        let monitors: Vec<&PlannedMonitor> = rows_of(&plan)
            .flat_map(|(_, row)| row.monitors.iter().chain(&row.check_monitors))
            .collect();
        if monitors
            .iter()
            .any(|monitor| monitor.existing_monitor_id.is_none())
        {
            assert_may_make(ctx, &["Monitor"])?;
        }
        if names.iter().any(|name| !there.contains_key(name)) {
            assert_may_make(ctx, &["ServiceLevelObjective"])?;
        }

        let maker = Maker::of(ctx).await?;
        let (ids, monitors_made) = maker.make_missing_monitors(monitors).await?;
        let mut made = 0;
        for ((group, row), name) in rows_of(&plan).zip(&names) {
            if there.contains_key(name) {
                continue;
            }
            let works = in_words_of_region(row.service, group.region_name.as_deref());
            let monitors: BTreeSet<&Uuid> = row
                .monitors
                .iter()
                .chain(&row.check_monitors)
                .filter_map(|monitor| ids.get(&place_of(monitor)))
                .collect();
            maker
                .make_named(
                    "ServiceLevelObjective",
                    json!({
                        "name": name,
                        "description": format!("Whether {works}, from the monitors of this OpenStack cloud."),
                        "sliType": "Monitor Uptime",
                        "multiMonitorMode": "Any Monitor Down",
                        "monitors": monitors,
                        "targetPercentage": 99.9,
                        "windowType": "Rolling",
                        "windowDays": 30,
                    }),
                )
                .await?;
            made += 1;
        }
        Ok(Json(json!({
            "objectivesMade": made,
            "objectivesLeft": names.len() - made,
            "monitorsMade": monitors_made,
        })))
    })
    .await
}

fn in_words_of_region(service: &str, region_name: Option<&str>) -> String {
    match region_name {
        Some(region) => format!("{service} works in {region}"),
        None => format!("{service} works"),
    }
}

fn asked_project<'a>(ctx: &'a OpenStackNoticeActionCtx<'_>) -> Result<&'a str, DomainError> {
    body_opt_str(ctx.payload, "openStackProjectId")
        .ok_or_else(|| DomainError::BadData("openStackProjectId is required.".to_string()))
}

/// What making a page for a project of the cloud would do, and whether the cloud has the
/// project (`readProjectPagePlan`).
async fn read_project_page_plan(
    ctx: &OpenStackNoticeActionCtx<'_>,
    os_project_id: &str,
) -> Result<(ProjectPagePlan, bool), DomainError> {
    let project: Option<Option<String>> = sqlx::query_scalar(
        r#"SELECT "name" FROM "OpenStackResource"
           WHERE "projectId" = $1 AND "openStackCloudId" = $2 AND "kind" = 'Project'
             AND "externalId" = $3 AND "deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(ctx.pid)
    .bind(ctx.cid)
    .bind(os_project_id)
    .fetch_optional(ctx.pool)
    .await
    .map_err(unread("the OpenStack project"))?;
    let held: Vec<(String, Option<String>, i64)> = sqlx::query_as(
        r#"SELECT "kind", NULLIF("regionName", ''), COUNT(*) FROM "OpenStackResource"
           WHERE "projectId" = $1 AND "openStackCloudId" = $2 AND "openStackProjectId" = $3
             AND "kind" = ANY($4) AND "deletedAt" IS NULL
           GROUP BY 1, 2"#,
    )
    .bind(ctx.pid)
    .bind(ctx.cid)
    .bind(os_project_id)
    .bind(PROJECT_PAGE_KINDS.map(|(kind, _)| kind))
    .fetch_all(ctx.pool)
    .await
    .map_err(unread("what the OpenStack project holds"))?;
    let holdings: Vec<ProjectHolding> = held
        .into_iter()
        .map(|(kind, region_name, count)| ProjectHolding {
            kind,
            region_name,
            count,
        })
        .collect();
    let is_in_cloud = project.is_some();
    let name = project.flatten();
    let plan = project_page_plan(name.as_deref(), os_project_id, &holdings);
    Ok((plan, is_in_cloud))
}

/// `POST /openstack-project-notice/project-page-plan/:cloudId`
pub(super) async fn answer_project_page_plan(
    ctx: &OpenStackNoticeActionCtx<'_>,
) -> Result<Json<Value>, DomainError> {
    let (plan, is_in_cloud) = read_project_page_plan(ctx, asked_project(ctx)?).await?;
    Ok(Json(json!({
        "name": plan.name,
        "rows": plan.rows,
        "isProjectInCloud": is_in_cloud,
    })))
}

/// `POST /openstack-project-notice/make-project-page/:cloudId` (`makeProjectPage`): private from
/// its first moment, and told only of what reaches that project.
pub(super) async fn make_project_page(
    ctx: &OpenStackNoticeActionCtx<'_>,
) -> Result<Json<Value>, DomainError> {
    one_at_a_time(ctx, async {
        let os_project_id = asked_project(ctx)?;
        assert_may_make(
            ctx,
            &[
                "StatusPage",
                "StatusPageGroup",
                "StatusPageResource",
                "Monitor",
                "OpenStackProjectNotice",
            ],
        )?;
        let (plan, is_in_cloud) = read_project_page_plan(ctx, os_project_id).await?;
        if !is_in_cloud {
            return Err(DomainError::BadData(PROJECT_NOT_IN_CLOUD.to_string()));
        }
        let has_a_page: bool = sqlx::query_scalar(
            r#"SELECT EXISTS (SELECT 1 FROM "OpenStackProjectNotice"
               WHERE "projectId" = $1 AND "openStackCloudId" = $2 AND "openStackProjectId" = $3
                 AND "statusPageId" IS NOT NULL AND "deletedAt" IS NULL)"#,
        )
        .bind(ctx.pid)
        .bind(ctx.cid)
        .bind(os_project_id)
        .fetch_one(ctx.pool)
        .await
        .map_err(unread("the project's notices"))?;
        if has_a_page {
            return Err(DomainError::BadData(PROJECT_HAS_A_PAGE.to_string()));
        }

        let maker = Maker::of(ctx).await?;
        let page_id = maker
            .make(
                "StatusPage",
                json!({
                    "name": plan.name,
                    "pageTitle": plan.name,
                    "isPublicStatusPage": false,
                    // Whatever is added to it later, nothing reaches it that was not limited to it.
                    "onlyShowScopedIncidents": true,
                }),
            )
            .await?;
        let mut monitors = Vec::new();
        match maker
            .fill_project_page(page_id, os_project_id, &plan, &mut monitors)
            .await
        {
            Ok(()) => Ok(Json(json!({
                "statusPageId": page_id,
                "monitorsMade": monitors.len(),
            }))),
            Err(error) => {
                maker.take_away("StatusPage", page_id).await;
                // They are of this page alone: nothing else would ever turn or use them.
                for monitor_id in monitors {
                    maker.take_away("Monitor", monitor_id).await;
                }
                Err(error)
            }
        }
    })
    .await
}
