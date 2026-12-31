//! `set_up_website_monitoring` (Node's `SetUpWebsiteMonitoringTool`, #6829): a Website or API
//! monitor of an address, as the website guided setup makes it - Create Monitor's defaults, the
//! locations a new monitor starts with, the person its owner - asked for in a sentence.

use async_trait::async_trait;
use ou_db_pg::server_products::ProductKey;
use ou_db_pg::{find_table, DbError};
use serde_json::{json, Map, Value};
use sqlx::Row;
use uuid::Uuid;

use super::cards::{
    checked_every_minutes, ActionCard, CardFact, LinePart, ADDRESS_FACT, MONITOR_KIND,
    MONITOR_SET_UP,
};
use super::monitor_records::{
    build_website_monitor, is_monitor_checking_address, monitoring_interval_for_minutes,
    parse_website_address, read_check_every_minutes, MonitorCheckingFacts, RecordWords,
    WebsiteAddress, MONITORS_CHECKING_ADDRESS_READ_LIMIT, WEBSITE_MONITOR_SEEDS_MISSING,
};
use super::plan_limits::{monitor_plan_refused, read_monitor_plan_refusal};
use super::reads::{
    create_with_free_name, describe_monitor_price, read_as_person, read_monitor_seeds,
    read_setup_records_language, row_flag, row_id,
};
use super::words::{text, CardWords, PluralTemplate, Sentence, SentenceValue};
use super::{
    arg_bool, arg_string, create_permissions, ActionFailure, ActionResult, Prepared, SetupAction,
    SetupActionContext, SetupRefusal, ToolRefusal,
};

/// The tool's name (`SET_UP_WEBSITE_MONITORING_TOOL_NAME`).
pub const SET_UP_WEBSITE_MONITORING: &str = "set_up_website_monitoring";

/// Where it runs in a plan (`SETUP_PLAN_ORDER.websiteMonitoring`).
const PLAN_ORDER: u32 = 20;

/// What the model is told of an address that is none (`NOT_AN_ADDRESS`).
pub const NOT_AN_ADDRESS: &str = "That is not a web address a website monitor can check. Ask the person for the address, such as example.com or https://example.com/health, and propose the setup again.";

/// What the model is told it does.
const DESCRIPTION: &str = "Set up monitoring for a website or API address, as the guided setup does: a Website monitor (or an API monitor, with isApi) with Create Monitor's defaults - it opens an incident when the address does not answer or answers with an error - checked from the locations a new monitor starts with. The person owns the monitor; Monitor status changed email starts off by default, so they are emailed when its status changes only if that switch is already on for them or emailOnStatusChange is true. Use it for 'monitor example.com', 'tell me when my site is down', 'watch our API'. Who else is paged is set_up_paging's job: propose both in the same answer when the person asks to be paged, texted or called. It always shows the person an approval card, in every mode.";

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
/// `UserNotificationSetting.eventType` for Monitor status changed notifications.
const EVENT_MONITOR_STATUS_CHANGED: &str =
    "Send monitor status changed notification when I am the owner of the monitor";
/// `AI_ACTION_LINES.monitorOwnerEmailed`.
const MONITOR_OWNER_EMAILED: &str =
    "You own this monitor, so you are emailed when its status changes.";
/// `AI_ACTION_LINES.monitorOwnerEmailOff`.
const MONITOR_OWNER_EMAIL_OFF: &str = "You own this monitor, but \"Monitor status changed\" is off in your notification settings, so you are not emailed when its status changes.";
/// `AI_ACTION_LINES.monitorOwnerEmailTurnedOn`.
const MONITOR_OWNER_EMAIL_TURNED_ON: &str = "You own this monitor, and this turns on \"Monitor status changed\" email for you so you are emailed when its status changes.";
/// `PROBE_AGREEMENT_SENTENCES.some`.
const PROBE_AGREEMENT_SOME: &str =
    "A status change needs {{required}} of {{count}} connected probes to agree.";
