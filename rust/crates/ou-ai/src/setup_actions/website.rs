//! `set_up_website_monitoring` (Node's `SetUpWebsiteMonitoringTool`, #6829): a Website or API
//! monitor of an address, as the website guided setup makes it - Create Monitor's defaults, the
//! locations a new monitor starts with, the person its owner - asked for in a sentence.

use async_trait::async_trait;
use ou_db_pg::server_products::ProductKey;
use ou_db_pg::{find_table, CreateBy, DbError, PlanType};
use serde_json::{json, Map, Value};
use sqlx::Row;
use uuid::Uuid;

use super::monitor_records::{
    build_website_monitor, is_monitor_checking_address, monitoring_interval_for_minutes,
    nearest_interval_minutes, parse_website_address, pick_website_monitor_seeds,
    MonitorCheckingFacts, RecordWords, SeedSeverity, SeedStatus, WebsiteAddress,
    WebsiteMonitorSeeds, MONITORS_CHECKING_ADDRESS_READ_LIMIT, WEBSITE_MONITOR_SEEDS_MISSING,
};
use super::words::{text, CardWords, PluralTemplate, Sentence, SentenceValue};
use super::{
    arg_bool, arg_number, arg_string, create_permissions, ActionFailure, ActionResult, Prepared,
    SetupAction, SetupActionContext, SetupRefusal,
};

/// The tool's name (`SET_UP_WEBSITE_MONITORING_TOOL_NAME`).
pub const SET_UP_WEBSITE_MONITORING: &str = "set_up_website_monitoring";

/// Where it runs in a plan (`SETUP_PLAN_ORDER.websiteMonitoring`).
const PLAN_ORDER: u32 = 20;

/// How often a monitor is checked when nobody said (`DEFAULT_CHECK_EVERY_MINUTES`).
const DEFAULT_CHECK_EVERY_MINUTES: i64 = 5;

/// The most of a project's statuses and severities a read takes (`LIMIT_PER_PROJECT`).
const LIMIT_PER_PROJECT: u32 = 10_000;

/// What the model is told of an address that is none (`NOT_AN_ADDRESS`).
pub const NOT_AN_ADDRESS: &str = "That is not a web address a website monitor can check. Ask the person for the address, such as example.com or https://example.com/health, and propose the setup again.";

/// What the model is told it does.
const DESCRIPTION: &str = "Set up monitoring for a website or API address, as the guided setup does: a Website monitor (or an API monitor, with isApi) with Create Monitor's defaults - it opens an incident when the address does not answer or answers with an error - checked from the locations a new monitor starts with. The person owns the monitor, so they are emailed when its status changes. Use it for 'monitor example.com', 'tell me when my site is down', 'watch our API'. Who else is paged is set_up_paging's job: propose both in the same answer when the person asks to be paged, texted or called. It always shows the person an approval card, in every mode.";

/// The card's title (`AI_ACTION_TITLES.setUpWebsiteMonitoring`).
const TITLE: &str = "Set up monitoring for {{address}}";
/// The card's title without an address (`AI_ACTION_TITLES.setUpWebsiteMonitoringUnnamed`).
const TITLE_UNNAMED: &str = "Set up monitoring for a website";

/// `AI_ACTION_PLURAL_LINES.websiteMonitorChecks`.
const WEBSITE_MONITOR_CHECKS: PluralTemplate = PluralTemplate {
    one: "A website monitor checks {{url}} every minute.",
    other: "A website monitor checks {{url}} every {{count}} minutes.",
};
/// `AI_ACTION_PLURAL_LINES.apiMonitorChecks`.
const API_MONITOR_CHECKS: PluralTemplate = PluralTemplate {
    one: "An API monitor checks {{url}} every minute.",
    other: "An API monitor checks {{url}} every {{count}} minutes.",
};
/// `AI_ACTION_PLURAL_LINES.checkedFromLocations`.
const CHECKED_FROM_LOCATIONS: PluralTemplate = PluralTemplate {
    one: "It is checked from {{count}} location.",
    other: "It is checked from {{count}} locations.",
};
/// `AI_ACTION_LINES.monitorNoLocations`.
const MONITOR_NO_LOCATIONS: &str =
    "No location checks {{host}} yet. Probes are added under Monitors > Settings > Probes.";