/// `PROBE_AGREEMENT_SENTENCES.both`.
const PROBE_AGREEMENT_BOTH: &str = "A status change needs both connected probes to agree.";
/// `PROBE_AGREEMENT_SENTENCES.all`.
const PROBE_AGREEMENT_ALL: &str = "A status change needs all {{count}} connected probes to agree.";
/// The chip under the answer (`AI_TOOL_CITATIONS.setUpMonitor`).
pub(crate) const SET_UP_MONITOR_CITATION: &str = "Set up monitor \"{{name}}\"";
/// What the model is told of the test page the person can send themselves
/// (`getTestPageOfferForModel`): under Ask AI's answer, the card offers it
/// (`ASK_AI_TEST_PAGE_OFFERS.self`); outside the chat, which draws no card, the person is
/// pointed to the page in OneUptime where they send one (`OUTSIDE_CHAT_TEST_PAGE_OFFERS.self`).
const TEST_PAGE_OFFER_IN_CHAT: &str = "Under your answer the person can send themselves a test page; offer it in one sentence and never say one was sent.";
const TEST_PAGE_OFFER_OUTSIDE_CHAT: &str = "To check that a page reaches them, the person can send themselves one: Send me a test page, under User Settings > Notification Methods in OneUptime. No test page was sent.";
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

/// The project's newest Website and API monitors, read as the person (`readWebsiteMonitors`).
pub(crate) async fn read_website_monitors(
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

/// Whether the person's Monitor status changed email is already on, will be turned on by this
/// action, or remains off.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OwnerEmailState {
    AlreadyOn,
    WillTurnOn,
    Off,
}

/// Reads whether the calling person has Monitor status changed email enabled in this project.
/// Returns `false` when no row exists, when `alertByEmail` is false, or when it cannot be read.
async fn read_monitor_status_email_on(ctx: &SetupActionContext) -> bool {
    let Some(user_id) = ctx.user_id() else {
        return false;
    };
    let row = sqlx::query(
        r#"SELECT "alertByEmail"
           FROM "UserNotificationSetting"
           WHERE "projectId" = $1
             AND "userId" = $2
             AND "eventType" = $3
             AND "deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(ctx.project_id)
    .bind(user_id)
    .bind(EVENT_MONITOR_STATUS_CHANGED)
    .fetch_optional(&ctx.pool)
    .await;
    match row {
        Ok(Some(row)) => row.try_get::<bool, _>("alertByEmail").unwrap_or(false),
        Ok(None) => false,
        Err(error) => {
            tracing::debug!(
                "set_up_website_monitoring could not read Monitor status changed setting: {error}"
            );
            false
        }
    }
}

/// Turns on `alertByEmail` for `EVENT_MONITOR_STATUS_CHANGED` for `user_id` in `ctx.project_id`,
/// preserving any existing row's other channels. Called only when the person explicitly opted in
/// via `emailOnStatusChange: true`.
async fn enable_monitor_status_email(
    ctx: &SetupActionContext,
    user_id: Uuid,
) -> Result<(), DbError> {
    let existing: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id"
           FROM "UserNotificationSetting"
           WHERE "projectId" = $1
             AND "userId" = $2
             AND "eventType" = $3
             AND "deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(ctx.project_id)
    .bind(user_id)
    .bind(EVENT_MONITOR_STATUS_CHANGED)
    .fetch_optional(&ctx.pool)
    .await
    .map_err(|error| DbError::Database(error.to_string()))?;

    if let Some(setting_id) = existing {
        sqlx::query(
            r#"UPDATE "UserNotificationSetting"
               SET "alertByEmail" = TRUE, "updatedAt" = NOW()
               WHERE "_id" = $1"#,
        )
        .bind(setting_id)
        .execute(&ctx.pool)
        .await
        .map_err(|error| DbError::Database(error.to_string()))?;
    } else {
        sqlx::query(
            r#"INSERT INTO "UserNotificationSetting" (
                   "_id", "createdAt", "updatedAt", "version",
                   "projectId", "userId", "eventType",
                   "alertByEmail", "alertBySMS", "alertByCall", "alertByPush",
                   "alertByWhatsApp", "alertByTelegram", "alertByWebhook",
                   "alertBySlack", "alertByMicrosoftTeams", "alertByMattermost",
                   "alertByCustomChannel", "createdByActorType"
               ) VALUES (
                   $1, NOW(), NOW(), 1,
                   $2, $3, $4,
                   TRUE, FALSE, FALSE, FALSE,
                   FALSE, FALSE, FALSE,
                   FALSE, FALSE, FALSE,
                   FALSE, 'System'
               )"#,
        )
        .bind(Uuid::new_v4())
        .bind(ctx.project_id)
        .bind(user_id)
        .bind(EVENT_MONITOR_STATUS_CHANGED)
        .execute(&ctx.pool)
        .await
        .map_err(|error| DbError::Database(error.to_string()))?;
    }
    Ok(())
}