/// `AI_ACTION_LINES.monitorOpensIncident`.
const MONITOR_OPENS_INCIDENT: &str =
    "If it does not answer, or answers with an error, OneUptime opens an incident ({{severity}}).";
/// `AI_ACTION_LINES.monitorGoesOffline`.
const MONITOR_GOES_OFFLINE: &str =
    "If it does not answer, or answers with an error, its status changes to Offline.";
/// `AI_ACTION_LINES.monitorOwnerEmailed`.
const MONITOR_OWNER_EMAILED: &str =
    "You own this monitor, so you are emailed when its status changes.";
/// `AI_ACTION_LINES.monitorBilledOnFreePlan`.
const MONITOR_BILLED_ON_FREE_PLAN: &str =
    "On the Free plan, this monitor is billed as you use it, at {{price}} a month.";
/// What a monitor costs a month on the Free plan (`ACTIVE_MONITOR_PRICE_IN_USD_PER_MONTH`).
const ACTIVE_MONITOR_PRICE: &str = "$1";
/// `PROBE_AGREEMENT_SENTENCES.some`.
const PROBE_AGREEMENT_SOME: &str =
    "A status change needs {{required}} of {{count}} connected probes to agree.";
/// `PROBE_AGREEMENT_SENTENCES.both`.
const PROBE_AGREEMENT_BOTH: &str = "A status change needs both connected probes to agree.";
/// `PROBE_AGREEMENT_SENTENCES.all`.
const PROBE_AGREEMENT_ALL: &str = "A status change needs all {{count}} connected probes to agree.";
/// The chip under the answer (`AI_TOOL_CITATIONS.setUpMonitor`).
const SET_UP_MONITOR_CITATION: &str = "Set up monitor \"{{name}}\"";
/// What the model is told of a test page (`OUTSIDE_CHAT_TEST_PAGE_OFFERS.self`): this server's
/// answers draw no card with Node's test page button, so the person is pointed to the page in
/// OneUptime where they send one, as an MCP client's agent is.
const TEST_PAGE_OFFER: &str = "To check that a page reaches them, the person can send themselves one: Send me a test page, under User Settings > Notification Methods in OneUptime. No test page was sent.";
/// How many names a create tries, its own included, before it gives up (`FREE_NAME_ATTEMPTS`).
const FREE_NAME_ATTEMPTS: u32 = 10;

/// `set_up_website_monitoring`.
#[derive(Debug, Clone, Copy)]
pub struct SetUpWebsiteMonitoring;

/// A monitor of the project that checks an address now (`MonitorCheckingAddress`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MonitorCheckingAddress {
    /// Its id.
    pub id: Uuid,
    /// Its name.
    pub name: String,
    /// Whether the person asking made it.
    pub is_own: bool,
}

/// What the model is told when a monitor checks the address already
/// (`MONITOR_CHECKS_ADDRESS_ALREADY`).
fn monitor_checks_address_already(
    monitor: &MonitorCheckingAddress,
    address: &WebsiteAddress,
) -> String {
    format!(
        "Nothing proposed: {} \"{}\" already checks {}, so no second monitor is made, as the website guided setup makes none. Say so in one sentence, naming it. who_is_told says who it reaches; to show it on a status page, name it in publish_status_page or add_monitors_to_status_page.",
        if monitor.is_own { "the person's own monitor" } else { "the monitor" },
        monitor.name,
        address.url
    )
}

/// The address a call names (`readAddress`).
fn read_address(args: &Map<String, Value>) -> Option<WebsiteAddress> {
    parse_website_address(arg_string(args, "address").unwrap_or_default())
}

/// The minutes between checks a call asks for: Create Monitor's nearest (`readCheckEveryMinutes`).
fn read_check_every_minutes(args: &Map<String, Value>) -> i64 {
    nearest_interval_minutes(arg_number(
        args,
        "checkEveryMinutes",
        DEFAULT_CHECK_EVERY_MINUTES,
        1,
        24 * 60,
    ))
}

/// An id a read row holds.
fn row_id(row: &Map<String, Value>, column: &str) -> Option<Uuid> {
    row.get(column)
        .and_then(ou_db_pg::relation_id::read)
        .and_then(|id| Uuid::parse_str(&id).ok())
}

/// A boolean a read row holds; false when it holds none.
fn row_flag(row: &Map<String, Value>, column: &str) -> bool {
    row.get(column).and_then(Value::as_bool).unwrap_or(false)
}

/// The project's rows of `table`, read as the person.
async fn read_as_person(
    ctx: &SetupActionContext,
    table: &str,
    query: Map<String, Value>,
    select: &[&str],
    sort: Option<(&str, &str)>,
    limit: u32,
) -> Result<Vec<Map<String, Value>>, DbError> {
    let descriptor = find_table(table)
        .ok_or_else(|| DbError::Database(format!("the table {table} is not known")))?;
    let mut query = query;
    query.insert("projectId".to_string(), json!(ctx.project_id.to_string()));
    let select: Map<String, Value> = select
        .iter()
        .map(|column| ((*column).to_string(), Value::Bool(true)))
        .collect();
    let sort = sort.map(|(column, order)| {
        let mut sort = Map::new();
        sort.insert(column.to_string(), json!(order));
        sort
    });
    let found = ctx
        .service
        .find_by(
            descriptor,
            query,
            Some(&select),
            sort.as_ref(),
            0,
            limit,
            &ctx.props,
            false,
        )
        .await?;
    Ok(found.rows)
}

/// The statuses and severities a new monitor's criteria name, read as the person and picked as
/// the guided setup picks them (`readWebsiteMonitorSeeds`); `None` when the project lacks one.
async fn read_website_monitor_seeds(
    ctx: &SetupActionContext,
) -> Result<Option<WebsiteMonitorSeeds>, DbError> {
    let (statuses, incident_severities, alert_severities) = tokio::try_join!(
        read_as_person(
            ctx,
            "MonitorStatus",
            Map::new(),
            &["_id", "isOperationalState", "isOfflineState"],
            Some(("priority", "ASC")),
            LIMIT_PER_PROJECT,
        ),
        read_as_person(
            ctx,
            "IncidentSeverity",
            Map::new(),
            &["_id", "name", "isArchived"],
            Some(("order", "ASC")),
            LIMIT_PER_PROJECT,
        ),
        read_as_person(
            ctx,
            "AlertSeverity",
            Map::new(),
            &["_id", "isArchived"],
            Some(("order", "ASC")),
            LIMIT_PER_PROJECT,
        ),
    )?;
    let statuses: Vec<SeedStatus> = statuses
        .iter()
        .filter_map(|row| {
            Some(SeedStatus {
                id: row_id(row, "_id")?,
                is_operational_state: row_flag(row, "isOperationalState"),
                is_offline_state: row_flag(row, "isOfflineState"),
            })
        })
        .collect();
    let severities = |rows: &[Map<String, Value>]| -> Vec<SeedSeverity> {
        rows.iter()
            .filter_map(|row| {
                Some(SeedSeverity {
                    id: row_id(row, "_id")?,
                    is_archived: row_flag(row, "isArchived"),
                })
            })
            .collect()
    };
    Ok(pick_website_monitor_seeds(
        &statuses,
        &severities(&incident_severities),
        &severities(&alert_severities),
    ))
}