/// What the card says the monitor will do (`describeWebsiteMonitoringForPerson`): what is
/// checked and how often, from where, what happens when it goes down - when its locations agree
/// it is - and whether the owner is emailed.
fn describe_website_monitoring(
    address: &WebsiteAddress,
    is_api: bool,
    minutes: i64,
    location_count: Option<i64>,
    incident_severity_name: Option<&str>,
    owner_email: OwnerEmailState,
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
    sentences.push(Sentence::plain(match owner_email {
        OwnerEmailState::AlreadyOn => MONITOR_OWNER_EMAILED,
        OwnerEmailState::WillTurnOn => MONITOR_OWNER_EMAIL_TURNED_ON,
        OwnerEmailState::Off => MONITOR_OWNER_EMAIL_OFF,
    }));
    sentences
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
                },
                "emailOnStatusChange": {
                    "type": "boolean",
                    "description": "True to also turn on the person's 'Monitor status changed' email notification (which starts off by default) so they are emailed when this monitor changes status. Defaults to false. Set it only when the person asks to be emailed or notified when the monitor goes down."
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
        let email_on_status_change = arg_bool(&args, "emailOnStatusChange") == Some(true);
        let address = read_address(&args);
        let mut arguments = args;
        arguments.insert("isApi".to_string(), json!(is_api));
        arguments.insert("checkEveryMinutes".to_string(), json!(minutes));
        if email_on_status_change {
            arguments.insert("emailOnStatusChange".to_string(), json!(true));
        } else {
            arguments.remove("emailOnStatusChange");
        }
        let Some(address) = address else {
            return Prepared {
                arguments,
                words: CardWords::default(),
                not_run_without_approval: None,
            };
        };
        let incident_severity_name = match read_monitor_seeds(ctx).await {
            Ok(Some(seeds)) => read_incident_severity_name(ctx, seeds.incident_severity_id).await,
            _ => None,
        };
        let owner_email = if read_monitor_status_email_on(ctx).await {
            OwnerEmailState::AlreadyOn
        } else if email_on_status_change {
            OwnerEmailState::WillTurnOn
        } else {
            OwnerEmailState::Off
        };
        let mut description = describe_website_monitoring(
            &address,
            is_api,
            minutes,
            count_new_monitor_locations(ctx).await,
            incident_severity_name.as_deref(),
            owner_email,
        );
        description.extend(describe_monitor_price(ctx));
        let mut described_arguments = vec![
            "address".to_string(),
            "isApi".to_string(),
            "checkEveryMinutes".to_string(),
        ];
        if email_on_status_change {
            described_arguments.push("emailOnStatusChange".to_string());
        }
        Prepared {
            arguments,
            words: CardWords {
                title: None,
                description,
                named_arguments: Vec::new(),
                described_arguments,
                ..CardWords::default()
            },
            not_run_without_approval: None,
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
        if let Ok(None) = read_monitor_seeds(ctx).await {
            return Some(SetupRefusal::told(WEBSITE_MONITOR_SEEDS_MISSING));
        }
        // The plan's room, for the whole plan; unreadable now, running it says why.
        if let Ok(Some(refusal)) = read_monitor_plan_refusal(ctx).await {
            return Some(SetupRefusal {
                told_model: monitor_plan_refused(&refusal),
                refusal: Some(ToolRefusal::Plan),
            });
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
        let email_on_status_change = arg_bool(args, "emailOnStatusChange") == Some(true);
        let minutes = read_check_every_minutes(args);
        let seeds = read_monitor_seeds(ctx)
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
        // The person owns it, as the card said - a master admin too, whom the server never makes
        // the owner of what they create.
        let mut misc_data_props = Map::new();
        if let Some(user_id) = ctx.user_id() {
            misc_data_props.insert("ownerUsers".to_string(), json!([user_id.to_string()]));
        }
        let created = create_with_free_name(ctx, "Monitor", monitor, misc_data_props).await?;
        let monitor_id = row_id(&created, "_id")
            .ok_or_else(|| ActionFailure::Failed("the new monitor has no id".to_string()))?;
        let was_email_on = read_monitor_status_email_on(ctx).await;
        let owner_email = if was_email_on {
            OwnerEmailState::AlreadyOn
        } else if email_on_status_change {
            if let Some(user_id) = ctx.user_id() {
                enable_monitor_status_email(ctx, user_id).await?;
                OwnerEmailState::WillTurnOn
            } else {
                OwnerEmailState::Off
            }
        } else {
            OwnerEmailState::Off
        };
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
        let test_page_offer = if ctx.is_outside_chat {
            TEST_PAGE_OFFER_OUTSIDE_CHAT
        } else {
            TEST_PAGE_OFFER_IN_CHAT
        };
        let owner_email_sentence = match owner_email {
            OwnerEmailState::AlreadyOn => {
                "The person owns it, so they are emailed when its status changes."
            }
            OwnerEmailState::WillTurnOn => {
                "The person owns it, and Monitor status changed email was turned on in their notification settings so they are emailed when its status changes."
            }
            OwnerEmailState::Off => {
                "The person owns it, but Monitor status changed is off in their User Settings > Notification Settings (Monitoring tab), so they are not emailed when its status changes until they turn it on."
            }
        };
        let text_for_llm = format!(
            "Created the {kind} monitor \"{}\", checking {} every {every}{from}.{no_location} {opens}{} {owner_email_sentence} Who else is told depends on the project's on-call policies and rules: who_is_told answers it. {test_page_offer}\n- {}",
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
            // Its card: how often it is checked, what it checks, and the test page the person
            // can send themselves once it exists (`WidgetBuilder.actionCard`).
            card: Some(ActionCard {
                title: MONITOR_SET_UP,
                heading: address.monitor_name.clone(),
                kind: MONITOR_KIND,
                line: vec![LinePart::Sentence(checked_every_minutes(minutes))],
                facts: Some(vec![CardFact::text(ADDRESS_FACT, &address.url)]),
                link: Some(json!({
                    "type": "MonitorView",
                    "params": { "monitorId": monitor_id.to_string() }
                })),
                test_page: Some(json!({ "kind": "self" })),
            }),
            record_seen: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::setup_actions::monitor_records::WebsiteMonitorSeeds;

    fn address(typed: &str) -> Result<WebsiteAddress, &'static str> {
        parse_website_address(typed).ok_or("an address")
    }

    #[test]
    fn the_card_names_the_address_and_says_what_the_monitor_does() -> Result<(), &'static str> {
        let address = address("example.com")?;
        let lines = describe_website_monitoring(
            &address,
            false,
            5,
            Some(3),
            Some("Critical"),
            OwnerEmailState::AlreadyOn,
        );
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
        let lines =
            describe_website_monitoring(&address, true, 1, Some(0), None, OwnerEmailState::Off);
        let english: Vec<String> = lines.iter().map(Sentence::english).collect();
        assert_eq!(
            english,
            vec![
                "An API monitor checks https://example.com every minute.",
                "No location checks example.com yet. Probes are added under Monitors > Settings > Probes.",
                "If it does not answer, or answers with an error, its status changes to Offline.",
                "You own this monitor, but \"Monitor status changed\" is off in your notification settings, so you are not emailed when its status changes.",
            ]
        );
        let lines = describe_website_monitoring(
            &address,
            false,
            5,
            Some(1),
            None,
            OwnerEmailState::WillTurnOn,
        );
        let english: Vec<String> = lines.iter().map(Sentence::english).collect();
        assert_eq!(
            english.last().map(String::as_str),
            Some("You own this monitor, and this turns on \"Monitor status changed\" email for you so you are emailed when its status changes.")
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
}