/// The name of the incident severity a new monitor's criteria open, read as the person
/// (`readIncidentSeverityName`); `None` when it cannot be read.
async fn read_incident_severity_name(
    ctx: &SetupActionContext,
    severity_id: Uuid,
) -> Option<String> {
    let mut query = Map::new();
    query.insert("_id".to_string(), json!(severity_id.to_string()));
    let rows = read_as_person(ctx, "IncidentSeverity", query, &["_id", "name"], None, 1)
        .await
        .ok()?;
    rows.first()
        .and_then(|row| row.get("name"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_string)
}

/// How many locations check a new monitor (`countNewMonitorLocations`): the global probes that
/// start on new monitors, unless the project turned that off, and the project's own that do.
/// Counted as OneUptime counts them; `None` when it cannot be told.
async fn count_new_monitor_locations(ctx: &SetupActionContext) -> Option<i64> {
    let counted = sqlx::query(
        r#"SELECT
              (SELECT COALESCE(p."doNotAddGlobalProbesByDefaultOnNewMonitors", FALSE)
                 FROM "Project" p WHERE p."_id" = $1) AS "noGlobal",
              (SELECT COUNT(*) FROM "Probe"
                WHERE "isGlobalProbe" = TRUE AND "shouldAutoEnableProbeOnNewMonitors" = TRUE
                  AND "deletedAt" IS NULL) AS "globalProbes",
              (SELECT COUNT(*) FROM "Probe"
                WHERE "isGlobalProbe" = FALSE AND "shouldAutoEnableProbeOnNewMonitors" = TRUE
                  AND "projectId" = $1 AND "deletedAt" IS NULL) AS "projectProbes""#,
    )
    .bind(ctx.project_id)
    .fetch_one(&ctx.pool)
    .await;
    match counted {
        Ok(row) => {
            let no_global: bool = row
                .try_get::<Option<bool>, _>("noGlobal")
                .ok()
                .flatten()
                .unwrap_or(false);
            let global: i64 = row.try_get("globalProbes").unwrap_or(0);
            let own: i64 = row.try_get("projectProbes").unwrap_or(0);
            Some(if no_global { own } else { global + own })
        }
        Err(error) => {
            tracing::debug!(
                "set_up_website_monitoring could not count a new monitor's locations: {error}"
            );
            None
        }
    }
}

/// The language a setup's records are worded in (`readSetupRecordsLanguage`): the one the
/// request said, else the one saved on the person's account, else English.
async fn read_setup_records_language(ctx: &SetupActionContext) -> Option<String> {
    if let Some(language) = ctx.language {
        return Some(language.to_string());
    }
    let user_id = ctx.user_id()?;
    sqlx::query_scalar::<_, Option<String>>(r#"SELECT "language" FROM "User" WHERE "_id" = $1"#)
        .bind(user_id)
        .fetch_optional(&ctx.pool)
        .await
        .ok()
        .flatten()
        .flatten()
}

/// The project's newest Website and API monitors, read as the person (`readWebsiteMonitors`).
async fn read_website_monitors(
    ctx: &SetupActionContext,
) -> Result<Vec<Map<String, Value>>, DbError> {
    let mut query = Map::new();
    query.insert(
        "monitorType".to_string(),
        json!({ "_type": "Includes", "value": ["Website", "API"] }),
    );
    read_as_person(
        ctx,
        "Monitor",
        query,
        &[
            "_id",
            "name",
            "monitorSteps",
            "isArchived",
            "disableActiveMonitoring",
            "createdByUserId",
        ],
        Some(("createdAt", "DESC")),
        MONITORS_CHECKING_ADDRESS_READ_LIMIT,
    )
    .await
}

/// The monitor among these that checks the address now: the person's own first, then the
/// newest (`pickMonitorCheckingAddress`).
fn pick_monitor_checking_address(
    monitors: &[Map<String, Value>],
    address: &WebsiteAddress,
    user_id: Option<Uuid>,
) -> Option<MonitorCheckingAddress> {
    let checking: Vec<&Map<String, Value>> = monitors
        .iter()
        .filter(|monitor| {
            row_id(monitor, "_id").is_some()
                && is_monitor_checking_address(
                    &MonitorCheckingFacts {
                        monitor_steps: monitor.get("monitorSteps").cloned(),
                        is_archived: row_flag(monitor, "isArchived"),
                        disable_active_monitoring: row_flag(monitor, "disableActiveMonitoring"),
                    },
                    address,
                )
        })
        .collect();
    let own = user_id.and_then(|user| {
        checking
            .iter()
            .find(|monitor| row_id(monitor, "createdByUserId") == Some(user))
            .copied()
    });
    let found = own.or_else(|| checking.first().copied())?;
    Some(MonitorCheckingAddress {
        id: row_id(found, "_id")?,
        name: found
            .get("name")
            .and_then(Value::as_str)
            .filter(|name| !name.is_empty())
            .unwrap_or(&address.monitor_name)
            .to_string(),
        is_own: own.is_some(),
    })
}

/// The project's monitor that checks the address now, read as the person
/// (`findMonitorCheckingAddress`): one they may not read is never seen, and never named.
pub async fn find_monitor_checking_address(
    ctx: &SetupActionContext,
    address: &WebsiteAddress,
) -> Result<Option<MonitorCheckingAddress>, DbError> {
    Ok(pick_monitor_checking_address(
        &read_website_monitors(ctx).await?,
        address,
        ctx.user_id(),
    ))
}

/// How many of the locations checking a monitor must agree before its status changes
/// (`getProbeAgreementWords`): `None` with fewer than two, or a minimum of one.
fn probe_agreement(minimum: Option<i64>, location_count: i64) -> Option<Sentence> {
    let required = minimum.map_or(location_count, |minimum| minimum.min(location_count));
    if location_count < 2 || required < 2 {
        return None;
    }
    if required < location_count {
        return Some(Sentence::of(
            PROBE_AGREEMENT_SOME,
            vec![
                ("required", SentenceValue::Figure(required)),
                ("count", SentenceValue::Figure(location_count)),
            ],
        ));
    }
    Some(if location_count == 2 {
        Sentence::plain(PROBE_AGREEMENT_BOTH)
    } else {
        Sentence::of(
            PROBE_AGREEMENT_ALL,
            vec![("count", SentenceValue::Figure(location_count))],
        )
    })
}

/// What the card says the monitor will do (`describeWebsiteMonitoringForPerson`): what is
/// checked and how often, from where, what happens when it goes down - when its locations agree
/// it is - and who is emailed.
fn describe_website_monitoring(
    address: &WebsiteAddress,
    is_api: bool,
    minutes: i64,
    location_count: Option<i64>,
    incident_severity_name: Option<&str>,
) -> Vec<Sentence> {
    let mut sentences = vec![Sentence::counting(
        if is_api {
            API_MONITOR_CHECKS
        } else {
            WEBSITE_MONITOR_CHECKS
        },
        minutes,
        vec![("url", text(&address.url))],
    )];
    match location_count {
        Some(0) => sentences.push(Sentence::of(
            MONITOR_NO_LOCATIONS,
            vec![("host", text(&address.host))],
        )),
        Some(count) => sentences.push(Sentence::counting(
            CHECKED_FROM_LOCATIONS,
            count,
            Vec::new(),
        )),
        None => {}
    }
    sentences.push(match incident_severity_name {
        Some(severity) => Sentence::of(MONITOR_OPENS_INCIDENT, vec![("severity", text(severity))]),
        None => Sentence::plain(MONITOR_GOES_OFFLINE),
    });
    // A new monitor's minimum is not set: all of its locations must agree.
    if let Some(agreement) = location_count.and_then(|count| probe_agreement(None, count)) {
        sentences.push(agreement);
    }
    sentences.push(Sentence::plain(MONITOR_OWNER_EMAILED));
    sentences
}

/// What a monitor adds to the bill on OneUptime Cloud's Free plan
/// (`describeMonitorPriceForPerson`); nothing on a plan that includes monitors, or an install
/// that does not bill.
fn describe_monitor_price(ctx: &SetupActionContext) -> Option<Sentence> {
    (ctx.billing_enabled && ctx.props.current_plan == Some(PlanType::Free)).then(|| {
        Sentence::of(
            MONITOR_BILLED_ON_FREE_PLAN,
            vec![("price", text(ACTIVE_MONITOR_PRICE))],
        )
    })
}

/// `name`, numbered as a create that finds it taken numbers it (`getNumberedName`).
fn numbered_name(name: &str, number: u32) -> String {
    if number <= 1 {
        return name.to_string();
    }
    format!("{} {number}", name.trim())
}

/// Creates the monitor as the person, its name numbered where the project requires unique names
/// and another monitor has it (`createWithFreeName`), the person picked as its owner.
async fn create_monitor(
    ctx: &SetupActionContext,
    monitor: Map<String, Value>,
) -> Result<Map<String, Value>, ActionFailure> {
    let table = find_table("Monitor")
        .ok_or_else(|| ActionFailure::Failed("the Monitor table is not known".to_string()))?;
    let base_name = monitor
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let mut props = ctx.props.clone();
    props.tenant_id = Some(ctx.project_id.to_string());
    let mut number = 1;
    loop {
        let mut data = monitor.clone();
        data.insert("name".to_string(), json!(numbered_name(&base_name, number)));
        data.insert("projectId".to_string(), json!(ctx.project_id.to_string()));
        let mut create = CreateBy::new(data, props.clone());
        // The person owns it, as the card said - a master admin too, whom the server never makes
        // the owner of what they create.
        if let Some(user_id) = ctx.user_id() {
            create
                .misc_data_props
                .insert("ownerUsers".to_string(), json!([user_id.to_string()]));
        }
        match ctx.service.create_with(table, create).await {
            Ok(created) => return Ok(created.record),
            Err(DbError::NameTaken { .. }) if number < FREE_NAME_ATTEMPTS => number += 1,
            Err(error) => return Err(ActionFailure::from(error)),
        }
    }
}

/// How many enabled locations check a monitor, counted as the person.
async fn count_monitor_locations(ctx: &SetupActionContext, monitor_id: Uuid) -> Option<i64> {
    let table = find_table("MonitorProbe")?;
    let mut query = Map::new();
    query.insert("monitorId".to_string(), json!(monitor_id.to_string()));
    query.insert("isEnabled".to_string(), json!(true));
    query.insert("projectId".to_string(), json!(ctx.project_id.to_string()));
    ctx.service
        .count_by(table, query, None, &ctx.props, false)
        .await
        .ok()
        .and_then(|counted| i64::try_from(counted.count).ok())
}

#[async_trait]
impl SetupAction for SetUpWebsiteMonitoring {
    fn name(&self) -> &'static str {
        SET_UP_WEBSITE_MONITORING
    }

    fn description(&self) -> &'static str {
        DESCRIPTION
    }

    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "address": {
                    "type": "string",
                    "description": "The address to check, as the person gave it: 'example.com' (https is added) or a full URL such as 'https://api.example.com/health'."
                },
                "isApi": {
                    "type": "boolean",
                    "description": "True when the address is an API endpoint rather than a website. Defaults to false."
                },
                "checkEveryMinutes": {
                    "type": "number",
                    "description": "How often to check, in minutes: 1, 2, 5, 10, 15, 30 or 60 (Create Monitor's choices; another number is read as the nearest). Defaults to 5. Set it only when the person asked for how often."
                }
            },
            "required": ["address"]
        })
    }

    fn required_permission_groups(&self, _args: &Map<String, Value>) -> Vec<Vec<&'static str>> {
        vec![create_permissions("Monitor")]
    }

    fn products(&self) -> &'static [ProductKey] {
        &[ProductKey::Monitors]
    }

    fn plan_order(&self) -> u32 {
        PLAN_ORDER
    }

    fn title(&self, args: &Map<String, Value>) -> Sentence {
        match read_address(args) {
            Some(address) => Sentence::of(TITLE, vec![("address", text(address.monitor_name))]),
            None => Sentence::plain(TITLE_UNNAMED),
        }
    }

    async fn prepare(&self, args: Map<String, Value>, ctx: &SetupActionContext) -> Prepared {
        let minutes = read_check_every_minutes(&args);
        let is_api = arg_bool(&args, "isApi") == Some(true);
        let address = read_address(&args);
        let mut arguments = args;
        arguments.insert("isApi".to_string(), json!(is_api));
        arguments.insert("checkEveryMinutes".to_string(), json!(minutes));
        let Some(address) = address else {
            return Prepared {
                arguments,
                words: CardWords::default(),
            };
        };
        let incident_severity_name = match read_website_monitor_seeds(ctx).await {
            Ok(Some(seeds)) => read_incident_severity_name(ctx, seeds.incident_severity_id).await,
            _ => None,
        };
        let mut description = describe_website_monitoring(
            &address,
            is_api,
            minutes,
            count_new_monitor_locations(ctx).await,
            incident_severity_name.as_deref(),
        );
        description.extend(describe_monitor_price(ctx));
        Prepared {
            arguments,
            words: CardWords {
                title: None,
                description,
                named_arguments: Vec::new(),
                described_arguments: vec![
                    "address".to_string(),
                    "isApi".to_string(),
                    "checkEveryMinutes".to_string(),
                ],
            },
        }
    }

    async fn check(
        &self,
        args: &Map<String, Value>,
        ctx: &SetupActionContext,
    ) -> Option<SetupRefusal> {
        let Some(address) = read_address(args) else {
            return Some(SetupRefusal::told(NOT_AN_ADDRESS));
        };
        // One monitor for one address, as the website guided setup; unreadable now, the card
        // shows and running it reads again.
        if let Ok(Some(checking)) = find_monitor_checking_address(ctx, &address).await {
            return Some(SetupRefusal::told(monitor_checks_address_already(
                &checking, &address,
            )));
        }
        if let Ok(None) = read_website_monitor_seeds(ctx).await {
            return Some(SetupRefusal::told(WEBSITE_MONITOR_SEEDS_MISSING));
        }
        None
    }

    async fn execute(
        &self,
        args: &Map<String, Value>,
        ctx: &SetupActionContext,
    ) -> Result<ActionResult, ActionFailure> {
        let address =
            read_address(args).ok_or_else(|| ActionFailure::BadData(NOT_AN_ADDRESS.to_string()))?;
        // Asked again now: a monitor of the address may have been made since the card was
        // shown, and two would page twice for one outage. A read that fails makes the monitor
        // the card promised.
        if let Ok(Some(checking)) = find_monitor_checking_address(ctx, &address).await {
            return Err(ActionFailure::BadData(format!(
                "The monitor \"{}\" already checks {}, so no second monitor was made.",
                checking.name, address.url
            )));
        }
        let is_api = arg_bool(args, "isApi") == Some(true);
        let minutes = read_check_every_minutes(args);
        let seeds = read_website_monitor_seeds(ctx)
            .await?
            .ok_or_else(|| ActionFailure::BadData(WEBSITE_MONITOR_SEEDS_MISSING.to_string()))?;
        let language = read_setup_records_language(ctx).await;
        let monitor = build_website_monitor(
            &address,
            is_api,
            &seeds,
            monitoring_interval_for_minutes(minutes),
            &RecordWords::for_language(language.as_deref()),
        );
        let created = create_monitor(ctx, monitor).await?;
        let monitor_id = row_id(&created, "_id")
            .ok_or_else(|| ActionFailure::Failed("the new monitor has no id".to_string()))?;
        let incident_severity_name =
            read_incident_severity_name(ctx, seeds.incident_severity_id).await;
        let location_count = count_monitor_locations(ctx, monitor_id).await;
        let minimum = created.get("minimumProbeAgreement").and_then(Value::as_i64);
        let agreement = location_count
            .and_then(|count| probe_agreement(minimum, count))
            .map(|sentence| sentence.english());
        let kind = if is_api { "API" } else { "Website" };
        let every = if minutes == 1 {
            "minute".to_string()
        } else {
            format!("{minutes} minutes")
        };
        let from = location_count
            .map(|count| {
                format!(
                    " from {count} location{}",
                    if count == 1 { "" } else { "s" }
                )
            })
            .unwrap_or_default();
        let no_location = if location_count == Some(0) {
            " No location checks it yet: the project adds no probe to new monitors. Probes are added under Monitors > Settings > Probes."
        } else {
            ""
        };
        let opens = match &incident_severity_name {
            Some(severity) => format!(
                "If it does not answer, or answers with an error, OneUptime opens an incident ({severity})."
            ),
            None => {
                "If it does not answer, or answers with an error, its status changes to Offline."
                    .to_string()
            }
        };
        let mut row = vec![
            format!("id={monitor_id}"),
            format!("name={}", address.monitor_name),
            format!("type={kind}"),
            format!("address={}", address.url),
            format!("checkedEveryMinutes={minutes}"),
        ];
        if let Some(count) = location_count {
            row.push(format!("locations={count}"));
        }
        if let Some(severity) = &incident_severity_name {
            row.push(format!("opensIncidentWithSeverity={severity}"));
        }
        let text_for_llm = format!(
            "Created the {kind} monitor \"{}\", checking {} every {every}{from}.{no_location} {opens}{} The person owns it, so they are emailed when its status changes. Who else is told depends on the project's on-call policies and rules: who_is_told answers it. {TEST_PAGE_OFFER}\n- {}",
            address.monitor_name,
            address.url,
            agreement.map(|sentence| format!(" {sentence}")).unwrap_or_default(),
            row.join(" | ")
        );
        Ok(ActionResult {
            text_for_llm,
            row_count: 1,
            citation: Sentence::of(
                SET_UP_MONITOR_CITATION,
                vec![("name", text(&address.monitor_name))],
            ),
            citation_target: Some(json!({
                "type": "MonitorView",
                "params": { "monitorId": monitor_id.to_string() }
            })),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn address(typed: &str) -> Result<WebsiteAddress, &'static str> {
        parse_website_address(typed).ok_or("an address")
    }

    #[test]
    fn the_card_names_the_address_and_says_what_the_monitor_does() -> Result<(), &'static str> {
        let address = address("example.com")?;
        let lines = describe_website_monitoring(&address, false, 5, Some(3), Some("Critical"));
        let english: Vec<String> = lines.iter().map(Sentence::english).collect();
        assert_eq!(
            english,
            vec![
                "A website monitor checks https://example.com every 5 minutes.",
                "It is checked from 3 locations.",
                "If it does not answer, or answers with an error, OneUptime opens an incident (Critical).",
                "A status change needs all 3 connected probes to agree.",
                "You own this monitor, so you are emailed when its status changes.",
            ]
        );
        let lines = describe_website_monitoring(&address, true, 1, Some(0), None);
        let english: Vec<String> = lines.iter().map(Sentence::english).collect();
        assert_eq!(
            english,
            vec![
                "An API monitor checks https://example.com every minute.",
                "No location checks example.com yet. Probes are added under Monitors > Settings > Probes.",
                "If it does not answer, or answers with an error, its status changes to Offline.",
                "You own this monitor, so you are emailed when its status changes.",
            ]
        );
        Ok(())
    }

    #[test]
    fn locations_agree_as_the_probes_card_says() {
        assert_eq!(probe_agreement(None, 1), None);
        assert_eq!(
            probe_agreement(None, 2).map(|sentence| sentence.english()),
            Some(PROBE_AGREEMENT_BOTH.to_string())
        );
        assert_eq!(
            probe_agreement(Some(2), 4).map(|sentence| sentence.english()),
            Some("A status change needs 2 of 4 connected probes to agree.".to_string())
        );
        assert_eq!(probe_agreement(Some(1), 4), None);
    }

    #[test]
    fn the_title_names_the_monitor_it_makes() {
        let args = json!({ "address": "https://www.example.com/health/" });
        let args = args.as_object().cloned().unwrap_or_default();
        assert_eq!(
            SetUpWebsiteMonitoring.title(&args).english(),
            "Set up monitoring for example.com/health"
        );
        assert_eq!(
            SetUpWebsiteMonitoring.title(&Map::new()).english(),
            "Set up monitoring for a website"
        );
    }

    #[test]
    fn the_persons_own_monitor_is_found_before_a_teammates() -> Result<(), &'static str> {
        let address = address("example.com")?;
        let steps = build_website_monitor(
            &address,
            false,
            &WebsiteMonitorSeeds {
                operational_status_id: Uuid::from_u128(1),
                offline_status_id: Uuid::from_u128(2),
                incident_severity_id: Uuid::from_u128(3),
                alert_severity_id: Uuid::from_u128(4),
            },
            "*/5 * * * *",
            &RecordWords::for_language(None),
        )["monitorSteps"]
            .clone();
        let me = Uuid::from_u128(9);
        let monitor = |id: u128, name: &str, by: u128| {
            let mut row = Map::new();
            row.insert("_id".to_string(), json!(Uuid::from_u128(id).to_string()));
            row.insert("name".to_string(), json!(name));
            row.insert("monitorSteps".to_string(), steps.clone());
            row.insert(
                "createdByUserId".to_string(),
                json!(Uuid::from_u128(by).to_string()),
            );
            row
        };
        let monitors = vec![monitor(1, "Teammate's", 8), monitor(2, "Mine", 9)];
        let found = pick_monitor_checking_address(&monitors, &address, Some(me));
        assert_eq!(
            found,
            Some(MonitorCheckingAddress {
                id: Uuid::from_u128(2),
                name: "Mine".to_string(),
                is_own: true,
            })
        );
        let found = pick_monitor_checking_address(&monitors, &address, None);
        assert_eq!(
            found.map(|found| (found.name, found.is_own)),
            Some(("Teammate's".to_string(), false))
        );
        Ok(())
    }

    #[test]
    fn a_taken_name_is_numbered() {
        assert_eq!(numbered_name("example.com", 1), "example.com");
        assert_eq!(numbered_name("example.com", 2), "example.com 2");
    }
}
